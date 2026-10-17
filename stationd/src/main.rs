// SPDX-License-Identifier: ISC

//! Design: [session-daemon](/docs/stationd/design/session-daemon.md)

mod backlog;
mod bus;
mod chat;
mod convers;
mod forward;
mod http;
mod internet;
mod isp;
mod mail;
mod rhp;
mod router;
mod services;
mod session;
#[cfg(test)]
mod sim_tests;
mod sync;
mod telnet;
mod ttylink;
mod upnp;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;

use urf::config::summary::summary;
use urf::config::{Command, Invocation};

const GRACE: Duration = Duration::from_secs(5);
const BUS: backlog::Limits =
    backlog::Limits { limit: 64, cap: 1024, period: Duration::from_secs(60) };
const MONITOR: usize = 64;
const TERMINALS: usize = 4;

fn engine_state(sc: &urf::config::Config) -> String {
    match &sc.tnc {
        Some(engine) => format!("packetd at {}", engine.address),
        None => "packetd not attached".to_owned(),
    }
}

fn check(invocation: &Invocation) -> anyhow::Result<()> {
    for line in summary(&*invocation.load()?) {
        println!("{line}");
    }
    Ok(())
}

fn ubbnode() -> anyhow::Result<PathBuf> {
    let me = std::env::current_exe().context("cannot find stationd's own program")?;
    Ok(me.with_file_name("ubbnode"))
}

fn packetd(
    sc: &urf::config::Config,
    destinations: &urf::session::Destinations,
    monitor: &tokio::sync::broadcast::Sender<urf::monitor::MonitorFrame>,
) -> Option<Arc<urf::packetd::Protocol>> {
    let tnc = sc.tnc.as_ref()?;
    let listeners = urf::packetd::Listeners::new(
        &sc.station.id,
        sc.netrom.as_ref().map(|netrom| &netrom.id),
        destinations,
    );
    let identity = urf::packetd::identity(sc);
    Some(Arc::new(urf::packetd::Protocol::attach(
        &tnc.address,
        listeners,
        identity,
        monitor.clone(),
    )))
}

fn own_callsigns(
    sc: &urf::config::Config,
    destinations: &urf::session::Destinations,
) -> BTreeSet<urf::types::station::Id> {
    let mut own: BTreeSet<_> = destinations.ids().map(|(id, _)| *id).collect();
    own.insert(sc.station.id);
    own.extend(sc.node_ax25_callsign().copied());
    own.extend(sc.netrom.as_ref().map(|netrom| netrom.id));
    own
}

fn components(
    sc: &urf::config::Config,
    packetd: Option<Arc<urf::packetd::Protocol>>,
    bus: &bus::Bus,
    cancel: &tokio_util::sync::CancellationToken,
) -> router::Components {
    let clock = urf::types::time::Clock::system();
    let chat = chat::Config::from_station_config(sc).map(|config| {
        chat::spawn(config, packetd.clone(), bus, clock.clone(), cancel.child_token())
    });
    let convers = sc.services.as_ref().and_then(|s| s.convers.as_ref()).map(|config| {
        convers::spawn(config, &sc.station.id, packetd, bus, clock.clone(), cancel.child_token())
    });
    let ttylink = sc
        .ttylink
        .as_ref()
        .map(|config| ttylink::Port::new(config, &sc.station.id, sc.bbs_id(), clock));
    router::Components { chat, convers, ttylink }
}

