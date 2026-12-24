// SPDX-License-Identifier: ISC

//! Design: [session-daemon](/docs/Archive/session-daemon.md)

mod forward;
mod http;
mod internet;
mod mail;
mod router;
mod services;
mod session;
#[cfg(test)]
mod sim_tests;
mod sync;
mod ttylink;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;

use stationd::handlers::Handlers;
use stationd::supervisor::{Program, Supervisor};
use urf::config::summary::summary;
use urf::config::{Command, ConfigError, Invocation};
use urf::session::Destinations;
use urf::station::lookup::Service;

const GRACE: Duration = Duration::from_secs(5);
const MONITOR: usize = 64;
const CONFERENCES: &str = "conferences.sock";

fn packetd_state(sc: &urf::config::Config) -> String {
    match &sc.tnc {
        Some(packetd) => format!("packetd at {}", packetd.address),
        None => "packetd not attached".to_owned(),
    }
}

fn check(invocation: &Invocation) -> anyhow::Result<()> {
    let config = invocation.load()?;
    packetd_sockets(&config, &Destinations::from_config(&config)?)?;
    for line in summary(&config) {
        println!("{line}");
    }
    Ok(())
}

fn programs() -> anyhow::Result<PathBuf> {
    let me = std::env::current_exe().context("cannot find stationd's own program")?;
    let directory = me.parent().context("stationd's own program is in no directory")?;
    Ok(directory.to_owned())
}

fn beside(program: &str) -> anyhow::Result<PathBuf> {
    Ok(programs()?.join(program))
}

fn supervisor(sc: &urf::config::Config) -> anyhow::Result<Supervisor> {
    let packetd = sc.tnc.as_ref().map(|tnc| (Service::Packetd, tnc.address.clone()));
    let userd =
        Program { service: Service::Userd, path: beside("userd")?, stanza: sc.userd_stanza() };
    let messagesd = Program {
        service: Service::Messagesd,
        path: beside("messagesd")?,
        stanza: sc.messagesd_stanza(),
    };
    let sockets = sc.storage.socket_dir();
    Supervisor::start(&sockets, vec![userd, messagesd], packetd, &sc.telemetry)
        .with_context(|| format!("cannot make the services' sockets in {}", sockets.display()))
}

struct PacketdSockets<'a> {
    control: &'a urf::dial::SocketPath,
    clients: &'a urf::dial::Address,
}

fn packetd_sockets<'a, T: Clone>(
    sc: &'a urf::config::Config,
    destinations: &Destinations<T>,
) -> Result<Option<PacketdSockets<'a>>, ConfigError> {
    let Some(tnc) = &sc.tnc else { return Ok(None) };
    let control = tnc.control.as_ref().ok_or_else(|| ConfigError::Missing("tnc.control".into()))?;
    if tnc.descriptors.is_none() && router::ubbnode_answers_calls(sc, destinations) {
        return Err(ConfigError::Missing("tnc.descriptors".into()));
    }
    Ok(Some(PacketdSockets { control, clients: &tnc.address }))
}

fn packetd(
    sc: &urf::config::Config,
    destinations: &Destinations<ttylink::Port>,
    monitor: &tokio::sync::broadcast::Sender<urf::wire::monitor::Event>,
) -> anyhow::Result<Option<Arc<urf::packetd::Protocol>>> {
    let Some(sockets) = packetd_sockets(sc, destinations)? else { return Ok(None) };
    let listeners = urf::packetd::Listeners::new(
        &sc.station.id,
        sc.netrom.as_ref().map(|netrom| &netrom.id),
        destinations,
    );
    let identity = urf::packetd::identity(sc, &listeners);
    let PacketdSockets { control, clients } = sockets;
    let protocol =
        urf::packetd::Protocol::bring_up(control, clients, listeners, identity, monitor.clone());
    Ok(Some(Arc::new(protocol)))
}

fn own_callsigns(
    sc: &urf::config::Config,
    destinations: &Destinations<ttylink::Port>,
) -> BTreeSet<urf::types::station::Id> {
    let mut own: BTreeSet<_> = destinations.ids().map(|(id, _)| *id).collect();
    own.insert(sc.station.id);
    own.extend(sc.node_ax25_callsign().copied());
    own.extend(sc.netrom.as_ref().map(|netrom| netrom.id));
    own
}

fn components(
    sc: &urf::config::Config,
    packetd: Option<&Arc<urf::packetd::Protocol>>,
    publisher: &chatd::hub::Publisher,
    cancel: &tokio_util::sync::CancellationToken,
) -> router::Components {
    let clock = urf::types::time::Clock::system();
    let chat = chatd::chat::Config::from_station_config(sc).map(|config| {
        chatd::chat::spawn(config, packetd, publisher.clone(), clock.clone(), cancel.child_token())
    });
    let convers = sc.services.as_ref().and_then(|s| s.convers.as_ref()).map(|config| {
        chatd::convers::spawn(
            config,
            &sc.station.id,
            packetd,
            publisher.clone(),
            clock.clone(),
            cancel.child_token(),
        )
    });
    router::Components { chat, convers }
}

fn aprs(sc: &urf::config::Config) -> Option<urf::aprs::client::Client> {
    let aprs = sc.aprs()?;
    log::info!("APRS daemon: {}", aprs.address);
    Some(urf::aprs::client::Client::connect(&aprs.address))
}

