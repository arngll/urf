//! Async/sync bridge for the timberwolf modem gRPC service.
//!
//! The `start` function connects to each modem in the table, creates
//! per-port channel pairs, and spawns background receive/transmit
//! tasks on the runtime the process owns.  Dropping that runtime
//! cancels them.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use urf::packet::link::{Mode, Occupancy};
use urf::retry::Backoff;

use crossbeam_channel::Sender;
use tokio_stream::wrappers::ReceiverStream;
use tracing::{debug, info, warn};

use crate::busy::Report;
use crate::port::{NoRoute, Waits};

/// Channel capacity for per-port frame queues.
const CHANNEL_CAPACITY: usize = 64;

/// Maximum raw frame size accepted from the modem.  Large enough for
/// a full IP datagram sent by AX.25 segmentation or ARNGLL.
/// Frames beyond this are dropped at the system boundary.
pub(crate) const MAX_RAW_FRAME_SIZE: usize = 65535;

const KEEPALIVE: Duration = Duration::from_secs(20);

const KEEPALIVE_ANSWER: Duration = Duration::from_secs(10);

const STATISTICS_ANSWER: Duration = Duration::from_secs(1);

type Client = modem_api::modem_client::ModemClient<tonic::transport::Channel>;

// ---------------------------------------------------------------------------
// Backoff
// ---------------------------------------------------------------------------

