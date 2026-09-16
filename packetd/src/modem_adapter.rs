//! Async/sync bridge for the timberwolf modem gRPC service.
//!
//! The `start` function connects to each modem in the table, creates
//! per-port channel pairs, and spawns background receive/transmit
//! tasks on the runtime the process owns.  Dropping that runtime
//! cancels them.

use std::collections::HashMap;
use std::time::Duration;

use crossbeam_channel::Sender;
use tracing::{error, info, warn};

use crate::modem;

/// Channel capacity for per-port frame queues.
const CHANNEL_CAPACITY: usize = 64;

/// Maximum raw frame size accepted from the modem.  Large enough for
/// a full IP datagram sent by AX.25 segmentation or ARNGLL.
/// Frames beyond this are dropped at the system boundary.
const MAX_RAW_FRAME_SIZE: usize = 65535;

// ---------------------------------------------------------------------------
// Backoff
// ---------------------------------------------------------------------------

/// Exponential backoff timer for reconnection.
struct Backoff {
    current: Duration,
    initial: Duration,
    max: Duration,
}

impl Backoff {
    fn new(initial: Duration, max: Duration) -> Self {
        Self {
            current: initial,
            initial,
            max,
        }
    }

    /// Return the current delay and advance to the next step.
    fn next(&mut self) -> Duration {
        let delay = self.current;
        self.current = self.current.saturating_mul(2).min(self.max);
        delay
    }

    /// Reset to the initial delay after a successful operation.
    fn reset(&mut self) {
        self.current = self.initial;
    }
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// A per-port channel pair for communicating with the modem.
pub(crate) struct PortHandle {
    /// Receive decoded frames from modem for this port.
    pub(crate) rx: crossbeam_channel::Receiver<modem::Frame>,
    /// Send frames to modem for transmission on this port.
    pub(crate) tx: tokio::sync::mpsc::Sender<TransmitRequest>,
    /// Receive DCD (carrier detect) state changes for this port.
    pub(crate) dcd_rx: crossbeam_channel::Receiver<bool>,
}

/// Request to transmit a frame on a specific port.
pub(crate) struct TransmitRequest {
    /// Modulation to use.
    pub(crate) modulation: i32,
    /// Framing to use.
    pub(crate) framing: i32,
    /// Raw frame bytes.
    pub(crate) payload: bytes::Bytes,
}

/// Handle to the running modem adapter.
///
/// Dropping this handle signals the adapter to shut down: the runtime
/// is dropped, which cancels all spawned tasks, and the crossbeam
/// senders are dropped, causing receivers to see `Disconnected`.
pub(crate) struct ModemHandle {
    pub(crate) ports: HashMap<String, PortHandle>,
    /// Each modem's receive stream: up or not, as it changes.
    pub(crate) connected: HashMap<String, tokio::sync::watch::Receiver<bool>>,
}

/// Whether a modem whose stream was `up` before and is `up` now has
/// come back after going away: the transition the switch acts on.
/// `seen_down` is the caller's memory of a stream that went down.
pub(crate) fn came_back(seen_down: &mut bool, up: bool) -> bool {
    if !up {
        *seen_down = true;
        return false;
    }
    std::mem::replace(seen_down, false)
}

/// Port specification for the modem adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PortSpec {
    /// Port name (matches config).
    pub(crate) name: String,
    /// Timberwolf channel name.
    pub(crate) channel: String,
}

/// One modem to connect to, and the ports on its channels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModemSpec {
    pub(crate) name: String,
    pub(crate) address: crate::config::ModemAddress,
    pub(crate) ports: Vec<PortSpec>,
}

