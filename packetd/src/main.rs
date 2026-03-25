//! Multi-protocol packet radio node daemon.
//!
//! Connects to timberwolf softmodem via gRPC, spawns per-port OS threads
//! for frame processing, and routes traffic between AX.25, ARNGLL, and
//! NET/ROM protocols.  The protocol crate provides all pure logic; this
//! crate handles I/O, configuration, and thread orchestration.

mod config;
mod link_thread;
mod metrics;
mod modem_adapter;
mod port;
mod switch;

pub mod modem {
    tonic::include_proto!("modem");
}

use std::collections::BTreeMap;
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

    // Build Mac and transmit channels per port.  The switch holds
    // Arc<Mac> per PortId; each port thread receives on port_rx.
    let mut macs: BTreeMap<port::Id, Arc<port::Mac>> = BTreeMap::new();
    let mut port_rxs: BTreeMap<String, (port::Id, crossbeam_channel::Receiver<bytes::Bytes>)> =
        BTreeMap::new();
    for (i, (name, port_cfg)) in config.ports.iter().enumerate() {
        let port_id = port::Id(i as u16);
        let (tx, rx) = crossbeam_channel::bounded(128);
        let local_id = port_cfg.callsign.unwrap_or(node_id);
        let mac = Arc::new(port::Mac::new(
            name.clone(),
            local_id,
            hamaddrs.clone(),
            port_cfg.digipeat_aliases.clone(),
            protocol::ax25::state::NegotiatedParams::from_config(
                port_cfg.ax25.window_size,
                port_cfg.ax25.max_frame_size,
                port_cfg.ax25.t1,
                port_cfg.ax25.t2,
                port_cfg.ax25.t3,
                port_cfg.ax25.n2,
            ),
            port_cfg.default_modulation.baud_rate(),
            std::time::Duration::from_secs(port_cfg.ax25.kill_timeout_secs.into()),
            config.peers.clone(),
            tx,
        ));
        macs.insert(port_id, mac);
        port_rxs.insert(name.clone(), (port_id, rx));
    }

    // Management channel for switch commands (NewLink, LinkDown).
    let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
    let switch = switch::Handle::new(Arc::new(macs), mgmt_tx);

    // Spawn the switch management thread.
    let mgmt_switch = switch.clone();
    let mgmt_thread = std::thread::Builder::new()
        .name("switch-mgmt".into())
        .spawn(move || switch::run_management(mgmt_rx, mgmt_switch))?;

    // Spawn a thread per port.  Each thread takes ownership of its
    // PortHandle (the crossbeam Receiver is not Clone).
    let mut threads = Vec::new();
    for (name, port_handle) in modem.ports.drain() {
        let port_config = config
            .ports
            .get(&name)
            .expect("modem port missing from config");
        let (port_id, port_rx) = port_rxs.remove(&name).expect("port_rx missing for port");
        let switch_port = port::SwitchPort {
            switch: switch.clone(),
            port_rx,
        };
        let mut port_thread = port::Port::new(
            port_config,
            port_id,
            node_id,
            hamaddrs.clone(),
            port_handle,
            Arc::clone(&shutdown),
            switch_port,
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
    info!("all port threads exited");

    // Tell the management thread to shut down, then drop our switch
    // handle so the management channel closes after all link threads exit.
    switch.shutdown();
    drop(switch);
    if let Err(e) = mgmt_thread.join() {
        tracing::error!("management thread panicked: {e:?}");
        had_panic = true;
    }
    info!("management thread exited");

    // Modem handle dropped here — runtime shuts down.
    drop(modem);

    if had_panic {
        std::process::exit(1);
    }

    Ok(())
}
