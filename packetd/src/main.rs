// SPDX-License-Identifier: ISC

//! Multi-protocol packet radio node daemon.
//!
//! Connects to each modem over gRPC, spawns an OS thread per port and per
//! AX.25 link, routes frames through the switch (digipeat, links,
//! ARNGLL relay), runs the NET/ROM router with INP3 and the ROSE
//! switch over the links they own, and serves the session interface to
//! stationd on the one runtime the process owns.  The protocol crate
//! provides all pure logic; this crate handles I/O, configuration, and
//! thread orchestration.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

mod acks;
mod advertised;
mod announced;
mod api;
mod arngll;
mod beacon;
mod busy;
mod config;
mod dama;
mod deadlines;
mod dupe;
mod flexnet;
mod heard;
mod identity;
mod link_mode;
mod link_thread;
mod listener;
mod loopback;
mod metrics;
mod modem_adapter;
mod monitor;
mod mqtt;
mod neighbor;
mod pids;
mod port;
mod port_thread;
mod rose;
mod router;
mod security;
mod served;
mod session;
#[cfg(test)]
mod sim_tests;
mod splice;
mod stack;
#[cfg(test)]
mod startup_tests;
mod subscribers;
mod switch;
mod sync;
mod timers;

pub use modem_api as modem;

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Context;
use clap::Parser;
use tracing::{info, warn};

use crate::switch::Owner;

/// Multi-protocol packet radio node.
#[derive(Parser)]
#[command(name = "packetd", about = "Multi-protocol packet radio node")]
struct Args {
    /// Path to KDL configuration file.
    config: std::path::PathBuf,
    #[arg(long, help = "Check the configuration, say what would run, and exit")]
    check: bool,
    #[arg(long, help = "Write the address sessions are served at to this file, as JSON")]
    port_file: Option<camino::Utf8PathBuf>,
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
                report(&health, all_up).await;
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

async fn report(health: &tonic_health::server::HealthReporter, all_up: bool) {
    let status = if all_up {
        tonic_health::ServingStatus::Serving
    } else {
        tonic_health::ServingStatus::NotServing
    };
    health.set_service_status("", status).await;
    health.set_service_status(packet_api::v1::packet_server::SERVICE_NAME, status).await;
}

fn shutdown_signals() -> std::io::Result<crossbeam_channel::Receiver<i32>> {
    let mut signals = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
    ])?;
    let (caught, heard) = crossbeam_channel::unbounded();
    std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || signals.forever().try_for_each(|signal| caught.send(signal)))?;
    Ok(heard)
}

fn quiesce_when_signaled(
    signals: &crossbeam_channel::Receiver<i32>,
    ports: &crossbeam_channel::Receiver<Infallible>,
    stack: &Arc<stack::Stack>,
) -> std::io::Result<()> {
    crossbeam_channel::select! {
        recv(ports) -> _ => {
            info!("every port has ended");
            return Ok(());
        }
        recv(signals) -> _ => info!("signaled; disconnecting every circuit and link"),
    }
    let (quiesced, links_left) = crossbeam_channel::bounded(1);
    let stack = Arc::clone(stack);
    std::thread::Builder::new()
        .name("quiesce".into())
        .spawn(move || quiesced.send(stack.quiesce()))?;
    crossbeam_channel::select! {
        recv(links_left) -> left => match left {
            Ok(0) => info!("every circuit and link is down"),
            Ok(left) => warn!(left, "the time to disconnect is up with links still up"),
            Err(_) => warn!("the links were not disconnected"),
        },
        recv(signals) -> _ => warn!("signaled again; not waiting for the links to disconnect"),
        recv(ports) -> _ => warn!("every port ended before the links were disconnected"),
    }
    Ok(())
}

fn configured(path: &std::path::Path) -> anyhow::Result<config::Config> {
    Ok(config::Config::parse(&std::fs::read_to_string(path)?)?)
}

fn counters_kept(config: &config::Config) -> anyhow::Result<()> {
    for (name, port) in &config.ports {
        if let Some(security) = &port.arngll.security {
            security::stored_counter(&security.counter_file)
                .map_err(|e| anyhow::anyhow!("port {name}: {e}"))?;
        }
    }
    Ok(())
}

fn meters(enabled: bool) -> anyhow::Result<Option<opentelemetry_sdk::metrics::SdkMeterProvider>> {
    enabled
        .then(|| {
            info!("OpenTelemetry metrics enabled");
            metrics::init().context("initializing OTel metrics")
        })
        .transpose()
}

