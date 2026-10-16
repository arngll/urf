#![warn(
    clippy::cast_lossless,
    clippy::manual_let_else,
    clippy::map_unwrap_or,
    clippy::single_match_else,
    clippy::unused_self,
    clippy::unnecessary_wraps,
    clippy::struct_excessive_bools,
    clippy::needless_pass_by_value
)]
//! Multi-protocol packet radio node daemon.
//!
//! Connects to each modem over gRPC, spawns an OS thread per port and per
//! AX.25 link, routes frames through the switch (digipeat, links,
//! ARNGLL relay), runs the NET/ROM router with INP3 and the ROSE
//! switch over the links they own, and serves the session interface to
//! sessiond on the one runtime the process owns.  The protocol crate
//! provides all pure logic; this crate handles I/O, configuration, and
//! thread orchestration.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

mod acks;
mod beacon;
mod config;
mod datagram;
mod deadlines;
mod dupe;
mod link_thread;
mod listener;
mod loopback;
mod metrics;
mod modem_adapter;
mod monitor;
mod mqtt;
mod neighbor;
mod objects;
mod port;
mod rose;
mod router;
mod security;
mod served;
mod session;
mod sessions;
#[cfg(test)]
mod sim_tests;
mod subscribers;
mod switch;
mod sync;
mod timers;
mod v1;

pub use modem_api as modem;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::Context;
use clap::Parser;
use tracing::info;

/// Multi-protocol packet radio node.
#[derive(Parser)]
#[command(name = "packetd", about = "Multi-protocol packet radio node")]
struct Args {
    /// Path to KDL configuration file.
    config: std::path::PathBuf,
    #[arg(long, help = "Check the configuration, say what would run, and exit")]
    check: bool,
}

/// The wall clock, in milliseconds since the epoch, as the session
/// interface reports time.
pub(crate) fn now_unix_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// Follow every modem's receive stream: the daemon serves only while
/// all of them are up, and a modem that comes back takes the links on
/// its ports down with it, since it shares none of their state.
fn watch_modems(
    runtime: &tokio::runtime::Handle,
    modem: &modem_adapter::ModemHandle,
    specs: &[modem_adapter::ModemSpec],
    switch: &switch::Handle,
    health: &tonic_health::server::HealthReporter,
) {
    let every: Vec<tokio::sync::watch::Receiver<bool>> =
        modem.connected.values().cloned().collect();
    for spec in specs {
        let Some(mut up) = modem.connected.get(&*spec.name).cloned() else {
            continue;
        };
        let ports: Vec<port::Name> = spec.ports.iter().map(|p| p.name.clone()).collect();
        let name = spec.name.clone();
        let switch = switch.clone();
        let every = every.clone();
        let health = health.clone();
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
                        <packet_api::packet_server::PacketServer<sessions::Service> as tonic::server::NamedService>::NAME,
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

fn shutdown_on_signal() -> std::io::Result<Arc<AtomicBool>> {
    let shutdown = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&shutdown))?;
    signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&shutdown))?;
    Ok(shutdown)
}

fn configured(path: &std::path::Path) -> anyhow::Result<config::Config> {
    Ok(config::Config::parse(&std::fs::read_to_string(path)?)?)
}

