//! Multi-protocol packet radio node daemon.
//!
//! Connects to timberwolf softmodem via gRPC, spawns per-port OS threads
//! for frame processing, and routes traffic between AX.25, ARNGLL, and
//! NET/ROM protocols.  The protocol crate provides all pure logic; this
//! crate handles I/O, configuration, and thread orchestration.

mod config;
mod modem_adapter;
mod port;

pub mod modem {
    tonic::include_proto!("modem");
}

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
        let mut port_thread = port::Port::new(port_config, node_id, hamaddrs.clone(), port_handle);
        let thread = std::thread::Builder::new()
            .name(format!("port-{name}"))
            .spawn(move || port_thread.run())?;
        threads.push(thread);
    }

    info!("all port threads started, waiting for shutdown");

    // Port threads exit when modem channels disconnect.
    for t in threads {
        if let Err(e) = t.join() {
            tracing::error!("port thread panicked: {e:?}");
        }
    }

    // modem handle dropped here — runtime shuts down.
    drop(modem);

    Ok(())
}
