//! Multi-protocol packet radio node daemon.
//!
//! Connects to timberwolf softmodem via gRPC, spawns per-port OS threads
//! for frame processing, and routes traffic between AX.25, ARNGLL, and
//! NET/ROM protocols.  The protocol crate provides all pure logic; this
//! crate handles I/O, configuration, and thread orchestration.

mod config;
#[allow(dead_code)] // Callers arrive with port refactor and main wiring.
mod link_thread;
mod metrics;
mod modem_adapter;
mod port;
#[allow(dead_code)] // Callers arrive with port refactor and main wiring.
mod switch;

pub mod modem {
    tonic::include_proto!("modem");
}

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::Context;
use clap::Parser;
use tracing::info;

/// Multi-protocol packet radio node.
#[derive(Parser)]
#[command(name = "ukza", about = "Multi-protocol packet radio node")]
struct Args {
    /// Path to KDL configuration file.
    config: std::path::PathBuf,

    /// Timberwolf modem gRPC address.
    #[arg(long, default_value = "http://localhost:50051")]
    address: String,
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let args = Args::parse();

    // Load and parse configuration.
    let config_text = std::fs::read_to_string(&args.config)?;
    let config = config::Config::parse(&config_text)?;

    // Build port specifications from config for the modem adapter.
    let port_specs: Vec<modem_adapter::PortSpec> = config
        .ports
        .values()
        .map(|p| modem_adapter::PortSpec {
            name: p.name.clone(),
            channel: p.channel.clone(),
        })
        .collect();

    // Initialize OTel metrics if enabled.
    let _meter_provider = if config.node.telemetry {
        info!("OpenTelemetry metrics enabled");
        Some(metrics::init().context("initializing OTel metrics")?)
    } else {
        None
    };

    // Register signal handlers for graceful shutdown.
    let shutdown = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&shutdown))?;
    signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&shutdown))?;

    info!("connecting to timberwolf at {}", args.address);
    let mut modem = modem_adapter::start(&args.address, &port_specs)?;

    let node_id = protocol::station::Id::from(config.node.callsign);
    let hamaddrs = vec![config.node.hamaddr];

    // Spawn a thread per port.  Each thread takes ownership of its
    // PortHandle (the crossbeam Receiver is not Clone).
    let mut threads = Vec::new();
    for (name, port_handle) in modem.ports.drain() {
        let port_config = config
            .ports
            .get(&name)
            .expect("modem port missing from config");
        let mut port_thread = port::Port::new(
            port_config,
            node_id,
            hamaddrs.clone(),
            port_handle,
            Arc::clone(&shutdown),
            config.peers.clone(),
        );
        let thread = std::thread::Builder::new()
            .name(format!("port-{name}"))
            .spawn(move || port_thread.run())?;
        threads.push(thread);
    }

    info!("all port threads started, waiting for shutdown");

    // Port threads exit when modem channels disconnect or shutdown signal fires.
    let mut had_panic = false;
    for t in threads {
        if let Err(e) = t.join() {
            tracing::error!("port thread panicked: {e:?}");
            had_panic = true;
        }
    }

    // modem handle dropped here — runtime shuts down.
    drop(modem);

    if had_panic {
        std::process::exit(1);
    }

    Ok(())
}
