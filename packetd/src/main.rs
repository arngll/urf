//! Multi-protocol packet radio node daemon.
//!
//! Connects to each modem over gRPC, spawns an OS thread per port and per
//! AX.25 link, routes frames through the switch (digipeat, links,
//! ARNGLL relay), runs the NET/ROM router with INP3 and the ROSE
//! switch over the links they own, and serves the session interface to
//! usrv on the one runtime the process owns.  The protocol crate
//! provides all pure logic; this crate handles I/O, configuration, and
//! thread orchestration.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md)

mod acks;
mod beacon;
mod config;
mod datagram;
mod deadlines;
mod link_thread;
mod listener;
mod loopback;
mod metrics;
mod modem_adapter;
mod monitor;
mod mqtt;
mod neighbor;
mod port;
mod rose;
mod router;
mod security;
mod served;
mod session;
mod sessions;
mod subscribers;
mod switch;
mod timers;

// tonic returns Result<Response<T>, Status>, and Status is large.
// That is tonic's shape, not ours, and the code is generated, so the
// lint cannot be answered where it fires.
#[allow(clippy::result_large_err)]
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
}

/// The wall clock, in milliseconds since the epoch, as the session
/// interface reports time.
pub(crate) fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Follow every modem's receive stream: the daemon serves only while
/// all of them are up, and a modem that comes back takes the links on
/// its ports down with it, since it shares none of their state.
fn watch_modems(
    runtime: &tokio::runtime::Handle,
    modem: &modem_adapter::ModemHandle,
    specs: &[modem_adapter::ModemSpec],
    switch: &switch::Handle,
    health: tonic_health::server::HealthReporter,
) {
    let every: Vec<tokio::sync::watch::Receiver<bool>> =
        modem.connected.values().cloned().collect();
    for spec in specs {
        let Some(mut up) = modem.connected.get(&spec.name).cloned() else {
            continue;
        };
        let ports: Vec<String> = spec.ports.iter().map(|p| p.name.clone()).collect();
        let name = spec.name.clone();
        let switch = switch.clone();
        let every = every.clone();
        let mut health = health.clone();
        runtime.spawn(async move {
            let mut seen_down = false;
            loop {
                let all_up = every.iter().all(|rx| *rx.borrow());
                let status = if all_up {
                    tonic_health::ServingStatus::Serving
                } else {
                    tonic_health::ServingStatus::NotServing
                };
                health.set_service_status("", status).await;
                health
                    .set_service_status(
                        <usession::sessions_server::SessionsServer<sessions::Service> as tonic::server::NamedService>::NAME,
                        status,
                    )
                    .await;
                if up.changed().await.is_err() {
                    return;
                }
                let is_up = *up.borrow();
                if modem_adapter::came_back(&mut seen_down, is_up) {
                    switch.modem_reconnected(&name, &ports);
                }
            }
        });
    }
}

