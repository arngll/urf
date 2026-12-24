// SPDX-License-Identifier: ISC

//! Design: [session-daemon](/docs/Archive/session-daemon.md)

mod forward;
mod http;
mod internet;
mod mail;
mod router;
mod services;
#[cfg(test)]
mod sim_tests;
mod sync;
mod ttylink;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;

use chatd_client::conference::Conferences;
use stationd::handlers::Handlers;
use stationd::station_socket::Station;
use stationd::supervisor::{Program, ServiceProgram, Services, Supervisor};
use urf::config::programs::CommandLine;
use urf::config::summary::summary;
use urf::config::{Command, ConfigError, Invocation};
use urf::session::Destinations;
use urf::station::lookup::Service;

const GRACE: Duration = Duration::from_secs(5);
const PACKETD_ANSWERS: Duration = Duration::from_secs(5);
const MONITOR: usize = 64;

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

fn beside(program: impl AsRef<Path>) -> anyhow::Result<PathBuf> {
    Ok(programs()?.join(program))
}

fn services(sc: &urf::config::Config, station: Station) -> anyhow::Result<Services> {
    let packetd = sc.tnc.as_ref().map(|tnc| (Service::Packetd, tnc.address.clone()));
    let userd = ServiceProgram {
        service: Service::Userd,
        path: beside("userd")?,
        stanza: sc.userd_stanza(),
        config: None,
        takes_descriptors: false,
    };
    let messagesd = ServiceProgram {
        service: Service::Messagesd,
        path: beside("messagesd")?,
        stanza: sc.messagesd_stanza(),
        config: None,
        takes_descriptors: false,
    };
    let sockets = sc.storage.socket_dir();
    let chatd = sc
        .chatd_stanza()
        .map(|stanza| {
            let (service, path) = (Service::Chatd, beside("chatd")?);
            anyhow::Ok(ServiceProgram {
                service,
                path,
                stanza,
                config: None,
                takes_descriptors: true,
            })
        })
        .transpose()?;
    let programs = [userd, messagesd].into_iter().chain(chatd).collect();
    Services::bind(&sockets, programs, packetd, &sc.telemetry, station)
        .with_context(|| format!("cannot make the services' sockets in {}", sockets.display()))
}

