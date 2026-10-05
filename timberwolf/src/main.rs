//! timberwolf — packet radio modem RPC daemon.
//!
//! Reads audio from hardware, demodulates packet frames (AFSK 1200,
//! G3RUH 9600), decodes with multiple L2 framings (HDLC, FX.25, IL2P)
//! in parallel, and exposes frames via gRPC streaming.

mod collision;
mod config;
pub(crate) mod dcd;
mod metrics;
mod processing;
mod ptt;
mod service;
pub(crate) mod signal_meter;
mod telemetry;
pub(crate) mod tx;
mod tx_thread;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use clap::Parser;
use tokio::sync::broadcast;

use config::{DaemonConfig, ListenAddr, Port, TlsConfig};
use telemetry::ChannelTelemetry;
use twaudio::backend::{AudioBackend, StreamConfig};
use twaudio::cpal_backend::CpalBackend;

// The generated client returns a large Err variant; it is tonic's
// shape, not ours to change.
#[allow(clippy::result_large_err)]
pub mod proto {
    tonic::include_proto!("modem");
}

impl From<config::Modulation> for modem_api::Modulation {
    fn from(m: config::Modulation) -> Self {
        match m {
            config::Modulation::Afsk1200 => Self::Afsk1200,
            config::Modulation::G3ruh9600 => Self::G3ruh9600,
            config::Modulation::Qpsk => Self::Qpsk,
            config::Modulation::Oqpsk => Self::Oqpsk,
        }
    }
}

impl From<config::Framing> for modem_api::Framing {
    fn from(f: config::Framing) -> Self {
        match f {
            config::Framing::Hdlc => Self::Hdlc,
            config::Framing::Fx25 => Self::Fx25,
            config::Framing::Il2p => Self::Il2p,
            config::Framing::Ieee802154 => Self::Ieee802154,
        }
    }
}

/// Per-channel shared state accessible by the gRPC service.
pub struct ChannelHandle {
    pub config: config::ChannelConfig,
    pub telemetry: Arc<Mutex<ChannelTelemetry>>,
    pub ptt_active: Arc<AtomicBool>,
    /// Shadow of `DcdTracker::is_active()` for cross-thread reads.
    /// The tracker lives on the reader thread; this lets gRPC handlers
    /// read DCD state without touching the broadcast channel.
    pub dcd_active: Arc<AtomicBool>,
    pub dcd_tx: broadcast::Sender<modem_api::DcdEvent>,
    pub tx_sender: std::sync::mpsc::Sender<tx::TxRequest>,
}