fn meters(enabled: bool) -> anyhow::Result<Option<opentelemetry_sdk::metrics::SdkMeterProvider>> {
    enabled
        .then(|| {
            info!("OpenTelemetry metrics enabled");
            metrics::init().context("initializing OTel metrics")
        })
        .transpose()
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    // Load and parse configuration.
    let config = configured(&args.config)?;
    if args.check {
        println!("{}", config.summary().join("\n"));
        return Ok(());
    }

    // One runtime for the process.  The modem client and the session
    // server both run on it; neither owns it.
    let runtime = tokio::runtime::Runtime::new()?;
    let _telemetry = {
        let _runtime = runtime.enter();
        urf::telemetry::init("packetd", &urf::telemetry::TelemetryConfig::default())?
    };

    // Initialize OTel metrics if enabled.
    let _meter_provider = meters(config.node.telemetry)?;

    // Register signal handlers for graceful shutdown.
    let shutdown = shutdown_on_signal()?;

    let modem_specs = modem_adapter::specs(&config);
    let mut modem = modem_adapter::start(runtime.handle(), &modem_specs);
    let node_id = urf::types::station::Id::from(config.node.callsign);
    let ports = ports_of(&config, &mut modem, node_id)?;

    // Management channel for switch commands (NewLink, LinkDown).
    // Bounded to prevent unbounded memory growth under load.
    const MGMT_CHANNEL_CAPACITY: usize = 1024;
    let (mgmt_tx, mgmt_rx) = crossbeam_channel::bounded(MGMT_CHANNEL_CAPACITY);
    // NET/ROM: every link sends the router what it taps, so the tap is
    // given to the switch before any link is built.
    let (netrom_tap_tx, netrom_tap_rx) = crossbeam_channel::bounded(1024);
    let (rose_tap_tx, rose_tap_rx) = crossbeam_channel::bounded(1024);
    let (rose_users_tx, rose_users_rx) = crossbeam_channel::bounded(16);
    let switch =
        switch_over(&config, &ports, node_id, mgmt_tx, netrom_tap_tx, rose_tap_tx, rose_users_tx);
    let router = router_of(&config, &switch, node_id, netrom_tap_rx)?;
    let rose = rose_of(&config, &switch, node_id, rose_tap_rx, rose_users_rx)?;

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
    watch_modems(runtime.handle(), &modem, &modem_specs, &switch, &health);
    if let Some(mqtt) = config.mqtt.clone() {
        mqtt::start(runtime.handle(), mqtt, switch.clone(), node_id);
    }

    // Spawn the switch management thread.
    let mgmt_switch = switch.clone();
    let mgmt_thread = std::thread::Builder::new()
        .name("switch-mgmt".into())
        .spawn(move || switch::run_management(&mgmt_rx, mgmt_switch))?;
    let threads = spawn_ports(ports, &switch, &shutdown)?;
    info!("all port threads started, waiting for shutdown");

    let had_panic = wind_down(threads, router, rose, switch, mgmt_thread);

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

/// One port as configured, as the modem serves it, and as the switch
/// sees it: built once, so nothing is looked up by name again.
struct PortSetup<'a> {
    name: port::Name,
    config: &'a config::PortConfig,
    id: port::Id,
    mac: Arc<port::Mac>,
    rx: crossbeam_channel::Receiver<bytes::Bytes>,
    handle: modem_adapter::PortHandle,
}

/// Build the Mac per port the modem serves.  The port owns the Mac
/// (MAC sublayer between PHY and upper layers); the switch holds a
/// shared reference.
fn ports_of<'a>(
    config: &'a config::Config,
    modem: &mut modem_adapter::ModemHandle,
    node_id: urf::types::station::Id,
) -> anyhow::Result<Vec<PortSetup<'a>>> {
    let mut ports = Vec::new();
    for (name, handle) in modem.ports.drain() {
        let port_config = config
            .ports
            .get(&name)
            .ok_or_else(|| anyhow::anyhow!("modem port {name} is not configured"))?;
        let (tx, rx) = crossbeam_channel::bounded(128);
        let mac = port::Mac::from_config(
            port_config,
            node_id,
            config.node.hamaddr,
            config.peers.clone(),
            tx,
        )
        .map_err(|e| anyhow::anyhow!("port {name}: {e}"))?;
        ports.push(PortSetup {
            name,
            config: port_config,
            id: port_config.number,
            mac: Arc::new(mac),
            rx,
            handle,
        });
    }
    ports.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(ports)
}