/// The modems in `config`, each with the ports on it.
pub(crate) fn specs(config: &crate::config::Config) -> Vec<ModemSpec> {
    config
        .modems
        .values()
        .map(|modem| ModemSpec {
            name: modem.name.clone(),
            address: modem.address.clone(),
            ports: config
                .ports
                .values()
                .filter(|p| p.modem == modem.name)
                .map(|p| PortSpec {
                    name: p.name.clone(),
                    channel: p.channel.clone(),
                })
                .collect(),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Demux — pure function, testable without gRPC
// ---------------------------------------------------------------------------

/// Dispatch a received frame to the correct port's inbound sender.
///
/// Looks up `frame.channel` in `senders`. If no port matches, logs a
/// warning and drops the frame. If the channel is full, logs a warning
/// and drops the frame (backpressure).
pub(crate) fn demux_frame(senders: &HashMap<String, Sender<modem::Frame>>, frame: modem::Frame) {
    if frame.payload.len() > MAX_RAW_FRAME_SIZE {
        crate::metrics::record_frame_dropped("oversized");
        warn!(
            channel = %frame.channel,
            size = frame.payload.len(),
            max = MAX_RAW_FRAME_SIZE,
            "demux: oversized frame, dropping"
        );
        return;
    }
    match senders.get(&frame.channel) {
        Some(tx) => {
            let channel = frame.channel.clone();
            if let Err(e) = tx.try_send(frame) {
                crate::metrics::record_frame_dropped("backpressure");
                warn!(error = %e, "demux: port channel full or disconnected, dropping frame");
            }
            crate::metrics::record_port_queue_depth(&channel, tx.len());
        }
        None => {
            crate::metrics::record_frame_dropped("unknown_channel");
            warn!(channel = %frame.channel, "demux: no port for channel, dropping frame");
        }
    }
}

// ---------------------------------------------------------------------------
// Start
// ---------------------------------------------------------------------------

/// Connect to every modem and start the receive/transmit bridges.
///
/// Returns a handle with per-port channel pairs.  Background tasks run
/// on `runtime`, which the process owns: the session server needs the
/// same one, and a process wants one runtime, not one per subsystem.
pub(crate) fn start(
    runtime: &tokio::runtime::Handle,
    modems: &[ModemSpec],
) -> anyhow::Result<ModemHandle> {
    let mut port_handles = HashMap::new();
    let mut connected = HashMap::new();
    for modem in modems {
        info!(modem = %modem.name, address = %modem.address, "connecting to modem");
        let (ports, up) = connect(runtime, modem).map_err(|e| {
            anyhow::anyhow!(
                "connecting to modem \"{}\" at {}: {e}",
                modem.name,
                modem.address
            )
        })?;
        port_handles.extend(ports);
        connected.insert(modem.name.clone(), up);
    }
    Ok(ModemHandle {
        ports: port_handles,
        connected,
    })
}

/// A client for the modem at `address`.
async fn dial(
    address: &crate::config::ModemAddress,
) -> anyhow::Result<modem::modem_client::ModemClient<tonic::transport::Channel>> {
    match address {
        crate::config::ModemAddress::Tcp(uri) => {
            let endpoint = tonic::transport::Endpoint::from(uri.clone());
            Ok(modem::modem_client::ModemClient::connect(endpoint).await?)
        }
        crate::config::ModemAddress::Unix(path) => {
            // The URI names nothing the connector uses; HTTP/2 wants
            // an authority all the same.
            let path = path.clone();
            let channel = tonic::transport::Endpoint::try_from("http://unix.socket")?
                .connect_with_connector(tower::service_fn(move |_: tonic::transport::Uri| {
                    let path = path.clone();
                    async move {
                        tokio::net::UnixStream::connect(path)
                            .await
                            .map(hyper_util::rt::TokioIo::new)
                    }
                }))
                .await?;
            Ok(modem::modem_client::ModemClient::new(channel))
        }
    }
}

/// Connect to one modem and start its bridges: a receive loop for
/// the modem, and a transmit loop and a DCD watch per port on it.
fn connect(
    runtime: &tokio::runtime::Handle,
    modem: &ModemSpec,
) -> anyhow::Result<(
    HashMap<String, PortHandle>,
    tokio::sync::watch::Receiver<bool>,
)> {
    // Connect the gRPC client on the runtime.
    // Tighten max_decoding_message_size from tonic's 4 MiB default
    // to match MAX_RAW_FRAME_SIZE — defense in depth against a
    // misbehaving modem server allocating oversized messages.
    let client = runtime
        .block_on(dial(&modem.address))?
        .max_decoding_message_size(MAX_RAW_FRAME_SIZE + 1024);

    // Build per-port channels.
    // inbound: modem → port (receive path)
    // outbound: port → modem (transmit path)
    let mut port_handles = HashMap::new();
    let mut demux_senders: HashMap<String, Sender<modem::Frame>> = HashMap::new();

    for spec in &modem.ports {
        let (in_tx, in_rx) = crossbeam_channel::bounded(CHANNEL_CAPACITY);
        let (out_tx, out_rx) = tokio::sync::mpsc::channel::<TransmitRequest>(CHANNEL_CAPACITY);
        let (dcd_tx, dcd_rx) = crossbeam_channel::bounded(16);

        demux_senders.insert(spec.channel.clone(), in_tx);

        // Spawn a transmit task for this port.
        let channel_name = spec.channel.clone();
        let tx_client = client.clone();
        runtime.spawn(async move {
            transmit_loop(tx_client, channel_name, out_rx).await;
        });

        // Spawn a DCD watch task for this port.
        let dcd_channel = spec.channel.clone();
        let dcd_client = client.clone();
        runtime.spawn(async move {
            dcd_watch_loop(dcd_client, dcd_channel, dcd_tx).await;
        });

        port_handles.insert(
            spec.name.clone(),
            PortHandle {
                rx: in_rx,
                tx: out_tx,
                dcd_rx,
            },
        );
    }

    // Spawn the receive (demux) task.
    let name = modem.name.clone();
    let (up_tx, up_rx) = tokio::sync::watch::channel(false);
    runtime.spawn(async move {
        receive_loop(&name, client, demux_senders, up_tx).await;
    });

    Ok((port_handles, up_rx))
}

// ---------------------------------------------------------------------------
// Background tasks
// ---------------------------------------------------------------------------

/// Read from the modem's frame stream and demux to per-port senders.
///
/// Reconnects with exponential backoff when the stream dies.  Runs
/// until the tokio runtime is dropped (ModemHandle dropped).
async fn receive_loop(
    modem: &str,
    mut client: modem::modem_client::ModemClient<tonic::transport::Channel>,
    senders: HashMap<String, Sender<modem::Frame>>,
    up: tokio::sync::watch::Sender<bool>,
) {
    let mut backoff = Backoff::new(Duration::from_millis(100), Duration::from_secs(30));

    loop {
        match client.receive_frames(modem::ReceiveRequest {}).await {
            Ok(resp) => {
                info!(modem, "receive stream connected");
                let _ = up.send(true);
                crate::metrics::record_modem_connected(modem, true);
                backoff.reset();
                let mut stream = resp.into_inner();

                loop {
                    match stream.message().await {
                        Ok(Some(frame)) => demux_frame(&senders, frame),
                        Ok(None) => {
                            warn!(modem, "receive stream ended by server");
                            break;
                        }
                        Err(e) => {
                            crate::metrics::record_grpc_error("receive_stream");
                            error!(modem, error = %e, "receive stream error");
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                crate::metrics::record_grpc_error("receive_stream_open");
                error!(modem, error = %e, "failed to open receive stream");
            }
        }

        let _ = up.send(false);
        crate::metrics::record_modem_connected(modem, false);
        let delay = backoff.next();
        warn!(
            modem,
            delay_ms = delay.as_millis() as u64,
            "reconnecting receive stream"
        );
        tokio::time::sleep(delay).await;
    }
}

/// Watch DCD state changes on a channel and forward to a crossbeam sender.
///
/// Subscribes to Timberwolf's WatchDcd stream.  First message is the
/// current state; subsequent messages are edges.  Reconnects with
/// exponential backoff when the stream dies.
async fn dcd_watch_loop(
    mut client: modem::modem_client::ModemClient<tonic::transport::Channel>,
    channel_name: String,
    tx: Sender<bool>,
) {
    let mut backoff = Backoff::new(Duration::from_millis(100), Duration::from_secs(30));

    loop {
        let req = modem::DcdRequest {
            channel: channel_name.clone(),
        };
        match client.watch_dcd(req).await {
            Ok(resp) => {
                info!(channel = %channel_name, "DCD watch stream connected");
                backoff.reset();
                let mut stream = resp.into_inner();

                loop {
                    match stream.message().await {
                        Ok(Some(event)) => {
                            if let Err(e) = tx.try_send(event.carrier_detected) {
                                warn!(
                                    channel = %channel_name,
                                    error = %e,
                                    "DCD channel full or disconnected"
                                );
                            }
                        }
                        Ok(None) => {
                            warn!(channel = %channel_name, "DCD watch stream ended");
                            break;
                        }
                        Err(e) => {
                            crate::metrics::record_grpc_error("dcd_watch_stream");
                            error!(
                                channel = %channel_name,
                                error = %e,
                                "DCD watch stream error"
                            );
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                crate::metrics::record_grpc_error("dcd_watch_stream_open");
                error!(
                    channel = %channel_name,
                    error = %e,
                    "failed to open DCD watch stream"
                );
            }
        }

        let delay = backoff.next();
        warn!(
            channel = %channel_name,
            delay_ms = delay.as_millis() as u64,
            "reconnecting DCD watch stream"
        );
        tokio::time::sleep(delay).await;
    }
}

/// Maximum attempts to transmit a single frame before dropping it.
const MAX_TRANSMIT_ATTEMPTS: u32 = 5;

/// Read transmit requests from a port's outbound channel and send via gRPC.
///
/// On consecutive failures, backs off briefly to avoid log spam and
/// give the connection time to recover.  The tonic Channel handles
/// underlying reconnection for unary RPCs.  Each frame is retried up
/// to `MAX_TRANSMIT_ATTEMPTS` times before being dropped.
async fn transmit_loop(
    mut client: modem::modem_client::ModemClient<tonic::transport::Channel>,
    channel_name: String,
    mut rx: tokio::sync::mpsc::Receiver<TransmitRequest>,
) {
    let mut backoff = Backoff::new(Duration::from_millis(100), Duration::from_secs(5));

    while let Some(req) = rx.recv().await {
        // Build the gRPC request once; clone on retry to avoid
        // repeated payload.to_vec() allocations.
        let grpc_req = modem::TransmitRequest {
            channel: channel_name.clone(),
            modulation: req.modulation,
            framing: req.framing,
            payload: req.payload.to_vec(),
        };

        let mut attempts = 0u32;
        loop {
            attempts += 1;

            match client.transmit(grpc_req.clone()).await {
                Ok(resp) => {
                    backoff.reset();
                    let resp = resp.into_inner();
                    if !resp.accepted {
                        warn!(
                            channel = %channel_name,
                            error = resp.error,
                            "transmit rejected by modem"
                        );
                    }
                    break;
                }
                Err(e) => {
                    crate::metrics::record_grpc_error("transmit");
                    if attempts >= MAX_TRANSMIT_ATTEMPTS {
                        error!(
                            channel = %channel_name,
                            error = %e,
                            attempts,
                            "transmit failed — frame dropped after max retries"
                        );
                        crate::metrics::record_frame_dropped("transmit_retries_exhausted");
                        // Start fresh for the next frame.
                        backoff.reset();
                        break;
                    }
                    warn!(
                        channel = %channel_name,
                        error = %e,
                        attempts,
                        max = MAX_TRANSMIT_ATTEMPTS,
                        "transmit RPC failed — retrying"
                    );
                    let delay = backoff.next();
                    tokio::time::sleep(delay).await;
                }
            }
        }
    }
    // Sender dropped — port is shutting down.
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_modem_came_back_only_after_it_was_seen_down() {
        let mut seen_down = false;
        assert!(!came_back(&mut seen_down, true));
        assert!(!came_back(&mut seen_down, true));
        assert!(!came_back(&mut seen_down, false));
        assert!(seen_down);
        assert!(!came_back(&mut seen_down, false));
        assert!(came_back(&mut seen_down, true));
        assert!(!seen_down);
        assert!(!came_back(&mut seen_down, true));
    }

    #[test]
    fn demux_dispatches_to_correct_port() {
        let (tx_a, rx_a) = crossbeam_channel::bounded(4);
        let (tx_b, rx_b) = crossbeam_channel::bounded(4);
        let mut senders = HashMap::new();
        senders.insert("2m".to_owned(), tx_a);
        senders.insert("70cm".to_owned(), tx_b);

        let frame_a = modem::Frame {
            channel: "2m".into(),
            ..Default::default()
        };
        let frame_b = modem::Frame {
            channel: "70cm".into(),
            ..Default::default()
        };
        let frame_unknown = modem::Frame {
            channel: "unknown".into(),
            ..Default::default()
        };

        demux_frame(&senders, frame_a);
        demux_frame(&senders, frame_b);
        demux_frame(&senders, frame_unknown); // should be dropped, not panic

        assert_eq!(rx_a.try_recv().unwrap().channel, "2m");
        assert_eq!(rx_b.try_recv().unwrap().channel, "70cm");
        assert!(rx_a.try_recv().is_err()); // no more
        assert!(rx_b.try_recv().is_err()); // no more
    }

    #[test]
    fn demux_drops_frame_when_channel_full() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let mut senders = HashMap::new();
        senders.insert("2m".to_owned(), tx);

        // Fill the channel.
        let frame1 = modem::Frame {
            channel: "2m".into(),
            ..Default::default()
        };
        demux_frame(&senders, frame1);

        // This should be dropped (channel full), not panic.
        let frame2 = modem::Frame {
            channel: "2m".into(),
            payload: vec![0xff],
            ..Default::default()
        };
        demux_frame(&senders, frame2);

        // Only the first frame should be present.
        assert_eq!(rx.try_recv().unwrap().payload, Vec::<u8>::new());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn demux_drops_frame_when_receiver_disconnected() {
        let (tx, rx) = crossbeam_channel::bounded(4);
        let mut senders = HashMap::new();
        senders.insert("2m".to_owned(), tx);

        // Drop the receiver to simulate disconnect.
        drop(rx);

        // Should not panic.
        let frame = modem::Frame {
            channel: "2m".into(),
            ..Default::default()
        };
        demux_frame(&senders, frame);
    }

    // --- Oversized frame guard ---

    #[test]
    fn demux_drops_oversized_frame() {
        let (tx, rx) = crossbeam_channel::bounded(4);
        let mut senders = HashMap::new();
        senders.insert("2m".to_owned(), tx);

        let frame = modem::Frame {
            channel: "2m".into(),
            payload: vec![0u8; super::MAX_RAW_FRAME_SIZE + 1],
            ..Default::default()
        };
        demux_frame(&senders, frame);

        assert!(rx.try_recv().is_err(), "oversized frame should be dropped");
    }

    #[test]
    fn demux_accepts_max_size_frame() {
        let (tx, rx) = crossbeam_channel::bounded(4);
        let mut senders = HashMap::new();
        senders.insert("2m".to_owned(), tx);

        let frame = modem::Frame {
            channel: "2m".into(),
            payload: vec![0u8; super::MAX_RAW_FRAME_SIZE],
            ..Default::default()
        };
        demux_frame(&senders, frame);

        assert!(
            rx.try_recv().is_ok(),
            "frame at max size should be accepted"
        );
    }

    // --- Backoff ---

    #[test]
    fn backoff_doubles_each_step() {
        let mut b = Backoff::new(Duration::from_millis(100), Duration::from_secs(30));
        assert_eq!(b.next(), Duration::from_millis(100));
        assert_eq!(b.next(), Duration::from_millis(200));
        assert_eq!(b.next(), Duration::from_millis(400));
        assert_eq!(b.next(), Duration::from_millis(800));
    }

    #[test]
    fn backoff_caps_at_max() {
        let mut b = Backoff::new(Duration::from_secs(16), Duration::from_secs(30));
        assert_eq!(b.next(), Duration::from_secs(16));
        assert_eq!(b.next(), Duration::from_secs(30)); // capped, not 32
        assert_eq!(b.next(), Duration::from_secs(30)); // stays at max
    }

    #[test]
    fn backoff_reset_returns_to_initial() {
        let mut b = Backoff::new(Duration::from_millis(100), Duration::from_secs(30));
        b.next();
        b.next();
        b.next();
        b.reset();
        assert_eq!(b.next(), Duration::from_millis(100));
    }

    // --- TransmitRequest ---

    #[test]
    fn transmit_request_fields() {
        let req = TransmitRequest {
            modulation: 1,
            framing: 2,
            payload: bytes::Bytes::from_static(&[0xDE, 0xAD]),
        };
        assert_eq!(req.modulation, 1);
        assert_eq!(req.framing, 2);
        assert_eq!(&req.payload[..], &[0xDE, 0xAD]);
    }

    #[test]
    fn backoff_resets_after_exhausting_retries() {
        // After MAX_TRANSMIT_ATTEMPTS failures, the code resets backoff
        // before processing the next frame.  Verify reset works after
        // the number of backoff steps matching max attempts.
        let mut b = Backoff::new(Duration::from_millis(100), Duration::from_secs(5));
        for _ in 0..super::MAX_TRANSMIT_ATTEMPTS {
            let _ = b.next();
        }
        b.reset();
        assert_eq!(b.next(), Duration::from_millis(100));
    }

    #[test]
    fn a_modem_spec_groups_the_ports_on_each_modem() {
        let config = crate::config::Config::parse(
            r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}
modem "tw" {
    address url "http://127.0.0.1:50051"
}
modem "udp" {
    address url "http://[::1]:50061"
}
port "vhf" {
    number 1
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
port "uhf" {
    number 2
    modem "tw"
    channel "70cm"
    modulation "G3RUH9600"
    framing "HDLC"
}
port "axip" {
    number 3
    modem "udp"
    channel "vk2rza"
    modulation "AFSK1200"
    framing "HDLC"
}
"#,
        )
        .unwrap();
        let ports = |spec: &ModemSpec| {
            spec.ports
                .iter()
                .map(|p| (p.name.clone(), p.channel.clone()))
                .collect::<Vec<_>>()
        };
        let specs = specs(&config);
        assert_eq!(
            specs
                .iter()
                .map(|m| (m.name.as_str(), m.address.to_string(), ports(m)))
                .collect::<Vec<_>>(),
            [
                (
                    "tw",
                    "http://127.0.0.1:50051/".to_owned(),
                    vec![
                        ("uhf".to_owned(), "70cm".to_owned()),
                        ("vhf".to_owned(), "2m".to_owned())
                    ]
                ),
                (
                    "udp",
                    "http://[::1]:50061/".to_owned(),
                    vec![("axip".to_owned(), "vk2rza".to_owned())]
                ),
            ]
        );
    }

    #[test]
    fn port_spec_fields() {
        let spec = PortSpec {
            name: "vhf".into(),
            channel: "2m".into(),
        };
        assert_eq!(spec.name, "vhf");
        assert_eq!(spec.channel, "2m");
    }
}
