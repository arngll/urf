// SPDX-License-Identifier: ISC

//! Design: [session-daemon](/docs/Archive/session-daemon.md)

mod forward;
mod mheard;
mod programs;
mod router;
mod services;
#[cfg(test)]
mod sim_tests;
mod summary;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use tokio_util::sync::CancellationToken;

use chatd_client::conference::Conferences;
use stationd::handlers::Handlers;
use stationd::listening::Listening;
use stationd::shutdown::{self, Shutdown};
use stationd::sockets::Locked;
use stationd::station_socket::Station;
use stationd::supervisor::{Passer, Program, ServiceProgram, Services, Supervisor};
use stationd::ttylink;
use stationd_session::session::Server;
use stationd_session::station_socket::Directory;
use urf::dial::Address;
use urf::port_file::Listeners;
use urf::stationd::lookup::Service;
use urf_config::destinations::Destinations;
use urf_config::programs::{CommandLine, Daemons, Helpers};
use urf_config::services::{Bindings, TlsConfig};
use urf_config::{Command, ConfigError, Invocation};

const GRACE: Duration = Duration::from_secs(5);
const PACKETD_ANSWERS: Duration = Duration::from_secs(5);
const MONITOR: usize = 64;

fn packetd_state(sc: &urf_config::Config) -> String {
    match &sc.tnc {
        Some(packetd) => format!("packetd at {}", packetd.address),
        None => "packetd not attached".to_owned(),
    }
}

fn daemons() -> anyhow::Result<Daemons> {
    stationd_session::programs::directory().context("cannot find stationd's own program")
}

fn check(invocation: &Invocation) -> anyhow::Result<()> {
    let config = invocation.load()?;
    let destinations = Destinations::from_config(&config)?;
    packetd_sockets(&config, &destinations)?;
    let daemons = daemons()?;
    let helpers = config.helpers(&daemons);
    let config_path = std::path::absolute(&invocation.config_path)?;
    let programs = programs::listed(&config, &destinations, &daemons, &helpers, &config_path)?;
    for line in summary::summary(&config, &destinations) {
        println!("{line}");
    }
    for program in &programs {
        println!("program {program}");
    }
    let path = programs::path();
    if let Some(line) = programs::path_searched(&programs, &path) {
        println!("{line}");
    }
    Ok(programs::runnable(&programs, |program| programs::executable(program, &path))?)
}

fn services(
    sc: &urf_config::Config,
    socket_dir: &Locked,
    programs: Vec<ServiceProgram>,
    heard: Address,
    ttylink: Option<Address>,
    station: Station,
) -> anyhow::Result<Services> {
    let ttylink = ttylink.map(|address| (Service::TtyLink, address));
    let packetd = sc.tnc.as_ref().map(|tnc| (Service::Packetd, tnc.address.clone()));
    let elsewhere = packetd.into_iter().chain(ttylink).chain([(Service::Heard, heard)]);
    Services::bind(socket_dir, programs, elsewhere, &sc.telemetry, station).with_context(|| {
        format!("cannot make the services' sockets in {}", socket_dir.path().display())
    })
}

fn lsockemud(
    sc: &urf_config::Config,
    packetd: Option<&urf::packetd::Sockets>,
    services: &Services,
    daemons: &Daemons,
) -> Option<Program> {
    let (lsockemud, packetd) = sc.lsockemud.as_ref().zip(packetd)?;
    let stanza = lsockemud.stanza(&packetd.control);
    Some(services.client("lsockemud", daemons.path("lsockemud"), stanza))
}