impl ChannelHandle {
    /// Whether the transmitter is currently keyed.
    pub fn is_ptt_active(&self) -> bool {
        self.ptt_active.load(std::sync::atomic::Ordering::Relaxed)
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
    #[arg(short, long, default_value = "/etc/timberwolf/config.kdl")]
    config: String,

    /// Log level filter (e.g., "info", "debug", "timberwolf=trace").
    #[arg(long, default_value = "info")]
    log_level: String,

    /// List available audio devices and exit.
    #[arg(long)]
    list_devices: bool,
}

/// Build a tonic server (with optional TLS) and add the modem service.
fn build_router(
    frame_tx: broadcast::Sender<modem_api::Frame>,
    channels: Arc<ChannelMap>,
    tls: &Option<TlsConfig>,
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

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();

    // List audio devices and exit if requested.
    if args.list_devices {
        let backend = CpalBackend::new();
        for dev in backend.list_devices() {
            let dir = match (dev.is_input, dev.is_output) {
                (true, true) => "input/output",
                (true, false) => "input",
                (false, true) => "output",
                (false, false) => "unknown",
            };
            println!("{}\t{}\t{}", dev.id, dev.name, dir);
        }
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(&args.log_level)
        .init();

    // Load configuration.
    let config_text = std::fs::read_to_string(&args.config)
        .with_context(|| format!("reading config file: {}", args.config))?;
    let cfg = DaemonConfig::parse(&config_text)
        .with_context(|| format!("parsing config file: {}", args.config))?;

    // Initialize OTel metrics if enabled.
    let _meter_provider = if cfg.server.telemetry {
        tracing::info!("OpenTelemetry metrics enabled");
        Some(metrics::init().context("initializing OTel metrics")?)
    } else {
        None
    };

    tracing::info!(
        "timberwolf starting: {} channel(s), {} listener(s)",
        cfg.channels.len(),
        cfg.server.listen.len(),
    );

    // Frame broadcast channel — processing threads send, gRPC streams receive.
    let (frame_tx, _) = broadcast::channel(256);

    // Per-channel state: config, telemetry, PTT, TX sender.
    let mut channels: ChannelMap = HashMap::new();

    // Processing thread join handles for clean shutdown.
    let mut thread_handles: Vec<std::thread::JoinHandle<()>> = Vec::new();

    // Shutdown flag for RX processing threads.
    let shutdown_flag = Arc::new(AtomicBool::new(false));

    // Open audio devices and spawn processing threads.
    let backend = CpalBackend::new();
    for ch in &cfg.channels {
        // One shared telemetry per channel (shared across modulation threads).
        let telem = Arc::new(Mutex::new(ChannelTelemetry::new()));

        // Per-channel TX thread: owns audio output, PTT, all TX encoders.
        let (tx_send, ptt_active) = {
            let audio_out = backend
                .open_output(
                    &ch.device,
                    &StreamConfig {
                        sample_rate: ch.sample_rate,
                        channels: 1, // TX is always mono (modulator produces mono)
                    },
                )
                .map_err(|e| anyhow::anyhow!("channel '{}' TX output: {}", ch.id, e))?;

            let (tx_send, tx_recv) = std::sync::mpsc::channel::<tx::TxRequest>();
            let ptt_impl: Box<dyn ptt::Ptt> = match &ch.ptt {
                config::PttConfig::NoOp => Box::new(ptt::NoOpPtt),
                config::PttConfig::SerialRts(path) => Box::new(
                    ptt::SerialRtsPtt::new(path.clone())
                        .map_err(|e| anyhow::anyhow!("channel '{}': RTS PTT: {}", ch.id, e))?,
                ),
                config::PttConfig::SerialDtr(path) => Box::new(
                    ptt::SerialDtrPtt::new(path.clone())
                        .map_err(|e| anyhow::anyhow!("channel '{}': DTR PTT: {}", ch.id, e))?,
                ),
                config::PttConfig::Gpio(pin) => Box::new(
                    ptt::GpioPtt::new(*pin)
                        .map_err(|e| anyhow::anyhow!("channel '{}': GPIO PTT: {}", ch.id, e))?,
                ),
            };

            let ptt_active = Arc::new(AtomicBool::new(false));
            let ptt_active_clone = ptt_active.clone();

            let tx_channel_id = ch.id.clone();
            let tx_modulations = ch.modulations.clone();
            let tx_sample_rate = ch.sample_rate;
            let tx_delay = ch.tx_delay;
            let tx_tail = ch.tx_tail;

            let tx_handle = std::thread::Builder::new()
                .name(format!("{}-tx", ch.id))
                .spawn(move || {
                    tx_thread::run_tx(
                        tx_thread::Transmitting {
                            channel_id: tx_channel_id,
                            modulations: tx_modulations,
                            sample_rate: tx_sample_rate,
                            tx_delay,
                            tx_tail,
                        },
                        audio_out,
                        ptt_impl,
                        ptt_active_clone,
                        tx_recv,
                    );
                })
                .with_context(|| format!("spawning TX thread for channel '{}'", ch.id))?;
            thread_handles.push(tx_handle);

            (tx_send, ptt_active)
        };

        let dcd_active = Arc::new(AtomicBool::new(false));
        let (dcd_tx, _) = broadcast::channel::<modem_api::DcdEvent>(64);

        channels.insert(
            ch.id.clone(),
            ChannelHandle {
                config: ch.clone(),
                telemetry: telem.clone(),
                ptt_active,
                dcd_active: dcd_active.clone(),
                dcd_tx: dcd_tx.clone(),
                tx_sender: tx_send,
            },
        );

        // Determine widest audio channel count needed by any modulation.
        let audio_channels: u16 = ch
            .modulations
            .iter()
            .map(|m| match m {
                config::ModulationConfig::Qpsk(p) | config::ModulationConfig::Oqpsk(p)
                    if matches!(p.baseband, config::BasebandMode::Direct) =>
                {
                    2
                }
                _ => 1,
            })
            .max()
            .unwrap_or(1);

        // Single audio input per channel.
        let audio_in = backend
            .open_input(
                &ch.device,
                &StreamConfig {
                    sample_rate: ch.sample_rate,
                    channels: audio_channels,
                },
            )
            .map_err(|e| anyhow::anyhow!("channel '{}': {}", ch.id, e))?;

        // Per-modulation fan-out channels.
        let mut audio_txs = Vec::new();
        let mut audio_rxs = Vec::new();
        for _ in &ch.modulations {
            let (tx, rx) = crossbeam_channel::bounded::<std::sync::Arc<[f32]>>(4);
            audio_txs.push(tx);
            audio_rxs.push(rx);
        }

        // DCD hold time: from config or derived from fastest baud rate.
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

        // Spawn reader thread (one per channel).
        {
            let channel_id = ch.id.clone();
            let telem = telem.clone();
            let dcd_active = dcd_active.clone();
            let dcd_tx = dcd_tx.clone();
            let shutdown = shutdown_flag.clone();
            let sample_rate = ch.sample_rate;

            let handle = std::thread::Builder::new()
                .name(format!("{}-reader", ch.id))
                .spawn(move || {
                    processing::run_reader(
                        channel_id,
                        sample_rate,
                        audio_in,
                        telem,
                        dcd_active,
                        dcd_tx,
                        audio_txs,
                        audio_channels,
                        shutdown,
                        dcd_hold_ms,
                    );
                })
                .with_context(|| format!("spawning reader for channel '{}'", ch.id))?;
            thread_handles.push(handle);
        }

        // Spawn per-modulation demod threads.
        for (modulation, audio_rx) in ch.modulations.iter().zip(audio_rxs) {
            let channel_id = ch.id.clone();
            let modulation = modulation.clone();
            let framings = ch.framings.clone();
            let sample_rate = ch.sample_rate;
            let frame_broadcast = frame_tx.clone();
            let telem = telem.clone();
            let shutdown = shutdown_flag.clone();

            tracing::info!(
                channel = %ch.id,
                modulation = ?modulation,
                framings = ?framings,
                "starting demod thread",
            );

            let handle = std::thread::Builder::new()
                .name(format!("{}-{:?}", channel_id, modulation))
                .spawn(move || {
                    processing::run_channel(
                        channel_id,
                        modulation,
                        framings,
                        sample_rate,
                        audio_rx,
                        frame_broadcast,
                        telem,
                        shutdown,
                    );
                })
                .with_context(|| format!("spawning demod for channel '{}'", ch.id))?;
            thread_handles.push(handle);
        }
    }

    if let Some(ref tls_cfg) = cfg.server.tls {
        if tls_cfg.client_ca.is_some() {
            tracing::info!("TLS enabled with mTLS (client certificates required)");
        } else {
            tracing::info!("TLS enabled (server-only, no client auth)");
        }
    }

    // Wrap channel map in Arc for sharing across listeners.
    let channels = Arc::new(channels);

    // Serve on all configured listeners concurrently.
    let mut futures: Vec<tokio::task::JoinHandle<Result<()>>> = Vec::new();

    for addr in &cfg.server.listen {
        match addr {
            ListenAddr::Tcp { host, port } => {
                let port_str = match port {
                    Port::Number(n) => n.to_string(),
                    Port::Service(name) => name.clone(),
                };
                let socket_addr = resolve_tcp(host, &port_str)?;

                tracing::info!("listening on tcp://{}", socket_addr);

                let router =
                    build_router(frame_tx.clone(), Arc::clone(&channels), &cfg.server.tls)?;
                futures.push(tokio::spawn(async move {
                    router.serve(socket_addr).await.context("TCP server failed")
                }));
            }
            ListenAddr::Unix(path) => {
                if path.exists() {
                    std::fs::remove_file(path)
                        .with_context(|| format!("removing stale socket: {}", path.display()))?;
                }
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("creating socket dir: {}", parent.display()))?;
                }

                let uds = tokio::net::UnixListener::bind(path)
                    .with_context(|| format!("binding unix socket: {}", path.display()))?;
                let stream = tokio_stream::wrappers::UnixListenerStream::new(uds);

                tracing::info!("listening on unix://{}", path.display());

                let router =
                    build_router(frame_tx.clone(), Arc::clone(&channels), &cfg.server.tls)?;
                futures.push(tokio::spawn(async move {
                    router
                        .serve_with_incoming(stream)
                        .await
                        .context("UDS server failed")
                }));
            }
        }
    }

