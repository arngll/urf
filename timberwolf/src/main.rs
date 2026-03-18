//! timberwolf — packet radio modem RPC daemon.
//!
//! Reads audio from hardware, demodulates packet frames (AFSK 1200,
//! G3RUH 9600), decodes with multiple L2 framings (HDLC, FX.25, IL2P)
//! in parallel, and exposes frames via gRPC streaming.

mod config;
mod processing;
mod service;
mod telemetry;

use anyhow::{Context, Result};
use clap::Parser;

use config::{DaemonConfig, ListenAddr, Port};
use twaudio::backend::{AudioBackend, StreamConfig};
use twaudio::cpal_backend::CpalBackend;

pub mod proto {
    tonic::include_proto!("modem");
}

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
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();

    tracing_subscriber::fmt()
        .with_env_filter(&args.log_level)
        .init();

    // Load configuration.
    let config_text = std::fs::read_to_string(&args.config)
        .with_context(|| format!("reading config file: {}", args.config))?;
    let cfg = DaemonConfig::parse(&config_text)
        .with_context(|| format!("parsing config file: {}", args.config))?;

    tracing::info!(
        "timberwolf starting: {} channel(s), {} listener(s)",
        cfg.channels.len(),
        cfg.server.listen.len(),
    );

    // Frame broadcast channel — processing threads send, gRPC streams receive.
    let (frame_tx, _) = tokio::sync::broadcast::channel(256);

    // Open audio devices and spawn processing threads.
    let backend = CpalBackend::new();
    for ch in &cfg.channels {
        for &modulation in &ch.modulations {
            let audio_in = backend
                .open_input(
                    &ch.device,
                    &StreamConfig {
                        sample_rate: ch.sample_rate,
                        channels: 1,
                    },
                )
                .map_err(|e| anyhow::anyhow!("channel '{}': {}", ch.id, e))?;

            let channel_id = ch.id.clone();
            let framings = ch.framings.clone();
            let sample_rate = ch.sample_rate;
            let tx = frame_tx.clone();

            tracing::info!(
                channel = %ch.id,
                modulation = ?modulation,
                framings = ?framings,
                "starting processing thread",
            );

            std::thread::Builder::new()
                .name(format!("{}-{:?}", channel_id, modulation))
                .spawn(move || {
                    processing::run_channel(
                        channel_id,
                        modulation,
                        framings,
                        sample_rate,
                        audio_in,
                        tx,
                    );
                })
                .with_context(|| format!("spawning thread for channel '{}'", ch.id))?;
        }
    }

    // Build the gRPC server.
    let svc = service::ModemService::new(frame_tx.clone());
    let router =
        tonic::transport::Server::builder().add_service(proto::modem_server::ModemServer::new(svc));

    // Serve on the first configured listener.
    // TODO: serve on multiple addresses concurrently.
    let addr = cfg
        .server
        .listen
        .first()
        .context("no listen addresses configured")?;

    match addr {
        ListenAddr::Tcp { host, port } => {
            let port_num = match port {
                Port::Number(n) => *n,
                Port::Service(name) => {
                    anyhow::bail!("service name resolution not yet implemented: '{}'", name);
                }
            };
            let socket_addr: std::net::SocketAddr = format!("{}:{}", host, port_num)
                .parse()
                .with_context(|| format!("invalid listen address: {}:{}", host, port_num))?;

            tracing::info!("listening on tcp://{}", socket_addr);
            router.serve(socket_addr).await?;
        }
        ListenAddr::Unix(path) => {
            // Remove stale socket if it exists.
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
            router.serve_with_incoming(stream).await?;
        }
    }

    Ok(())
}