/// The switch over these ports, with the taps the configured layers
/// take and the ROSE neighbors it must know.
fn switch_over(
    config: &config::Config,
    ports: &[PortSetup<'_>],
    node_id: urf::types::station::Id,
    mgmt_tx: crossbeam_channel::Sender<switch::Command>,
    netrom_tap_tx: crossbeam_channel::Sender<switch::Tapped>,
    rose_tap_tx: crossbeam_channel::Sender<switch::Tapped>,
    rose_users_tx: crossbeam_channel::Sender<switch::UserLink>,
) -> switch::Handle {
    let switch_ports: BTreeMap<port::Id, Arc<port::Mac>> =
        ports.iter().map(|p| (p.id, Arc::clone(&p.mac))).collect();
    switch::Handle::with_max_links(Arc::new(switch_ports), node_id, mgmt_tx, config.node.max_links)
        .with_taps(switch::Taps {
            netrom: config.netrom.as_ref().map(|_| netrom_tap_tx),
            rose: config.rose.as_ref().map(|_| rose_tap_tx),
        })
        .with_rose_users(config.rose.as_ref().map(|_| rose_users_tx))
        .with_rose_neighbors(config.rose.iter().flat_map(|rose| {
            rose.routes.iter().map(|route| protocol::netrom::routing::Via {
                id: route.neighbor,
                port: route.port,
            })
        }))
}

type Layer<H> = Option<(H, std::thread::JoinHandle<()>)>;

fn router_of(
    config: &config::Config,
    switch: &switch::Handle,
    node_id: urf::types::station::Id,
    tap: crossbeam_channel::Receiver<switch::Tapped>,
) -> anyhow::Result<Layer<router::Handle>> {
    let Some(netrom) = &config.netrom else {
        return Ok(None);
    };
    let ports = config.ports.values().map(|p| (p.number, p.netrom.clone())).collect();
    Ok(Some(router::start(router::Setup {
        switch: switch.clone(),
        node: netrom.callsign.unwrap_or(node_id),
        alias: config.node.alias,
        config: netrom.clone(),
        ports,
        tap,
    })?))
}

fn rose_of(
    config: &config::Config,
    switch: &switch::Handle,
    node_id: urf::types::station::Id,
    tap: crossbeam_channel::Receiver<switch::Tapped>,
    users: crossbeam_channel::Receiver<switch::UserLink>,
) -> anyhow::Result<Layer<rose::Handle>> {
    let Some(rose_config) = &config.rose else {
        return Ok(None);
    };
    Ok(Some(rose::start(rose::Setup {
        switch: switch.clone(),
        address: rose_config.address,
        node: node_id,
        routes: rose_config.routes(),
        params: rose_config.params,
        max_calls: rose_config.max_calls,
        out_of_order: rose_config.out_of_order,
        random: rose::random_byte,
        coverage: rose_config.coverage.clone(),
        user_port: rose_config.user_port,
        users,
        tap,
    })?))
}

/// A thread per port.  Each thread takes ownership of its PortHandle
/// (the crossbeam Receiver is not Clone).
fn spawn_ports(
    ports: Vec<PortSetup<'_>>,
    switch: &switch::Handle,
    shutdown: &Arc<AtomicBool>,
) -> anyhow::Result<Vec<std::thread::JoinHandle<()>>> {
    let mut threads = Vec::new();
    for PortSetup { name, config, id, mac, rx, handle } in ports {
        let switch_port = port::SwitchPort { switch: switch.clone(), port_rx: rx };
        let mut port_thread =
            port::Port::new(id, mac, config, handle, Arc::clone(shutdown), switch_port);
        let thread = std::thread::Builder::new()
            .name(format!("port-{name}"))
            .spawn(move || port_thread.run())?;
        threads.push(thread);
    }
    Ok(threads)
}

/// Wait for the port threads, then take the layers and the switch
/// down in the order their links require.  True when any thread
/// panicked.
fn wind_down(
    threads: Vec<std::thread::JoinHandle<()>>,
    router: Layer<router::Handle>,
    rose: Layer<rose::Handle>,
    switch: switch::Handle,
    mgmt_thread: std::thread::JoinHandle<()>,
) -> bool {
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
    had_panic
}