/// Join a thread that has been told to stop, and say whether it ended
/// on its own terms: a panic is logged here, once, and reported by
/// the process's exit status.
fn joined(what: &str, thread: std::thread::JoinHandle<()>) -> bool {
    match thread.join() {
        Ok(()) => true,
        Err(e) => {
            tracing::error!("{what} thread panicked: {e:?}");
            false
        }
    }
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let args = Args::parse();

    // One runtime for the process.  The modem client and the session
    // server both run on it; neither owns it.
    let runtime = tokio::runtime::Runtime::new()?;

    // Load and parse configuration.
    let config_text = std::fs::read_to_string(&args.config)?;
    let config = config::Config::parse(&config_text)?;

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

    let modem_specs = modem_adapter::specs(&config);
    let mut modem = modem_adapter::start(runtime.handle(), &modem_specs)?;

    let node_id = protocol::station::Id::from(config.node.callsign);

    // Build Mac per port.  The port owns the Mac (MAC sublayer between
    // PHY and upper layers); the switch holds a shared reference.
    let mut port_state: BTreeMap<
        String,
        (
            port::Id,
            Arc<port::Mac>,
            crossbeam_channel::Receiver<bytes::Bytes>,
        ),
    > = BTreeMap::new();
    for (name, port_cfg) in config.ports.iter() {
        let port_id = port_cfg.number;
        let (tx, rx) = crossbeam_channel::bounded(128);
        let mac = Arc::new(
            port::Mac::from_config(
                port_cfg,
                node_id,
                config.node.hamaddr,
                config.peers.clone(),
                tx,
            )
            .map_err(|e| anyhow::anyhow!("port {name}: {e}"))?,
        );
        port_state.insert(name.clone(), (port_id, mac, rx));
    }

    // Management channel for switch commands (NewLink, LinkDown).
    // Bounded to prevent unbounded memory growth under load.
    // Derive the switch's port map from port_state (single source of truth).
    const MGMT_CHANNEL_CAPACITY: usize = 1024;
    let (mgmt_tx, mgmt_rx) = crossbeam_channel::bounded(MGMT_CHANNEL_CAPACITY);
    let switch_ports: BTreeMap<port::Id, Arc<port::Mac>> = port_state
        .values()
        .map(|(id, mac, _)| (*id, Arc::clone(mac)))
        .collect();
    // NET/ROM: every link sends the router what it taps, so the tap is
    // given to the switch before any link is built.
    let (netrom_tap_tx, netrom_tap_rx) = crossbeam_channel::bounded(1024);
    let (rose_tap_tx, rose_tap_rx) = crossbeam_channel::bounded(1024);
    let switch = switch::Handle::with_max_links(
        Arc::new(switch_ports),
        node_id,
        mgmt_tx,
        config.node.max_links,
    )
    .with_taps(switch::Taps {
        netrom: config.netrom.as_ref().map(|_| netrom_tap_tx),
        rose: config.rose.as_ref().map(|_| rose_tap_tx),
    });
    let switch = switch.with_rose_neighbors(config.rose.iter().flat_map(|rose| {
        rose.routes
            .iter()
            .map(|route| protocol::netrom::routing::Via {
                id: route.neighbor,
                port: route.port,
            })
    }));
    let router = match &config.netrom {
        Some(netrom) => {
            let ports = config
                .ports
                .values()
                .map(|p| (p.number, p.netrom.clone()))
                .collect();
            Some(router::start(router::Setup {
                switch: switch.clone(),
                node: netrom.callsign.unwrap_or(node_id),
                alias: config.node.alias,
                config: netrom.clone(),
                ports,
                tap: netrom_tap_rx,
            })?)
        }
        None => None,
    };
    let rose = match &config.rose {
        Some(rose_config) => Some(rose::start(rose::Setup {
            switch: switch.clone(),
            address: rose_config.address,
            node: node_id,
            routes: rose_config.routes(),
            params: rose_config.params,
            max_calls: rose_config.max_calls,
            tap: rose_tap_rx,
        })?),
        None => None,
    };

    // Serve the session interface.  Started before the ports, so a
    // daemon that is already waiting can register its listeners before
    // the first frame arrives.
    let (health, health_service) = tonic_health::server::health_reporter();
    let sessions_at = sessions::serve(
        runtime.handle(),
        &config.sessions,
        switch.clone(),
        router.as_ref().map(|(handle, _)| handle.clone()),
        rose.as_ref().map(|(handle, _)| handle.clone()),
        health_service,
    )
    .map_err(|e| anyhow::anyhow!("cannot serve sessions on {}: {e}", config.sessions))?;
    tracing::info!("sessions is listening on {sessions_at}");
    watch_modems(runtime.handle(), &modem, &modem_specs, &switch, health);
    if let Some(mqtt) = config.mqtt.clone() {
        mqtt::start(runtime.handle(), mqtt, switch.clone(), node_id);
    }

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
        let (port_id, mac, port_rx) = port_state
            .remove(&name)
            .expect("port state missing for port");
        let switch_port = port::SwitchPort {
            switch: switch.clone(),
            port_rx,
        };
        let mut port_thread = port::Port::new(
            port_id,
            mac,
            port_config,
            port_handle,
            Arc::clone(&shutdown),
            switch_port,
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
        had_panic |= !joined("port", t);
    }
    info!("all port threads exited");

    // The router lets its circuits and neighbor links go before the
    // switch takes the links down.
    if let Some((handle, thread)) = router {
        handle.shutdown();
        had_panic |= !joined("router", thread);
    }

    // Tell the management thread to shut down, then drop our switch
    // handle so the management channel closes after all link threads exit.
    // ROSE lets its calls and neighbor links go the same way.
    if let Some((handle, thread)) = rose {
        handle.shutdown();
        had_panic |= !joined("rose", thread);
    }
    switch.shutdown();
    drop(switch);
    had_panic |= !joined("management", mgmt_thread);
    info!("management thread exited");

    // The links are down, so nothing is left blocked on one of them;
    // the runtime has only the modem client and the session server to
    // stop, and a second is more than they need.
    drop(modem);
    runtime.shutdown_timeout(std::time::Duration::from_secs(1));

    if had_panic {
        std::process::exit(1);
    }

    Ok(())
}