fn named(programs: Vec<(&'static str, &CommandLine)>, daemons: &Daemons) -> Vec<Program> {
    programs
        .into_iter()
        .map(|(name, CommandLine { program, args })| {
            Program::with_arguments(name, daemons.path(program.as_path()), args.clone())
        })
        .collect()
}

fn chatd(services: &Services) -> Option<router::Chatd> {
    let conferences = Conferences::at(services.directory.get(Service::Chatd)?);
    Some(router::Chatd { conferences, passer: services.passer(Service::Chatd)? })
}

fn packetd_sockets<T: Clone>(
    sc: &urf_config::Config,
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
    sc: &urf_config::Config,
    sockets: urf::packetd::Sockets,
    destinations: &Destinations<ttylink::Port>,
    monitor: &tokio::sync::broadcast::Sender<urf::monitor::wire::Event>,
) -> urf::packetd::Protocol {
    let listeners = urf_config::packetd::listeners(sc, destinations);
    let identity = urf_config::packetd::identity(sc, &listeners);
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

async fn serve_http(
    listening: &Listening,
    bindings: &Bindings,
    webd: &Passer,
    listeners: &mut Listeners,
) -> Result<(), stationd::listening::Error> {
    for binding in bindings.iter() {
        match stationd::web::serve(listening.binding(binding)?, webd.clone()).await {
            Ok(serving) => listeners.add("http", serving.local),
            Err(e) => log::error!("http server on {} failed to start: {e}", binding.addr),
        }
    }
    Ok(())
}

fn stops(
    sc: &urf_config::Config,
    packetd: Option<&Arc<urf::packetd::Protocol>>,
) -> Option<shutdown::Packetd> {
    let started_here = sc.programs.packetd.is_some();
    packetd.map(|protocol| shutdown::Packetd { protocol: protocol.clone(), started_here })
}

#[derive(Clone, Default)]
struct Until {
    arriving: CancellationToken,
    cancel: CancellationToken,
}

struct Callers {
    server: Server,
    handlers: Handlers,
    gateway: Option<tokio::task::JoinHandle<()>>,
    until: Until,
}

impl Callers {
    async fn end(self) {
        self.until.cancel.cancel();
        let gateway = futures_util::future::OptionFuture::from(self.gateway);
        tokio::join!(self.server.end_callers(), gateway, self.handlers.stop());
    }
}

struct Up {
    shutdown: Shutdown,
    callers: Callers,
}

struct Starting<'a> {
    invocation: &'a Invocation,
    sc: &'a urf_config::Config,
    config_path: PathBuf,
    mheard: mheard::Handle,
    destinations: Destinations<ttylink::Port>,
    monitor: &'a tokio::sync::broadcast::Sender<urf::monitor::wire::Event>,
    packetd: Option<Arc<urf::packetd::Protocol>>,
    clients_of_packetd: Vec<Program>,
    certificate: Option<TlsConfig>,
    chatd: Option<router::Chatd>,
    webd: Option<Passer>,
    directory: Directory,
    services: Vec<Program>,
    helpers: Helpers,
    until: Until,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let invocation = Invocation::parse(std::env::args().skip(1), "station.kdl")?;

    let mut signals = match invocation.command {
        Command::Run => {
            urf::shutdown::Signals::register().context("Failed to install signal handlers")?
        }
        Command::Check => return check(&invocation),
    };
    let sc = invocation.load()?;
    let sc: &urf_config::Config = &sc;
    let config_path = std::path::absolute(&invocation.config_path)?;

    let _telemetry = urf::telemetry::init("stationd", &sc.telemetry)?;

    let my_id = sc.station.id;
    log::info!("stationd daemon starting");
    log::info!("Station: {my_id}");

    let destinations = Destinations::with_ttylink(sc, |config| {
        ttylink::Port::new(config, &sc.station.id, sc.bbs_id(), urf::time::Clock::system())
    })?;
    let (monitor, _) = tokio::sync::broadcast::channel(MONITOR);
    let sockets = packetd_sockets(sc, &destinations)?;
    let socket_dir = Locked::open(&sc.storage.sockets)?;
    let mheard = mheard::Handle::open_in(&sc.storage.dir, sc.heard().map(|heard| heard.keep))?;
    let daemons = daemons()?;
    let helpers = sc.helpers(&daemons);
    let packetd_and_its_modems = named(sc.programs.packetd_and_its_modems(), &daemons);
    let mut clients_of_packetd = named(sc.programs.clients_of_packetd(), &daemons);
    let heard = socket_dir.path().join("heard.sock");
    mheard::socket::serve(&heard, mheard.clone())
        .with_context(|| format!("cannot serve the heard list on {}", heard.display()))?;
    let ttylink = destinations.ttylink().map(|port| (port, socket_dir.path().join("ttylink.sock")));
    let station = Station::started_at(jiff::Timestamp::now());
    let ttylink_at = ttylink.as_ref().map(|(_, path)| Address::Unix(path.clone()));
    let programs = programs::services(sc, &daemons, &helpers, &config_path);
    let services = services(sc, &socket_dir, programs, Address::Unix(heard), ttylink_at, station)?;
    clients_of_packetd.extend(lsockemud(sc, sockets.as_ref(), &services, &daemons));
    if let Some((port, path)) = &ttylink {
        ttylink::socket::serve(path, (*port).clone())
            .with_context(|| format!("cannot serve TTY-Link on {}", path.display()))?;
    }
    let certificate =
        internet_utils::tls::certificate(sc.tls.as_ref(), &my_id.to_string(), socket_dir.path())
            .context("TLS configuration error")?;
    stationd::host_key::prepare(sc)?;
    let chatd = chatd(&services);
    let webd = services.passer(Service::Webd);
    let Services { directory, programs: services, .. } = services;
    let mut supervisor = Supervisor::default();
    supervisor.start(packetd_and_its_modems);
    let packetd = sockets.map(|sockets| Arc::new(packetd(sc, sockets, &destinations, &monitor)));
    let refused = packetd
        .as_ref()
        .map_or_else(|| urf::packetd::Protocol::none().refused(), |packetd| packetd.refused());
    tokio::pin!(refused);
    let until = Until::default();
    let starting = Starting {
        invocation: &invocation,
        sc,
        config_path,
        mheard,
        destinations,
        monitor: &monitor,
        packetd: packetd.clone(),
        clients_of_packetd,
        certificate,
        chatd,
        webd,
        directory,
        services,
        helpers,
        until: until.clone(),
    };
    let up = tokio::select! {
        biased;
        _ = signals.next() => None,
        why = &mut refused => Some(Err(refusal(&why))),
        up = start(starting, &mut supervisor) => Some(up),
    };
    let Up { shutdown, callers } = match up {
        Some(Ok(up)) => up,
        Some(Err(e)) => {
            shutdown::before_it_was_up(stops(sc, packetd.as_ref()), supervisor).await;
            return Err(e);
        }
        None => {
            log::info!("Shutdown signal received");
            until.arriving.cancel();
            until.cancel.cancel();
            shutdown::before_it_was_up(stops(sc, packetd.as_ref()), supervisor).await;
            log::info!("Shutdown complete.");
            return Ok(());
        }
    };
    log::info!("stationd daemon up: {my_id} — {}", packetd_state(sc));
    let refused = tokio::select! {
        _ = signals.next() => None,
        why = &mut refused => Some(why),
    };
    match &refused {
        None => log::info!("Shutdown signal received"),
        Some(_) => log::error!("stationd stops: packetd refused the station's identity"),
    }
    let again = async {
        signals.next().await;
    };
    shutdown.run(callers.end(), supervisor, again).await;

    log::info!("Shutdown complete.");
    refused.map_or(Ok(()), |why| Err(refusal(&why)))
}

fn refusal(why: &str) -> anyhow::Error {
    anyhow::anyhow!("packetd will not take the station's identity: {why}")
}

async fn start(starting: Starting<'_>, supervisor: &mut Supervisor) -> anyhow::Result<Up> {
    let Starting {
        invocation,
        sc,
        config_path,
        mheard,
        destinations,
        monitor,
        packetd,
        clients_of_packetd,
        certificate,
        chatd,
        webd,
        directory,
        services,
        helpers,
        until,
    } = starting;
    let my_id = sc.station.id;
    let Until { arriving, cancel } = &until;
    if let Some(packetd) = packetd.as_ref().filter(|_| sc.programs.packetd.is_some()) {
        until_packetd_answers(packetd).await;
    }
    supervisor.start(services);
    if let Some(packetd) = &packetd {
        supervisor.start_when(packetd.serving_clients(), clients_of_packetd);
    }
    let userd = directory.get(Service::Userd).context("stationd runs no userd")?;
    let sessions = userd_client::sessions::Sessions::at(userd);
    let users = userd_client::Client::at(userd);
    let messagesd = directory.get(Service::Messagesd).context("stationd runs no messagesd")?;
    let messagesd = messagesd_client::Client::at(messagesd);
    let station = services::Station {
        config: sc,
        packet: packetd.clone().unwrap_or_else(|| Arc::new(urf::packetd::Protocol::none())),
        users: &users,
        mheard: &mheard,
        messagesd: &messagesd,
        monitor,
    };
    let gateway = services::start(&station, arriving, cancel);
    let mut handlers = Handlers::new(
        stationd::handlers::Station { id: my_id, config: config_path.clone() },
        directory.clone(),
        &sc.telemetry,
        arriving.child_token(),
    );
    let server = Server::new(config_path, sessions.clone(), directory.clone(), GRACE);
    let shutdown = Shutdown {
        station: my_id,
        grace: sc.station.shutdown_grace,
        within: shutdown::Within::default(),
        sessions,
        forward: messagesd.forward(),
        messagesd: messagesd.clone(),
        packetd: stops(sc, packetd.as_ref()),
        ttylink: destinations.ttylink().cloned(),
        arriving: arriving.clone(),
    };
    let handled = stationd::handlers::listeners(sc, &destinations, &helpers, certificate.as_ref())?;
    let router = Arc::new(router::Router::new(
        destinations,
        users.auth.clone(),
        mheard.clone(),
        server.clone(),
        router::Settings {
            ubbnode: helpers.path("ubbnode"),
            term: helpers.path("term"),
            services: sc.services.clone().unwrap_or_default(),
            max_data_wait: sc.station.max_data_wait,
        },
        chatd,
    ));

    if let Some(files) = &certificate {
        internet_utils::tls::load_from_pem(&files.cert, &files.key)
            .context("TLS configuration error")?;
    }
    let listening = Listening { certificate, cancel: arriving.clone() };
    let mut listeners = Listeners::default();
    if let Some(packetd) = &packetd {
        packetd.listen(router);
    }
    handlers.start(handled, &mut listeners).await?;
    let http = sc.services.as_ref().and_then(|services| services.http.as_ref());
    if let Some((http, webd)) = http.zip(webd) {
        serve_http(&listening, &http.tcp, &webd, &mut listeners).await?;
    }

    listeners.publish(invocation.port_file.as_deref())?;
    Ok(Up { shutdown, callers: Callers { server, handlers, gateway, until } })
}