/// The wait before trying a modem again: from a tenth of a second,
/// doubling with jitter so that ports that lost a modem together do
/// not come back together, and never more than twice `max`.
fn retrying(max: Duration) -> Backoff {
    Backoff::spread(Duration::from_millis(100), max)
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// A per-port channel pair for communicating with the modem.
pub(crate) struct PortHandle {
    /// Receive decoded frames from modem for this port.
    pub(crate) rx: crossbeam_channel::Receiver<modem_api::Frame>,
    /// Send frames to modem for transmission on this port.
    pub(crate) tx: tokio::sync::mpsc::Sender<TransmitRequest>,
    pub(crate) channel_rx: crossbeam_channel::Receiver<Report>,
    pub(crate) modes_rx: crossbeam_channel::Receiver<Vec<Mode>>,
    pub(crate) modem_up: tokio::sync::watch::Receiver<bool>,
}

/// Request to transmit a frame on a specific port.
pub(crate) struct TransmitRequest {
    /// Modulation to use.
    pub(crate) modulation: modem_api::Modulation,
    /// Framing to use.
    pub(crate) framing: modem_api::Framing,
    /// Raw frame bytes.
    pub(crate) payload: bytes::Bytes,
    pub(crate) skip_persistence: bool,
    pub(crate) link: Option<Sender<NoRoute>>,
    pub(crate) waits: Waits,
}

impl TransmitRequest {
    fn on_channel(self, channel: &str, now: Instant) -> (modem_api::TransmitRequest, Unanswered) {
        let Self { modulation, framing, payload, skip_persistence, link, waits } = self;
        let longest_wait_ns =
            waits.left_at(now).map(|left| u64::try_from(left.as_nanos()).unwrap_or(u64::MAX));
        let request = modem_api::TransmitRequest {
            channel: channel.to_owned(),
            modulation: modulation as i32,
            framing: framing as i32,
            payload,
            skip_persistence,
            longest_wait_ns,
        };
        (request, Unanswered { link, waits })
    }
}

/// Handle to the running modem adapter.
///
/// Dropping this handle signals the adapter to shut down: the runtime
/// is dropped, which cancels all spawned tasks, and the crossbeam
/// senders are dropped, causing receivers to see `Disconnected`.
pub(crate) struct ModemHandle {
    pub(crate) ports: HashMap<crate::port::Name, PortHandle>,
    /// Each modem's receive stream: up or not, as it changes.
    pub(crate) connected: HashMap<String, tokio::sync::watch::Receiver<bool>>,
    pub(crate) channels: Channels,
}

#[derive(Clone)]
struct Channel {
    modem: Client,
    name: crate::config::ChannelName,
}

#[derive(Clone, Default)]
pub(crate) struct Channels(HashMap<crate::port::Name, Channel>);

impl Channels {
    pub(crate) async fn occupancy(&self, port: &crate::port::Name) -> Option<Occupancy> {
        let Channel { mut modem, name } = self.0.get(port)?.clone();
        let request = modem_api::ChannelStatsRequest { channel: name.to_string() };
        let asked = modem.get_channel_stats(request);
        let reply = tokio::time::timeout(STATISTICS_ANSWER, asked).await.ok()?.ok()?;
        let channels = reply.into_inner().channels;
        let ours = channels.iter().find(|channel| name == channel.channel.as_str())?;
        Occupancy::new(ours.occupancy)
    }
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
    pub(crate) name: crate::port::Name,
    /// Timberwolf channel name.
    pub(crate) channel: crate::config::ChannelName,
}

/// One modem to connect to, and the ports on its channels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModemSpec {
    pub(crate) name: crate::config::ModemName,
    pub(crate) address: urf::dial::Address,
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
                .map(|p| PortSpec { name: p.name.clone(), channel: p.channel.clone() })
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
pub(crate) fn demux_frame(
    senders: &HashMap<crate::config::ChannelName, Sender<modem_api::Frame>>,
    frame: modem_api::Frame,
) {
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
    if let Some((channel, tx)) = senders.get_key_value(frame.channel.as_str()) {
        if let Err(e) = tx.try_send(frame) {
            crate::metrics::record_frame_dropped("backpressure");
            warn!(error = %e, "demux: port channel full or disconnected, dropping frame");
        }
        crate::metrics::record_port_queue_depth(&channel.shared(), tx.len());
    } else {
        crate::metrics::record_frame_dropped("unknown_channel");
        warn!(channel = %frame.channel, "demux: no port for channel, dropping frame");
    }
}

pub(crate) fn share_out(
    listed: &HashMap<crate::config::ChannelName, Sender<Vec<Mode>>>,
    channels: &[modem_api::ChannelInfo],
) {
    for channel in channels {
        if let Some(port) = listed.get(channel.channel.as_str()) {
            let _ = port.send(crate::link_mode::listed(channel));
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
pub(crate) fn start(runtime: &tokio::runtime::Handle, modems: &[ModemSpec]) -> ModemHandle {
    let mut port_handles = HashMap::new();
    let mut connected = HashMap::new();
    let mut channels = HashMap::new();
    for modem in modems {
        info!(modem = %modem.name, address = %modem.address, "connecting to modem");
        // Connect the gRPC client on the runtime.
        // Tighten max_decoding_message_size from tonic's 4 MiB default
        // to match MAX_RAW_FRAME_SIZE — defense in depth against a
        // misbehaving modem server allocating oversized messages.
        let client = {
            let _runtime = runtime.enter();
            dial(&modem.address).max_decoding_message_size(MAX_RAW_FRAME_SIZE + 1024)
        };
        for port in &modem.ports {
            let channel = Channel { modem: client.clone(), name: port.channel.clone() };
            channels.insert(port.name.clone(), channel);
        }
        let (ports, up) = connect(runtime, modem, client);
        port_handles.extend(ports);
        connected.insert(modem.name.to_string(), up);
    }
    ModemHandle { ports: port_handles, connected, channels: Channels(channels) }
}

/// A client for the modem at `address`.
fn dial(address: &urf::dial::Address) -> Client {
    let endpoint = address
        .endpoint()
        .http2_keep_alive_interval(KEEPALIVE)
        .keep_alive_timeout(KEEPALIVE_ANSWER);
    modem_api::modem_client::ModemClient::new(urf::dial::connect_lazy(address, &endpoint))
}

/// Connect to one modem and start its bridges: a receive loop for
/// the modem, and a transmit loop and a DCD watch per port on it.
fn connect(
    runtime: &tokio::runtime::Handle,
    modem: &ModemSpec,
    client: Client,
) -> (HashMap<crate::port::Name, PortHandle>, tokio::sync::watch::Receiver<bool>) {
    // Build per-port channels.
    // inbound: modem → port (receive path)
    // outbound: port → modem (transmit path)
    let mut port_handles = HashMap::new();
    let mut demux_senders: HashMap<crate::config::ChannelName, Sender<modem_api::Frame>> =
        HashMap::new();

    let mut listed = HashMap::new();
    let (up_tx, up_rx) = tokio::sync::watch::channel(false);

    for spec in &modem.ports {
        let (in_tx, in_rx) = crossbeam_channel::bounded(CHANNEL_CAPACITY);
        let (out_tx, out_rx) = tokio::sync::mpsc::channel::<TransmitRequest>(CHANNEL_CAPACITY);
        let (channel_tx, channel_rx) = crossbeam_channel::unbounded();
        let (modes_tx, modes_rx) = crossbeam_channel::unbounded();
        listed.insert(spec.channel.clone(), modes_tx);

        demux_senders.insert(spec.channel.clone(), in_tx);

        // Spawn a transmit task for this port.
        let channel_name = spec.channel.to_string();
        let tx_client = client.clone();
        let sending_tx = channel_tx.clone();
        runtime.spawn(async move {
            transmit_loop(tx_client, channel_name, out_rx, sending_tx).await;
        });

        // Spawn a DCD watch task for this port.
        let dcd_channel = spec.channel.to_string();
        let dcd_client = client.clone();
        runtime.spawn(async move {
            dcd_watch_loop(dcd_client, dcd_channel, channel_tx).await;
        });

        let modem_up = up_rx.clone();
        port_handles.insert(
            spec.name.clone(),
            PortHandle { rx: in_rx, tx: out_tx, channel_rx, modes_rx, modem_up },
        );
    }

    // Spawn the receive (demux) task.
    let name = modem.name.clone();
    runtime.spawn(async move {
        receive_loop(&name, client, demux_senders, Arc::new(listed), up_tx).await;
    });

    (port_handles, up_rx)
}

// ---------------------------------------------------------------------------
// Background tasks
// ---------------------------------------------------------------------------

/// What a modem stream is called in the log and the metrics.
struct Kind {
    what: &'static str,
    failed: &'static str,
    unopened: &'static str,
}

const RECEIVE: Kind =
    Kind { what: "receive", failed: "receive_stream", unopened: "receive_stream_open" };
const DCD: Kind =
    Kind { what: "DCD watch", failed: "dcd_watch_stream", unopened: "dcd_watch_stream_open" };

#[derive(Debug, thiserror::Error)]
enum Lost {
    #[error("failed to open: {}: {}", .0.code(), .0.message())]
    Unopened(tonic::Status),
    #[error("failed: {}: {}", .0.code(), .0.message())]
    Failed(tonic::Status),
    #[error("ended by the modem")]
    Ended,
}

/// Open a stream to the modem and hand `each` what comes on it,
/// reopening it with exponential backoff whenever it ends or fails,
/// for as long as the runtime lives; `state` hears the stream come
/// and go.
async fn streaming<T, Fut>(
    kind: Kind,
    name: &str,
    mut open: impl FnMut() -> Fut,
    mut state: impl FnMut(bool),
    mut each: impl FnMut(T),
) where
    Fut: Future<Output = Result<tonic::Response<tonic::Streaming<T>>, tonic::Status>>,
{
    let mut backoff = retrying(Duration::from_secs(30));

    loop {
        let why = match open().await {
            Ok(resp) => {
                info!(name, "{} stream connected", kind.what);
                state(true);
                backoff.reset();
                let mut stream = resp.into_inner();

                loop {
                    match stream.message().await {
                        Ok(Some(item)) => each(item),
                        Ok(None) => break Lost::Ended,
                        Err(e) => {
                            crate::metrics::record_grpc_error(kind.failed);
                            break Lost::Failed(e);
                        }
                    }
                }
            }
            Err(e) => {
                crate::metrics::record_grpc_error(kind.unopened);
                Lost::Unopened(e)
            }
        };

        state(false);
        let delay = backoff.wait();
        warn!(name, %why, delay_ms = delay.as_millis(), "no {} stream; trying again", kind.what);
        tokio::time::sleep(delay).await;
    }
}

/// Read from the modem's frame stream and demux to per-port senders.
///
/// Reconnects with exponential backoff when the stream dies.  Runs
/// until the tokio runtime is dropped (ModemHandle dropped).
async fn receive_loop(
    modem: &str,
    client: Client,
    senders: HashMap<crate::config::ChannelName, Sender<modem_api::Frame>>,
    listed: Arc<HashMap<crate::config::ChannelName, Sender<Vec<Mode>>>>,
    up: tokio::sync::watch::Sender<bool>,
) {
    streaming(
        RECEIVE,
        modem,
        || {
            let mut client = client.clone();
            async move { client.receive_frames(modem_api::ReceiveRequest {}).await }
        },
        |connected| {
            let _ = up.send(connected);
            crate::metrics::record_modem_connected(modem, connected);
            if connected {
                tokio::spawn(list_channels(client.clone(), Arc::clone(&listed)));
            }
        },
        |frame| demux_frame(&senders, frame),
    )
    .await;
}

async fn list_channels(
    mut client: Client,
    listed: Arc<HashMap<crate::config::ChannelName, Sender<Vec<Mode>>>>,
) {
    match client.list_channels(modem_api::ListChannelsRequest {}).await {
        Ok(reply) => share_out(&listed, &reply.into_inner().channels),
        Err(e) => {
            crate::metrics::record_grpc_error("list_channels");
            warn!(error = %e, "modem does not list its channels; ports offer their default mode");
        }
    }
}

/// Watch DCD state changes on a channel and forward to a crossbeam sender.
///
/// Subscribes to Timberwolf's WatchDcd stream.  First message is the
/// current state; subsequent messages are edges.  Reconnects with
/// exponential backoff when the stream dies.
async fn dcd_watch_loop(client: Client, channel_name: String, port: Sender<Report>) {
    let tell = |detected| {
        let _ = port.send(Report::Carrier(detected));
    };
    streaming(
        DCD,
        &channel_name,
        || {
            let mut client = client.clone();
            let channel = channel_name.clone();
            async move { client.watch_dcd(modem_api::DcdRequest { channel }).await }
        },
        |connected| {
            if !connected {
                tell(false);
            }
        },
        |event| tell(event.carrier_detected),
    )
    .await;
}

/// Maximum attempts to open a stream for a frame before dropping it.
const MAX_TRANSMIT_ATTEMPTS: u32 = 5;

const MAX_UNANSWERED: usize = 64;

struct Unanswered {
    link: Option<Sender<NoRoute>>,
    waits: Waits,
}

fn dropped_for(answer: &modem_api::TransmitResponse) -> Option<&'static str> {
    if answer.accepted {
        None
    } else if answer.too_late {
        Some("modem_too_late")
    } else {
        Some("transmit_rejected")
    }
}

struct TransmitStream<'a> {
    channel: &'a str,
    frames: Option<tokio::sync::mpsc::Sender<modem_api::TransmitRequest>>,
    results: tonic::Streaming<modem_api::TransmitResponse>,
    unanswered: VecDeque<Unanswered>,
    port: &'a Sender<Report>,
}

impl<'a> TransmitStream<'a> {
    async fn open(
        client: &mut Client,
        channel: &'a str,
        port: &'a Sender<Report>,
    ) -> Result<Self, tonic::Status> {
        let (frames, handed_over) = tokio::sync::mpsc::channel(MAX_UNANSWERED);
        let results = client.transmit(ReceiverStream::new(handed_over)).await?.into_inner();
        Ok(Self { channel, frames: Some(frames), results, unanswered: VecDeque::new(), port })
    }

    async fn carry(
        mut self,
        first: TransmitRequest,
        rx: &mut tokio::sync::mpsc::Receiver<TransmitRequest>,
    ) {
        self.hand_over(first);
        let why = loop {
            let takes_another = self.frames.is_some() && self.unanswered.len() < MAX_UNANSWERED;
            tokio::select! {
                biased;
                result = self.results.message() => match result {
                    Ok(Some(result)) => self.answered(&result),
                    Ok(None) => break Lost::Ended,
                    Err(e) => {
                        crate::metrics::record_grpc_error("transmit_stream");
                        break Lost::Failed(e);
                    }
                },
                request = rx.recv(), if takes_another => match request {
                    Some(request) => self.hand_over(request),
                    None => self.frames = None,
                },
            }
        };
        if !self.unanswered.is_empty() || matches!(why, Lost::Failed(_)) {
            warn!(
                channel = %self.channel,
                %why,
                unanswered = self.unanswered.len(),
                "the transmit stream is gone"
            );
        }
        if self.unanswered.is_empty() {
            return;
        }
        for _ in &self.unanswered {
            crate::metrics::record_frame_dropped("transmit_unanswered");
        }
        self.is_sending(false);
    }

    fn is_sending(&self, sending: bool) {
        let _ = self.port.send(Report::Sending(sending));
    }

    fn hand_over(&mut self, request: TransmitRequest) {
        let (request, unanswered) = request.on_channel(self.channel, Instant::now());
        if self.unanswered.is_empty() {
            self.is_sending(true);
        }
        self.unanswered.push_back(unanswered);
        if let Some(frames) = &self.frames {
            let _ = frames.try_send(request);
        }
    }

    fn answered(&mut self, result: &modem_api::TransmitResponse) {
        let answers = self.unanswered.pop_front();
        if self.unanswered.is_empty() {
            self.is_sending(false);
        }
        let Some(Unanswered { link, waits }) = answers else {
            return;
        };
        if result.accepted {
            waits.tell_went_out();
        }
        if let Some(reason) = dropped_for(result) {
            crate::metrics::record_frame_dropped(reason);
            if result.too_late {
                debug!(channel = %self.channel, reason, "frame dropped by the modem: it waited too long to go out");
            } else {
                warn!(channel = %self.channel, error = result.error, "transmit rejected by modem");
            }
        }
        if let Some(link) = link.filter(|_| result.no_route) {
            let _ = link.try_send(NoRoute);
        }
    }
}

/// Read transmit requests from a port's outbound channel and send via gRPC.
///
/// On consecutive failures, backs off briefly to avoid log spam and
/// give the connection time to recover.  The tonic Channel handles
/// underlying reconnection.  A stream is tried up to
/// `MAX_TRANSMIT_ATTEMPTS` times for a frame before the frame is
/// dropped.
async fn transmit_loop(
    mut client: Client,
    channel_name: String,
    mut rx: tokio::sync::mpsc::Receiver<TransmitRequest>,
    port: Sender<Report>,
) {
    while let Some(request) = rx.recv().await {
        if let Some(stream) = open_transmit_stream(&mut client, &channel_name, &port).await {
            stream.carry(request, &mut rx).await;
        } else {
            crate::metrics::record_frame_dropped("transmit_retries_exhausted");
        }
    }
    // Sender dropped — port is shutting down.
}

async fn open_transmit_stream<'a>(
    client: &mut Client,
    channel: &'a str,
    port: &'a Sender<Report>,
) -> Option<TransmitStream<'a>> {
    let mut backoff = retrying(Duration::from_secs(5));
    let mut attempts = 0;
    loop {
        attempts += 1;
        let why = match TransmitStream::open(client, channel, port).await {
            Ok(stream) => return Some(stream),
            Err(e) => Lost::Unopened(e),
        };
        crate::metrics::record_grpc_error("transmit_stream_open");
        if attempts >= MAX_TRANSMIT_ATTEMPTS {
            warn!(%channel, %why, attempts, "no transmit stream; frame dropped");
            return None;
        }
        let delay = backoff.wait();
        warn!(%channel, %why, delay_ms = delay.as_millis(), "no transmit stream; trying again");
        tokio::time::sleep(delay).await;
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod tests;
