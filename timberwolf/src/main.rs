//! timberwolf — packet radio modem RPC daemon.
//!
//! Reads audio from hardware, demodulates it (AFSK 1200, G3RUH 9600, QPSK
//! and O-QPSK), decodes multiple L2 framings (HDLC, FX.25, IL2P, IEEE
//! 802.15.4) in parallel, and streams the frames to clients over gRPC.

mod card;
mod clock;
mod collision;
pub(crate) mod dcd;
mod key_timer;
mod metrics;
mod ptt;
mod rx_thread;
mod service;
pub(crate) mod signal_meter;
mod stall;
mod stop;
mod sync;
mod telemetry;
pub(crate) mod tx;
mod tx_thread;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use anyhow::{Context, Result};
use clap::Parser;
use tokio::sync::broadcast;

use card::{AudioStreams, Card};
use config::{DaemonConfig, ListenAddr, Port, TlsConfig};
use key_timer::Expired;
use sync::{AtomicBool, Mutex};
use telemetry::ChannelTelemetry;
use timberwolf::{channel_access, config};
use twaudio::backend::AudioBackend;
use twaudio::cpal_backend::CpalBackend;
use twmodem::channel::receive::Receptions;

/// Per-channel shared state accessible by the gRPC service.
pub struct ChannelHandle {
    pub config: config::ChannelConfig,
    pub telemetry: Arc<Mutex<ChannelTelemetry>>,
    pub ptt_active: Arc<AtomicBool>,
    /// A copy of `DcdTracker::is_active()` for other threads to read.  The
    /// tracker lives on the reader thread, and this lets the gRPC handlers
    /// read the DCD state without using the broadcast channel.
    pub dcd_active: Arc<AtomicBool>,
    pub dcd_tx: broadcast::Sender<modem_api::DcdEvent>,
    pub tx_sender: std::sync::mpsc::Sender<tx::TxRequest>,
}