fn authentication(sc: &urf::config::Config) -> anyhow::Result<urf::auth::AuthService> {
    let identities = urf::identity::store::Handle::open(&urf::store::db_path(
        &sc.storage.sqlite_data_dir,
        "identity.db",
    )?)?;
    Ok(urf::auth::AuthService::new(
        urf::auth::Config::from(sc),
        urf::identity::Local::new(identities),
    ))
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

    let auth = authentication(sc)?;
    let stores = urf::store::open_stores(sc)?;
    let destinations = Destinations::with_ttylink(sc, |config| {
        ttylink::Port::new(config, &sc.station.id, sc.bbs_id(), urf::types::time::Clock::system())
    })?;
    let (monitor, _) = tokio::sync::broadcast::channel(MONITOR);
    let monitor_log = urf::monitor::MonitorLog::new(urf::monitor::MONITOR_LOG_CAPACITY);
    let packetd = packetd(sc, &destinations, &monitor)?;
    let cancel = tokio_util::sync::CancellationToken::new();
    let supervisor = supervisor(sc)?;
    let userd = supervisor.directory().get(Service::Userd).context("stationd runs no userd")?;
    let sessions = userd_client::sessions::Sessions::at(userd);
    let messagesd =
        supervisor.directory().get(Service::Messagesd).context("stationd runs no messagesd")?;
    let messagesd = messagesd_client::Client::at(messagesd)?;
    let station = services::Station {
        config: sc,
        packet: packetd.clone().unwrap_or_else(|| Arc::new(urf::packetd::Protocol::none())),
        stores: &stores,
        messagesd: &messagesd,
        monitor: &monitor,
    };
    let (forward, running) = services::start(&station, &cancel);
    let calls = session::call::Calls::new(packetd.clone(), own_callsigns(sc, &destinations));
    std::fs::create_dir_all(&sc.storage.data_dir)?;
    let publisher = chatd::hub::Publisher::bind(&format!(
        "ipc://{}",
        sc.storage.data_dir.join(CONFERENCES).display()
    ))?;
    let components = components(sc, packetd.as_ref(), &publisher, &cancel);
    let conferencing = session::Conferencing {
        chat: components.chat.clone(),
        convers: components.convers.as_ref().map(|convers| convers.service().clone()),
        endpoint: publisher.endpoint().to_owned(),
    };
    let mut handlers = Handlers::new(
        stationd::handlers::Station { id: my_id, config: config_path.clone() },
        supervisor.directory().clone(),
        &sc.telemetry,
        cancel.child_token(),
    );
    let manager = session::Manager::new(
        config_path,
        sessions.clone(),
        supervisor.directory().clone(),
        calls,
        conferencing,
        Some(forward.clone()),
        GRACE,
    );
    let chat = components.chat.clone();
    let router = Arc::new(router::Router::new(
        destinations.clone(),
        auth.clone(),
        stores.clone(),
        messagesd.clone(),
        manager,
        router::Settings {
            ubbnode: beside("ubbnode")?,
            transmit: sc.services.clone().unwrap_or_default(),
            max_data_wait: sc.station.max_data_wait,
        },
        components,
    ));

    urf::monitor::spawn_monitor_log(monitor_log.clone(), &monitor, cancel.child_token());
    let (offers, offered) = async_channel::bounded(internet::BACKLOG);
    tokio::spawn(router::serve_offers(router.clone(), offered));
    let certificate = internet_utils::tls::certificate(
        sc.tls.as_ref(),
        &my_id.to_string(),
        &sc.storage.socket_dir(),
    )
    .context("TLS configuration error")?;
    let tls = certificate
        .as_ref()
        .map(|files| internet_utils::tls::load_from_pem(&files.cert, &files.key))
        .transpose()
        .context("TLS configuration error")?;
    let servers = stationd::servers::Servers {
        my_id,
        auth: auth.clone(),
        stores,
        messagesd,
        sessions,
        packetd: packetd.clone().unwrap_or_else(|| Arc::new(urf::packetd::Protocol::none())),
        forward: Some(forward),
        tls,
        gateway: sc.isp.is_some(),
        cancel: cancel.clone(),
    };
    let mut listeners = urf::port_file::Listeners::default();
    let listens = internet::listens(sc, destinations.ttylink());
    internet::start(&listens, &servers, &offers, &mut listeners).await?;
    if let Some(packetd) = &packetd {
        packetd.listen(router);
    }
    let offered = sc.services.clone().unwrap_or_default();
    servers.start(&offered, &mut listeners).await?;
    let handled = stationd::handlers::listeners(sc, &programs()?, certificate.as_ref())?;
    handlers.start(handled, &mut listeners).await?;
    if let Some(cfg) = &offered.http {
        let station = http::Station {
            my_id,
            my_alias: sc.node_alias().copied(),
            config: Arc::new(sc.clone()),
            monitor_log,
            started_at: jiff::Timestamp::now(),
        };
        let aprs = aprs(sc);
        let bbs = urf::mail::BbsConfig::from_station_config(sc);
        let state = |listening| http::HttpState {
            clock: urf::types::time::Clock::system(),
            station: station.clone(),
            packetd: servers.packetd.clone(),
            sessions: servers.sessions.clone(),
            stores: servers.stores.clone(),
            messagesd: servers.messagesd.clone(),
            aprs: aprs.clone(),
            bbs: bbs.clone(),
            chat: chat.clone(),
            forward: servers.forward.clone(),
            offers: offers.clone(),
            auth: auth.clone(),
            listening,
        };
        http::start(state, &cfg.tcp, &servers, &mut listeners).await?;
    }

    listeners.publish(invocation.port_file.as_deref())?;
    log::info!("stationd daemon up: {my_id} — {}", packetd_state(sc));
    signals.received().await;
    log::info!("Shutdown signal received");
    cancel.cancel();
    for task in running {
        let _ = task.await;
    }
    handlers.stop().await;
    supervisor.stop().await;

    log::info!("Shutdown complete.");
    Ok(())
}