async fn serve_control(
    config: &config::Config,
    switch: switch::Handle,
    stack: Arc<stack::Stack>,
    port_file: Option<camino::Utf8PathBuf>,
) -> anyhow::Result<tonic_health::server::HealthReporter> {
    let health = tonic_health::server::HealthReporter::new();
    report(&health, false).await;
    let clients =
        api::ClientSocket::at(config.sessions.clone(), health.clone()).with_port_file(port_file);
    let service = api::Service::start(switch, stack, api::Timers::elapsing(), clients)
        .context("no random numbers for descriptors")?;
    api::serve_control(&service, &config.control)
        .await
        .with_context(|| format!("cannot serve the control interface at {}", config.control))?;
    Ok(health)
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    // Load and parse configuration.
    let config = configured(&args.config)?;
    if args.check {
        counters_kept(&config)?;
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
    let signals = shutdown_signals()?;

    let modem_specs = modem_adapter::specs(&config);
    let mut modem = modem_adapter::start(runtime.handle(), &modem_specs);
    let ports = ports_of(&config, &mut modem)?;

    // NET/ROM: every link sends the router what it taps, so the tap is
    // given to the switch before any link is built.
    let (netrom_tap_tx, netrom_tap_rx) = crossbeam_channel::bounded(1024);
    let (rose_tap_tx, rose_tap_rx) = crossbeam_channel::bounded(1024);
    let (flexnet_tap_tx, flexnet_tap_rx) = crossbeam_channel::bounded(1024);
    let (rose_users_tx, rose_users_rx) = crossbeam_channel::bounded(16);
    let (relaying_tx, relaying_rx) = tokio::sync::mpsc::channel(64);
    let taps = [
        config.netrom.as_ref().map(|_| (Owner::Netrom, netrom_tap_tx)),
        config.rose.as_ref().map(|_| (Owner::Rose, rose_tap_tx)),
        config.flexnet.then_some((Owner::Flexnet, flexnet_tap_tx)),
    ];
    let taps = switch::Taps(taps.into_iter().flatten().collect());
    let (switch, mgmt_rx) = switch_over(&config, &ports, taps, rose_users_tx);
    let switch = switch.with_relaying(relaying_tx);
    runtime.spawn(arngll::relay(switch.clone(), Arc::new(acks::Tokio), relaying_rx));
    let stack = Arc::new(stack_of(
        &config,
        &switch,
        netrom_tap_rx,
        rose_tap_rx,
        rose_users_rx,
        flexnet_tap_rx,
    ));

    let health = runtime.block_on(serve_control(
        &config,
        switch.clone(),
        Arc::clone(&stack),
        args.port_file,
    ))?;
    watch_modems(runtime.handle(), &modem, &modem_specs, &switch, &health);
    if let Some(mqtt) = config.mqtt.clone() {
        mqtt::start(runtime.handle(), mqtt, switch.clone(), Arc::clone(&stack));
    }

    // Spawn the switch management thread.
    let mgmt_switch = switch.clone();
    let mgmt_thread = std::thread::Builder::new()
        .name("switch-mgmt".into())
        .spawn(move || switch::run_management(&mgmt_rx, mgmt_switch))?;
    let shutdown = Arc::new(AtomicBool::new(false));
    let (running, ports_running) = crossbeam_channel::bounded(0);
    let threads = spawn_ports(ports, &switch, &shutdown, running)?;
    info!("all port threads started, waiting for shutdown");

    quiesce_when_signaled(&signals, &ports_running, &stack)?;
    let had_panic = wind_down(threads, &shutdown, &stack, switch, mgmt_thread);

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
struct PortSetup {
    name: port::Name,
    id: port::Num,
    mac: Arc<port::Mac>,
    rx: crossbeam_channel::Receiver<port::Leaving>,
    handle: modem_adapter::PortHandle,
}

/// Build the Mac per port the modem serves.  The port owns the Mac
/// (MAC sublayer between PHY and upper layers); the switch holds a
/// shared reference.
fn ports_of(
    config: &config::Config,
    modem: &mut modem_adapter::ModemHandle,
) -> anyhow::Result<Vec<PortSetup>> {
    let mut ports = Vec::new();
    for (name, handle) in modem.ports.drain() {
        let port_config = config
            .ports
            .get(&name)
            .ok_or_else(|| anyhow::anyhow!("modem port {name} is not configured"))?;
        let (tx, rx) = crossbeam_channel::bounded(128);
        let mac =
            port::Mac::from_config(port_config, config.peers.clone(), handle.modem_up.clone(), tx)
                .map_err(|e| anyhow::anyhow!("port {name}: {e}"))?;
        ports.push(PortSetup { name, id: port_config.number, mac: Arc::new(mac), rx, handle });
    }
    ports.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(ports)
}

/// The switch over these ports, with the taps the configured layers
/// take and the ROSE neighbors it must know.
fn switch_over(
    config: &config::Config,
    ports: &[PortSetup],
    taps: switch::Taps,
    rose_users_tx: crossbeam_channel::Sender<switch::UserLink>,
) -> (switch::Handle, crossbeam_channel::Receiver<switch::Command>) {
    let switch_ports: BTreeMap<port::Num, Arc<port::Mac>> =
        ports.iter().map(|p| (p.id, Arc::clone(&p.mac))).collect();
    let (switch, mgmt_rx) =
        switch::Handle::with_max_links(Arc::new(switch_ports), config.node.max_links);
    let user_access = config.rose.as_ref().and_then(|rose| rose.user_access);
    let switch =
        switch.with_taps(taps).with_rose_users(user_access.map(|access| switch::RoseUsers {
            links: rose_users_tx,
            link_resets: access.link_resets,
        }));
    (switch, mgmt_rx)
}

fn stack_of(
    config: &config::Config,
    switch: &switch::Handle,
    netrom_tap: crossbeam_channel::Receiver<switch::FromLink>,
    rose_tap: crossbeam_channel::Receiver<switch::FromLink>,
    rose_users: crossbeam_channel::Receiver<switch::UserLink>,
    flexnet_tap: crossbeam_channel::Receiver<switch::FromLink>,
) -> stack::Stack {
    let netrom = config.netrom.clone().map(|netrom| stack::Netrom {
        config: netrom,
        ports: config.ports.values().filter_map(|p| Some((p.number, p.netrom.clone()?))).collect(),
        tap: netrom_tap,
    });
    let rose = config.rose.clone().map(|rose| stack::Rose {
        config: rose,
        tap: rose_tap,
        users: rose_users,
        random: rose::random_byte,
    });
    let flexnet = config.flexnet.then_some(flexnet_tap);
    stack::Stack::new(switch.clone(), netrom, rose, flexnet)
        .disconnecting_within(config.node.disconnect_within)
}

/// A thread per port.  Each thread takes ownership of its PortHandle
/// (the crossbeam Receiver is not Clone).
fn spawn_ports(
    ports: Vec<PortSetup>,
    switch: &switch::Handle,
    shutdown: &Arc<AtomicBool>,
    running: crossbeam_channel::Sender<Infallible>,
) -> anyhow::Result<Vec<std::thread::JoinHandle<()>>> {
    let mut threads = Vec::new();
    for PortSetup { name, id, mac, rx, handle } in ports {
        let switch_port = port_thread::SwitchPort { switch: switch.clone(), port_rx: rx };
        let mut port_thread =
            port_thread::Port::new(id, mac, handle, Arc::clone(shutdown), switch_port);
        let running = running.clone();
        let thread = std::thread::Builder::new().name(format!("port-{name}")).spawn(move || {
            port_thread.run();
            drop(running);
        })?;
        threads.push(thread);
    }
    drop(running);
    Ok(threads)
}

/// Take the layers and the switch down in the order their links
/// require, then wait for the port threads.  True when any thread
/// panicked.
fn wind_down(
    threads: Vec<std::thread::JoinHandle<()>>,
    shutdown: &AtomicBool,
    stack: &stack::Stack,
    switch: switch::Handle,
    mgmt_thread: std::thread::JoinHandle<()>,
) -> bool {
    // The router lets its circuits and neighbor links go before the
    // switch takes the links down.
    // ROSE lets its calls and neighbor links go the same way.
    let mut had_panic = stack.shutdown();

    // Tell the management thread to shut down, then drop our switch
    // handle so the management channel closes after all link threads exit.
    switch.shutdown();
    drop(switch);
    had_panic |= !served::joined("management", mgmt_thread);
    info!("management thread exited");

    // Port threads exit when modem channels disconnect or the shutdown flag is set.
    shutdown.store(true, Ordering::Relaxed);
    for t in threads {
        had_panic |= !served::joined("port", t);
    }
    info!("all port threads exited");
    had_panic
}