fn aprs(sc: &urf::config::Config) -> Option<urf::aprs::client::Client> {
    let aprs = sc.aprs()?;
    match urf::aprs::client::Client::connect(&aprs.address.to_string()) {
        Ok(client) => {
            log::info!("APRS daemon: {}", aprs.address);
            Some(client)
        }
        Err(e) => {
            log::error!("APRS daemon at {} is unreachable: {e}", aprs.address);
            None
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let invocation = Invocation::parse(std::env::args().skip(1), "station.kdl")?;

    let signals = match invocation.command {
        Command::Run => {
            urf::shutdown::Signals::register().context("Failed to install signal handlers")?
        }
        Command::Check => return check(&invocation),
        Command::AddSysop(_) => anyhow::bail!("--add-sysop is ubbnode's: ubbnode --add-sysop CALL"),
    };
    let sc = invocation.load()?;
    let sc: &urf::config::Config = &sc;
    let config_path = std::path::absolute(&invocation.config_path)?;

    let _telemetry = urf::telemetry::init("stationd", &sc.telemetry)?;

    let my_id = sc.station.id;
    log::info!("stationd daemon starting");
    log::info!("Station: {my_id}");

    let identities = urf::identity::store::Handle::open(&urf::store::db_path(sc, "identity.db")?)?;
    let auth = urf::auth::AuthService::new(
        urf::auth::Config::from(sc),
        urf::identity::Local::new(identities),
    );
    let stores = urf::store::open_stores(sc)?;
    let table = stationd::table::Table::spawn();
    let destinations = urf::session::Destinations::from_config(sc)?;
    let (monitor, _) = tokio::sync::broadcast::channel(MONITOR);
    let monitor_log = urf::monitor::MonitorLog::new(urf::monitor::MONITOR_LOG_CAPACITY);
    let packetd = packetd(sc, &destinations, &monitor);
    let cancel = tokio_util::sync::CancellationToken::new();
    let station = services::Station {
        config: sc,
        packet: packetd.clone().unwrap_or_else(|| Arc::new(urf::packetd::Protocol::none())),
        stores: &stores,
        monitor: &monitor,
    };
    let (forward, running) = services::start(&station, &cancel);
    let calls = session::call::Calls::new(packetd.clone(), own_callsigns(sc, &destinations));
    let bus = bus::Bus::spawn(urf::types::time::Clock::system(), BUS);
    let manager = session::Manager::new(
        config_path,
        table.clone(),
        calls,
        bus.clone(),
        Some(forward.clone()),
        GRACE,
    );
    let components = components(sc, packetd.clone(), &bus, &cancel);
    let chat = components.chat.clone();
    let router = Arc::new(router::Router::new(
        destinations.clone(),
        auth.clone(),
        stores.clone(),
        manager,
        ubbnode()?,
        sc.services.clone().unwrap_or_default(),
        components,
    ));

    urf::monitor::spawn_monitor_log(monitor_log.clone(), &monitor, cancel.child_token());
    let (terminals, arrivals) = async_channel::bounded(TERMINALS);
    tokio::spawn(router::serve_web(router.clone(), arrivals));
    let servers = stationd::servers::Servers {
        my_id,
        auth: auth.clone(),
        stores,
        table,
        packetd: packetd.clone().unwrap_or_else(|| Arc::new(urf::packetd::Protocol::none())),
        forward: Some(forward),
        tls: urf::tls::resolve(sc.tls.as_ref(), &my_id.to_string())
            .map_err(|e| anyhow::anyhow!("TLS configuration error: {e}"))?,
        gateway: sc.isp.is_some(),
        cancel: cancel.clone(),
    };
    let offers = internet::start(&internet::listens(sc), &servers).await?;
    tokio::spawn(router::serve_offers(router.clone(), offers));
    if let Some(packetd) = &packetd {
        packetd.listen(router);
    }
    let offered = sc.services.clone().unwrap_or_default();
    let mut served = servers.start(&offered).await?;
    if let Some(cfg) = &offered.http {
        let state = http::HttpState {
            clock: urf::types::time::Clock::system(),
            station: http::Station {
                my_id,
                my_alias: sc.node_alias().copied(),
                config: Arc::new(sc.clone()),
                monitor_log,
                started_at: jiff::Timestamp::now(),
            },
            packetd: servers.packetd.clone(),
            table: servers.table.clone(),
            stores: servers.stores.clone(),
            aprs: aprs(sc),
            bbs: urf::mail::BbsConfig::from_station_config(sc),
            chat,
            bus: Some(bus.clone()),
            forward: servers.forward.clone(),
            terminals,
            auth: auth.clone(),
            secure: false,
        };
        served.extend(http::start(state, &cfg.tcp, &servers).await?);
    }

    drop(served);
    log::info!("stationd daemon up: {my_id} — {}", engine_state(sc));
    signals.received().await;
    log::info!("Shutdown signal received");
    cancel.cancel();
    for task in running {
        let _ = task.await;
    }

    log::info!("Shutdown complete.");
    Ok(())
}