impl ChannelHandle {
    /// Whether the transmitter is currently keyed.
    pub fn is_ptt_active(&self) -> bool {
        self.ptt_active.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether carrier is currently detected.
    pub fn is_dcd_active(&self) -> bool {
        self.dcd_active.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// All channels, keyed by channel ID.
pub type ChannelMap = HashMap<String, ChannelHandle>;

/// Timberwolf packet radio modem daemon.
#[derive(Parser, Debug)]
#[command(name = "timberwolf", about = "Packet radio modem RPC daemon")]
struct Args {
    /// Path to configuration file (KDL format).
    #[arg(required_unless_present = "list_devices")]
    config: Option<std::path::PathBuf>,

    /// Log level filter (e.g., "info", "debug", "timberwolf=trace").
    #[arg(long, default_value = "info")]
    log_level: String,

    /// List available audio devices and exit.
    #[arg(long)]
    list_devices: bool,

    #[arg(long, help = "Check the configuration, say what would run, and exit")]
    check: bool,
}

/// Build a tonic server (with optional TLS) and add the modem service.
fn build_router(
    frame_tx: broadcast::Sender<modem_api::Frame>,
    channels: Arc<ChannelMap>,
    tls: Option<&TlsConfig>,
) -> Result<tonic::transport::server::Router> {
    let mut server = tonic::transport::Server::builder();

    if let Some(tls_cfg) = tls {
        let cert = std::fs::read(&tls_cfg.cert)
            .with_context(|| format!("reading TLS cert: {}", tls_cfg.cert.display()))?;
        let key = std::fs::read(&tls_cfg.key)
            .with_context(|| format!("reading TLS key: {}", tls_cfg.key.display()))?;

        let identity = tonic::transport::Identity::from_pem(cert, key);
        let mut tls = tonic::transport::ServerTlsConfig::new().identity(identity);

        if let Some(ref ca_path) = tls_cfg.client_ca {
            let ca = std::fs::read(ca_path)
                .with_context(|| format!("reading client CA: {}", ca_path.display()))?;
            tls = tls.client_ca_root(tonic::transport::Certificate::from_pem(ca));
        }

        server = server.tls_config(tls).context("configuring TLS")?;
    }

    let svc = service::ModemService::new(frame_tx, channels);
    Ok(server.add_service(modem_api::modem_server::ModemServer::new(svc)))
}

fn listen_of(addr: &ListenAddr) -> Result<urf::listen::Listen> {
    Ok(match addr {
        ListenAddr::Tcp { host, port } => {
            let port = match port {
                Port::Number(n) => n.to_string(),
                Port::Service(name) => name.clone(),
            };
            urf::listen::Listen::Tcp(resolve_tcp(host, &port)?)
        }
        ListenAddr::Unix(path) => urf::listen::Listen::Unix(path.clone()),
    })
}

/// Resolve a host and port/service name to a socket address via getaddrinfo.
fn resolve_tcp(host: &str, port: &str) -> Result<std::net::SocketAddr> {
    use dns_lookup::getaddrinfo;

    let addrs: Vec<_> = getaddrinfo(Some(host), Some(port), None)
        .map_err(|e| anyhow::anyhow!("resolving {}:{}: {:?}", host, port, e))?
        .collect::<std::io::Result<Vec<_>>>()
        .with_context(|| format!("resolving {}:{}", host, port))?;

    addrs
        .first()
        .map(|ai| ai.sockaddr)
        .with_context(|| format!("no addresses found for {}:{}", host, port))
}

fn ptt_for(ch: &config::ChannelConfig) -> Result<Box<dyn ptt::Ptt>> {
    Ok(match &ch.ptt {
        config::PttConfig::NoOp => Box::new(ptt::NoOpPtt),
        config::PttConfig::Serial { line, path } => {
            let line = *line;
            let open = move |path: &Path| -> Result<Box<dyn ptt::SerialPort>> {
                Ok(Box::new(ptt::SerialLinePtt::new(path, line)?))
            };
            Box::new(
                ptt::SerialPtt::open(&ch.id, path, open)
                    .with_context(|| format!("channel '{}': {line} PTT", ch.id))?,
            )
        }
        config::PttConfig::Gpio { chip, line } => Box::new(
            ptt::GpioPtt::open(chip, *line)
                .with_context(|| format!("channel '{}': GPIO PTT", ch.id))?,
        ),
    })
}

fn open_audio(backend: &dyn AudioBackend, ch: &config::ChannelConfig) -> Result<AudioStreams> {
    let stream = ch.stream();
    let output = backend
        .open_output(&ch.device, &stream)
        .map_err(|e| anyhow::anyhow!("channel '{}' TX output: {}", ch.id, e))?;
    // One audio input per channel, shared by its modulations.
    let input = backend
        .open_input(&ch.device, &stream)
        .map_err(|e| anyhow::anyhow!("channel '{}': {}", ch.id, e))?;
    Ok(AudioStreams { output, input })
}

fn configured(path: &Path) -> Result<DaemonConfig> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading config file: {}", path.display()))?;
    DaemonConfig::parse(&text).with_context(|| format!("parsing config file: {}", path.display()))
}

fn print_devices() {
    for dev in CpalBackend::new().list_devices() {
        let dir = match (dev.is_input, dev.is_output) {
            (true, true) => "input/output",
            (true, false) => "input",
            (false, true) => "output",
            (false, false) => "unknown",
        };
        println!("{}\t{}\t{}", dev.id, dev.name, dir);
    }
}

fn meters(enabled: bool) -> Result<Option<opentelemetry_sdk::metrics::SdkMeterProvider>> {
    enabled
        .then(|| {
            tracing::info!("OpenTelemetry metrics enabled");
            metrics::init().context("initializing OTel metrics")
        })
        .transpose()
}

#[tokio::main]
async fn main() -> Result<()> {
    let Args { config: Some(config_path), list_devices: false, log_level, check } = Args::parse()
    else {
        print_devices();
        return Ok(());
    };

    let cfg = configured(&config_path)?;
    if check {
        println!("{}", cfg.summary().join("\n"));
        return Ok(());
    }

    let telemetry = urf::telemetry::TelemetryConfig {
        log_filter: log_level,
        ..urf::telemetry::TelemetryConfig::default()
    };
    let _telemetry = urf::telemetry::init("timberwolf", &telemetry)?;

    let _meter_provider = meters(cfg.server.telemetry)?;

    tracing::info!(
        "timberwolf starting: {} channel(s), {} listener(s)",
        cfg.channels.len(),
        cfg.server.listen.len(),
    );

    // The demodulator threads send frames on this channel and the gRPC
    // streams receive them.
    let (frame_tx, _) = broadcast::channel(256);

    let started = std::time::Instant::now();
    let mut channels: ChannelMap = HashMap::new();

    // Join handles for the receive threads, for a clean shutdown.
    let mut rx_threads: Vec<std::thread::JoinHandle<()>> = Vec::new();
    let mut tx_threads: Vec<std::thread::JoinHandle<()>> = Vec::new();

    // Tells the reader threads to stop.
    let shutdown_flag = Arc::new(AtomicBool::new(false));
    let tx_stop = stop::Stop::default();

    // Open audio devices and spawn processing threads.
    let backend = Arc::new(CpalBackend::new());
    let (failed, mut failures) = tokio::sync::mpsc::unbounded_channel::<anyhow::Error>();
    for ch in &cfg.channels {
        // One telemetry record per channel, shared by the threads for all
        // of its modulations.
        let telem = Arc::new(Mutex::new(ChannelTelemetry::since(started)));

        let dcd_active = Arc::new(AtomicBool::new(dcd::BUSY_AT_START));
        let dcd_muted = Arc::new(AtomicBool::new(false));

        let stream = ch.stream();
        let card = {
            let (backend, channel) = (Arc::clone(&backend), ch.clone());
            Card::open(&ch.id, &ch.device, std::time::Instant::now(), move || {
                open_audio(backend.as_ref(), &channel)
            })?
        };

        // Each channel has one TX thread, which keys PTT and owns all of the
        // TX encoders.
        let (tx_send, ptt_active) = {
            let (tx_send, tx_recv) = std::sync::mpsc::channel::<tx::TxRequest>();
            let (ptt, key_timer) = key_timer::timed(&ch.id, ptt_for(ch)?, clock::SystemClock);
            stop::spawn(format!("{}-key-timer", ch.id), failed.clone(), move || {
                match key_timer.run() {
                    Expired::Unkeyed(failure) => Err(failure),
                    Expired::StillKeyed(failure) => stop::end_at_once(failure),
                }
            })
            .with_context(|| format!("spawning the key timer for channel '{}'", ch.id))?;

            let ptt_active = Arc::new(AtomicBool::new(false));

            let tx_channel_id = ch.id.clone();
            let tx_modulations = ch.modulations.clone();
            let tx_delay = ch.tx_delay;
            let tx_tail = ch.tx_tail;
            let il2p_fec_level_bit = ch.il2p_fec_level_bit;
            let transmitter = tx_thread::Transmitter::new(
                ch.access,
                dcd_active.clone(),
                dcd_muted.clone(),
                card.output(),
                Box::new(ptt),
                ptt_active.clone(),
                tx_stop.clone(),
            );

            let tx_handle = stop::spawn(format!("{}-tx", ch.id), failed.clone(), move || {
                tx_thread::run_tx(
                    &tx_thread::Transmitting {
                        channel_id: tx_channel_id,
                        modulations: tx_modulations,
                        stream,
                        tx_delay,
                        tx_tail,
                        il2p_fec_level_bit,
                    },
                    transmitter,
                    &tx_recv,
                );
                Ok(())
            })
            .with_context(|| format!("spawning TX thread for channel '{}'", ch.id))?;
            tx_threads.push(tx_handle);

            (tx_send, ptt_active)
        };

        let (dcd_tx, _) = broadcast::channel::<modem_api::DcdEvent>(64);

        channels.insert(
            ch.id.clone(),
            ChannelHandle {
                config: ch.clone(),
                telemetry: telem.clone(),
                ptt_active: ptt_active.clone(),
                dcd_active: dcd_active.clone(),
                dcd_tx: dcd_tx.clone(),
                tx_sender: tx_send,
            },
        );

        // The reader sends each chunk of audio to every modulation's
        // thread, on a channel per modulation.
        let (reader_ends, demodulator_ends): (Vec<_>, Vec<_>) =
            ch.modulations.iter().map(|_| rx_thread::demodulator_link(4)).unzip();

        // The DCD hold time comes from the configuration, or else is the
        // shortest of the default times for the channel's modulations.
        let dcd_hold_ms = match ch.dcd_hold {
            Some(d) => d.as_secs_f64() * 1000.0,
            None => ch
                .modulations
                .iter()
                .map(|m| match m {
                    config::ModulationConfig::Afsk1200(_) => 50.0,
                    config::ModulationConfig::G3ruh9600 => 10.0,
                    config::ModulationConfig::Qpsk(_) | config::ModulationConfig::Oqpsk(_) => 20.0,
                })
                .fold(f64::INFINITY, f64::min),
        };

        {
            let channel_id = ch.id.clone();
            let telem = telem.clone();
            let dcd_active = dcd_active.clone();
            let dcd_tx = dcd_tx.clone();
            let muted = (ch.access.duplex == channel_access::Duplex::Half).then_some(dcd_muted);
            let shutdown = shutdown_flag.clone();

            let handle = stop::spawn(format!("{}-reader", ch.id), failed.clone(), move || {
                rx_thread::run_reader(
                    &channel_id,
                    stream,
                    card,
                    &mut clock::SystemClock,
                    &telem,
                    &dcd_active,
                    &dcd_tx,
                    &reader_ends,
                    &shutdown,
                    dcd_hold_ms,
                    muted,
                )
            })
            .with_context(|| format!("spawning reader for channel '{}'", ch.id))?;
            rx_threads.push(handle);
        }

        let receiving = Arc::new(rx_thread::Receiving {
            channel_id: ch.id.clone(),
            framings: ch.framings.clone(),
            stream,
            receptions: Receptions::default(),
        });
        for (modulation, demodulator_end) in ch.modulations.iter().zip(demodulator_ends) {
            let receiving = Arc::clone(&receiving);
            let modulation = modulation.clone();
            let frame_broadcast = frame_tx.clone();
            let telem = telem.clone();

            tracing::info!(
                channel = %ch.id,
                modulation = ?modulation,
                framings = ?ch.framings,
                "starting demod thread",
            );

            let name = format!("{}-{:?}", ch.id, modulation);
            let handle = stop::spawn(name, failed.clone(), move || {
                rx_thread::run_channel(
                    &receiving,
                    &modulation,
                    &demodulator_end,
                    frame_broadcast,
                    &telem,
                );
                Ok(())
            })
            .with_context(|| format!("spawning demod for channel '{}'", ch.id))?;
            rx_threads.push(handle);
        }
    }

    if let Some(tls_cfg) = cfg.server.listen.iter().find_map(|addr| cfg.server.tls_for(addr)) {
        if tls_cfg.client_ca.is_some() {
            tracing::info!("TLS enabled with mTLS (client certificates required)");
        } else {
            tracing::info!("TLS enabled (server-only, no client auth)");
        }
    }

    let channels = Arc::new(channels);

    // Serve on all configured listeners concurrently.
    let mut futures: Vec<tokio::task::JoinHandle<Result<()>>> = Vec::new();

    for addr in &cfg.server.listen {
        let listen = listen_of(addr)?;
        let bound =
            urf::listen::bind(&listen).await.with_context(|| format!("binding {listen}"))?;

        tracing::info!("listening on {}", listen);

        let router =
            build_router(frame_tx.clone(), Arc::clone(&channels), cfg.server.tls_for(addr))?;
        futures.push(tokio::spawn(async move {
            urf::listen::serve(bound.incoming(), router)
                .await
                .with_context(|| format!("server on {listen} failed"))
        }));
    }

    if futures.is_empty() {
        anyhow::bail!("no listen addresses configured");
    }

    // Wait for a shutdown signal, for a server to exit, or for a channel's
    // thread to fail.  SIGHUP reloads the configuration without shutting
    // down.
    let mut signals = urf::shutdown::Signals::register_with_reload()
        .context("registering the signal handlers")?;

    let outcome = loop {
        tokio::select! {
            asked = signals.next() => {
                if asked == urf::shutdown::Asked::Stop {
                    tracing::info!("received a shutdown signal, shutting down");
                    break Ok(());
                }
                tracing::info!("received SIGHUP, reloading config");
                match std::fs::read_to_string(&config_path)
                    .map_err(anyhow::Error::from)
                    .and_then(|text| DaemonConfig::parse(&text))
                {
                    Ok(new_cfg) => {
                        tracing::info!(
                            channels = new_cfg.channels.len(),
                            listeners = new_cfg.server.listen.len(),
                            "config reloaded successfully (changes take effect on restart)"
                        );
                    }
                    Err(e) => {
                        tracing::error!("config reload failed: {:#}", e);
                    }
                }
            }
            (served, _, _) = futures::future::select_all(&mut futures) => {
                break served
                    .context("server task failed")
                    .and_then(|served| served)
                    .inspect_err(|failure| tracing::error!("{failure:#}"));
            }
            Some(failure) = failures.recv() => break Err(failure),
        }
    };

    tracing::info!("timberwolf shutting down");

    // Abort the gRPC listener tasks.
    for task in &futures {
        task.abort();
    }

    tx_stop.ask(std::time::Instant::now());
    let mut still_running = stop::join_within(tx_threads, stop::TRANSMITTERS_LIMIT);

    // Tell the reader threads to stop.  The demodulator threads exit when
    // their readers do.
    shutdown_flag.store(true, Ordering::Relaxed);
    still_running.extend(stop::join_within(rx_threads, stop::RECEIVERS_LIMIT));

    if still_running.is_empty() {
        tracing::info!("shutdown complete");
    } else {
        tracing::error!("exiting while threads still run: {}", still_running.join(", "));
    }
    stop::outcome(outcome, &mut failures)
}

#[cfg(test)]
mod tests;