fn named(programs: Vec<(&'static str, &CommandLine)>) -> anyhow::Result<Vec<Program>> {
    programs
        .into_iter()
        .map(|(name, CommandLine { program, args })| {
            let path = beside(program.as_path())?;
            Ok(Program::with_arguments(name, path, args.clone()))
        })
        .collect()
}

fn chatd(services: &Services) -> Option<router::Chatd> {
    let conferences = Conferences::at(services.directory.get(Service::Chatd)?);
    Some(router::Chatd { conferences, passer: services.passer(Service::Chatd)? })
}

fn packetd_sockets<T: Clone>(
    sc: &urf::config::Config,
    destinations: &Destinations<T>,
) -> Result<Option<urf::packetd::Sockets>, ConfigError> {
    let Some(tnc) = &sc.tnc else { return Ok(None) };
    let control = tnc.control.clone().ok_or_else(|| ConfigError::Missing("tnc.control".into()))?;
    let descriptors = tnc.descriptors.clone();
    if descriptors.is_none() && router::hands_calls_over(sc, destinations) {
        return Err(ConfigError::Missing("tnc.descriptors".into()));
    }
    Ok(Some(urf::packetd::Sockets { control, clients: tnc.address.clone(), descriptors }))
}

fn packetd(
    sc: &urf::config::Config,
    sockets: urf::packetd::Sockets,
    destinations: &Destinations<ttylink::Port>,
    monitor: &tokio::sync::broadcast::Sender<urf::wire::monitor::Event>,
) -> urf::packetd::Protocol {
    let listeners = urf::packetd::Listeners::new(
        &sc.station.id,
        sc.netrom.as_ref().map(|netrom| &netrom.id),
        destinations,
    );
    let identity = urf::packetd::identity(sc, &listeners);
    urf::packetd::Protocol::bring_up(sockets, listeners, identity, monitor.clone())
}

async fn until_packetd_answers(packetd: &urf::packetd::Protocol) {
    if tokio::time::timeout(PACKETD_ANSWERS, packetd.serving_clients()).await.is_err() {
        log::warn!(
            "packetd has not answered in {} s; the station starts without packet radio \
             and keeps trying",
            PACKETD_ANSWERS.as_secs()
        );
    }
}

fn aprs(sc: &urf::config::Config) -> Option<urf::aprs::client::Client> {
    let aprs = sc.aprs()?;
    log::info!("APRS daemon: {}", aprs.address);
    Some(urf::aprs::client::Client::connect(&aprs.address))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let invocation = Invocation::parse(std::env::args().skip(1), "station.kdl")?;

    let signals = match invocation.command {
        Command::Run => {
            urf::shutdown::Signals::register().context("Failed to install signal handlers")?
        }
        Command::Check => return check(&invocation),
    };
    let sc = invocation.load()?;
    let sc: &urf::config::Config = &sc;
    let config_path = std::path::absolute(&invocation.config_path)?;

    let _telemetry = urf::telemetry::init("stationd", &sc.telemetry)?;

    let my_id = sc.station.id;
    log::info!("stationd daemon starting");
    log::info!("Station: {my_id}");

    let mheard = urf::store::mheard::Handle::open_for(sc)?;
    let destinations = Destinations::with_ttylink(sc, |config| {
        ttylink::Port::new(config, &sc.station.id, sc.bbs_id(), urf::types::time::Clock::system())
    })?;
    let (monitor, _) = tokio::sync::broadcast::channel(MONITOR);
    let monitor_log = urf::monitor::MonitorLog::new(urf::monitor::MONITOR_LOG_CAPACITY);
    let sockets = packetd_sockets(sc, &destinations)?;
    let packetd_and_its_modems = named(sc.programs.packetd_and_its_modems())?;
    let clients_of_packetd = named(sc.programs.clients_of_packetd())?;
    let started = jiff::Timestamp::now();
    let services = services(sc, Station { started })?;
    let chatd = chatd(&services);
    let Services { directory, programs: services, .. } = services;
    let cancel = tokio_util::sync::CancellationToken::new();
    let mut supervisor = Supervisor::default();
    supervisor.start(packetd_and_its_modems);
    let packetd = sockets.map(|sockets| Arc::new(packetd(sc, sockets, &destinations, &monitor)));
    if let Some(packetd) = packetd.as_ref().filter(|_| sc.programs.packetd.is_some()) {
        until_packetd_answers(packetd).await;
    }
    supervisor.start(services);
    if let Some(packetd) = &packetd {
        supervisor.start_when(packetd.serving_clients(), clients_of_packetd);
    }
    let userd = directory.get(Service::Userd).context("stationd runs no userd")?;
    let sessions = userd_client::sessions::Sessions::at(userd);
    let users = userd_client::Client::at(userd)?;
    let messagesd = directory.get(Service::Messagesd).context("stationd runs no messagesd")?;
    let messagesd = messagesd_client::Client::at(messagesd)?;
    let station = services::Station {
        config: sc,
        packet: packetd.clone().unwrap_or_else(|| Arc::new(urf::packetd::Protocol::none())),
        users: &users,
        mheard: &mheard,
        messagesd: &messagesd,
        monitor: &monitor,
    };
    let (forward, running) = services::start(&station, &cancel);
    let mut handlers = Handlers::new(
        stationd::handlers::Station { id: my_id, config: config_path.clone() },
        directory.clone(),
        &sc.telemetry,
        cancel.child_token(),
    );
    let manager = internet_utils::session::Manager::new(
        config_path,
        sessions.clone(),
        directory.clone(),
        GRACE,
    );
    let chat = chatd
        .as_ref()
        .filter(|_| sc.services.as_ref().is_some_and(|services| services.chat.is_some()))
        .map(|chatd| chatd.conferences.clone());
    let router = Arc::new(router::Router::new(
        destinations.clone(),
        users.auth.clone(),
        mheard.clone(),
        messagesd.clone(),
        manager,
        router::Settings {
            ubbnode: beside("ubbnode")?,
            term: beside("term")?,
            services: sc.services.clone().unwrap_or_default(),
            max_data_wait: sc.station.max_data_wait,
            my_id,
        },
        chatd,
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
        users,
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
            started_at: started,
        };
        let aprs = aprs(sc);
        let bbs = urf::mail::BbsConfig::from_station_config(sc);
        let state = |listening| http::HttpState {
            clock: urf::types::time::Clock::system(),
            station: station.clone(),
            packetd: servers.packetd.clone(),
            sessions: servers.sessions.clone(),
            users: servers.users.clone(),
            mheard: mheard.clone(),
            messagesd: servers.messagesd.clone(),
            aprs: aprs.clone(),
            bbs: bbs.clone(),
            chat: chat.clone(),
            forward: servers.forward.clone(),
            offers: offers.clone(),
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
