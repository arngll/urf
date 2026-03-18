//! timberwolf — packet radio modem RPC daemon.
//!
//! Reads audio from hardware, demodulates packet frames (AFSK 1200,
//! G3RUH 9600), decodes with multiple L2 framings (HDLC, FX.25, IL2P)
//! in parallel, and exposes frames via gRPC streaming.

mod config;
mod processing;
mod service;
mod telemetry;

use clap::Parser;

pub mod proto {
    tonic::include_proto!("modem");
}

/// Timberwolf packet radio modem daemon.
#[derive(Parser, Debug)]
#[command(name = "timberwolf", about = "Packet radio modem RPC daemon")]
struct Args {
    /// gRPC listen address.
    #[arg(long, default_value = "127.0.0.1:50051")]
    listen: String,

    /// Log level filter (e.g., "info", "debug", "timberwolf=trace").
    #[arg(long, default_value = "info")]
    log_level: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    tracing_subscriber::fmt()
        .with_env_filter(&args.log_level)
        .init();

    tracing::info!("timberwolf starting, listening on {}", args.listen);

    let addr = args.listen.parse()?;

    // Create the gRPC service.
    let (frame_tx, _) = tokio::sync::broadcast::channel(256);
    let svc = service::ModemService::new(frame_tx.clone());

    // TODO: start processing threads per channel, wire to frame_tx.

    // Start gRPC server.
    tonic::transport::Server::builder()
        .add_service(proto::modem_server::ModemServer::new(svc))
        .serve(addr)
        .await?;

    Ok(())
}