    if futures.is_empty() {
        anyhow::bail!("no listen addresses configured");
    }

    // Wait for shutdown signal or server exit.
    // SIGHUP triggers config reload without shutting down.
    let config_path = args.config.clone();
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("failed to register SIGTERM handler");
    let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .expect("failed to register SIGHUP handler");

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("received SIGINT, shutting down");
                break;
            }
            _ = sigterm.recv() => {
                tracing::info!("received SIGTERM, shutting down");
                break;
            }
            _ = sighup.recv() => {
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
                // Continue running — SIGHUP doesn't shut down.
            }
            (result, _, _) = futures::future::select_all(&mut futures) => {
                if let Err(e) = result {
                    tracing::error!("server task failed: {:?}", e);
                }
                break;
            }
        }
    }

    tracing::info!("timberwolf shutting down");

    // Abort gRPC listener tasks so they release Arc<ChannelMap>.
    for task in &futures {
        task.abort();
    }

    // Signal RX processing threads to stop.
    shutdown_flag.store(true, Ordering::Relaxed);

    // Drop channel map — TX senders drop, TX threads see Disconnected and exit.
    drop(channels);

    // Join processing threads.
    for handle in thread_handles {
        let name = handle.thread().name().unwrap_or("unnamed").to_string();
        if let Err(e) = handle.join() {
            tracing::error!(thread = %name, "processing thread panicked: {:?}", e);
        } else {
            tracing::debug!(thread = %name, "processing thread exited");
        }
    }

    tracing::info!("shutdown complete");
    Ok(())
}
