// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

use crate::internet::{Channel, Login, Offer};
use crate::session::{Caller, Manager, Program};
use urf::circuit::Circuit;
use urf::circuit::tty::Terminal;
use urf::config::services::{Attach, SpawnServiceConfig};
use urf::session::{Answered, Info};
use urf::session::{Destinations, Service};
use urf::transport::{Address, Protocol};
use urf::types::{mheard, station};
use urf_term::{Charset, EchoPolicy, LineEnding, Mode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Radio,
    Telnet { local_echo: bool },
    Ssh,
    Web,
}

impl Origin {
    fn terminal(self, max_data_wait: Duration) -> Terminal {
        let (echo, line_ending) = match self {
            Self::Radio => return Terminal::radio(max_data_wait),
            Self::Telnet { local_echo: true } => (None, LineEnding::CrLf),
            Self::Telnet { local_echo: false } | Self::Ssh => {
                (Some(EchoPolicy::Character), LineEnding::CrLf)
            }
            Self::Web => (Some(EchoPolicy::Character), LineEnding::Lf),
        };
        let config =
            urf_term::Config { echo, line_ending, mode: Mode::Cooked, charset: Charset::Ascii };
        Terminal { config, hold: Duration::ZERO }
    }
}

enum Wanted {
    Session,
    Sftp,
    Operator(crate::ttylink::Port),
}

enum Answerer {
    Program(Program),
    TtyLink(crate::ttylink::Port),
}

struct Arrival {
    caller: Caller,
    origin: Origin,
    wanted: Wanted,
    called: Address,
    service: Option<urf::config::services::Name>,
}

#[derive(Clone, Default)]
pub(crate) struct Components {
    pub(crate) chat: Option<chatd::chat::Handle>,
    pub(crate) convers: Option<chatd::convers::Handle>,
}

impl Components {
    async fn linked(
        &self,
        service: &Service<crate::ttylink::Port>,
        caller: &station::Id,
        circuit: Circuit,
    ) -> Option<Circuit> {
        let answered = match (service, &self.chat, &self.convers) {
            (Service::Chat, Some(chat), _) => chat.answer(caller, circuit).await,
            (Service::Convers, _, Some(convers)) => convers.answer(caller, circuit).await,
            _ => Err(circuit),
        };
        answered.err()
    }
}

pub(crate) struct Settings {
    pub(crate) ubbnode: PathBuf,
    pub(crate) transmit: urf::config::services::ServicesConfig,
    pub(crate) max_data_wait: Duration,
}

pub(crate) struct Router {
    destinations: Destinations<crate::ttylink::Port>,
    components: Components,
    auth: urf::auth::AuthService,
    stores: urf::store::Stores,
    messagesd: messagesd_client::Client,
    manager: Manager,
    settings: Settings,
}

fn caller_of(info: &Info) -> Option<station::Id> {
    if let Some(user) = &info.user {
        return Some(*user);
    }
    match &info.remote {
        Address::Station(id) => Some(*id),
        Address::X121(_) | Address::Socket(_) => None,
    }
}

enum Run<'a, T> {
    Ubbnode(Vec<&'a str>),
    Spawn(&'a SpawnServiceConfig),
    TtyLink(&'a T),
}

impl<'a, T> From<&'a Service<T>> for Run<'a, T> {
    fn from(service: &'a Service<T>) -> Self {
        Self::Ubbnode(match service {
            Service::Node => vec!["node"],
            Service::Bbs => vec!["bbs"],
            Service::Chat => vec!["chat"],
            Service::Convers => vec!["convers"],
            Service::Abtp => vec!["abtp"],
            Service::Gateway(gateway) => vec!["gateway", gateway.name.as_str()],
            Service::Spawn(spawn) => return Self::Spawn(spawn),
            Service::TtyLink(port) => return Self::TtyLink(port),
        })
    }
}

pub(crate) fn ubbnode_answers_calls<T: Clone>(
    config: &urf::config::Config,
    destinations: &Destinations<T>,
) -> bool {
    let netrom = config.netrom.as_ref().map(|netrom| netrom.id);
    let mut called = destinations.ids().map(|(id, _)| *id).chain([config.station.id]).chain(netrom);
    config.rose.is_some()
        || called.any(|id| {
            let service = destinations.service_for(&Address::Station(id), None);
            matches!(Run::from(&service), Run::Ubbnode(_))
        })
}

impl Router {
    pub(crate) fn new(
        destinations: Destinations<crate::ttylink::Port>,
        auth: urf::auth::AuthService,
        stores: urf::store::Stores,
        messagesd: messagesd_client::Client,
        manager: Manager,
        settings: Settings,
        components: Components,
    ) -> Self {
        Self { destinations, components, auth, stores, messagesd, manager, settings }
    }

    fn answerer(&self, service: &Service<crate::ttylink::Port>) -> Answerer {
        match Run::from(service) {
            Run::Ubbnode(args) => Answerer::Program(Program {
                path: self.settings.ubbnode.clone(),
                service: args[0].to_owned(),
                args: args.into_iter().map(OsString::from).collect(),
                attach: Attach::Tty,
            }),
            Run::Spawn(spawn) => Answerer::Program(Program {
                path: spawn.program.as_path().to_path_buf(),
                args: spawn.args.clone(),
                attach: spawn.attach,
                service: spawn.name.to_string(),
            }),
            Run::TtyLink(port) => Answerer::TtyLink(port.clone()),
        }
    }

    fn heard(&self, caller: station::Id, port: Option<urf::types::port::Name>) {
        let heard = mheard::Heard {
            id: caller,
            port,
            mode: mheard::Mode::Connected,
            timestamp: jiff::Timestamp::now(),
            digis: Vec::new(),
            frequency: None,
            locator: None,
        };
        if let Err(e) = self.stores.mheard.update(&heard) {
            log::warn!("heard-stations store: {e}");
        }
    }

    async fn barred(&self, arrival: &Arrival, circuit: &Circuit) -> bool {
        if !self.auth.is_disabled(arrival.caller.id.operator()) {
            return false;
        }
        log::info!(
            "{} called {}: refused, the station is barred",
            arrival.caller.id,
            arrival.called
        );
        if matches!(arrival.wanted, Wanted::Session) {
            let terminal = arrival.origin.terminal(self.settings.max_data_wait);
            let mut line = format!("{} is not allowed here.", arrival.caller.id).into_bytes();
            line.extend_from_slice(terminal.config.line_ending.as_bytes());
            let _ = circuit.send(Bytes::from(line)).await;
        }
        circuit.disconnect();
        true
    }

    async fn answer(&self, arrival: Arrival, circuit: Circuit) -> Answered {
        if self.barred(&arrival, &circuit).await {
            return Answered::Refused;
        }
        match &arrival.wanted {
            Wanted::Session => self.session(arrival, circuit).await,
            Wanted::Sftp => self.sftp(&arrival, circuit),
            Wanted::Operator(port) => Self::operate(port, &arrival, circuit).await,
        }
    }

    fn sftp(&self, arrival: &Arrival, circuit: Circuit) -> Answered {
        log::info!("SFTP from {} to {}", arrival.caller.id, arrival.called);
        let sftp = urf_sftp::SftpSession::new(
            self.messagesd.messages.clone(),
            *self.auth.node_id(),
            *arrival.caller.id.operator(),
        );
        tokio::spawn(urf_sftp::serve(sftp, circuit));
        Answered::Transfer
    }

    async fn operate(port: &crate::ttylink::Port, arrival: &Arrival, circuit: Circuit) -> Answered {
        log::info!("TTY-Link operator {} on {}", arrival.caller.id, arrival.called);
        let Some(operator) = port.open(circuit).await else {
            return Answered::Refused;
        };
        tokio::spawn(operator.operate());
        Answered::Transfer
    }

    async fn session(&self, arrival: Arrival, circuit: Circuit) -> Answered {
        let service = self.destinations.service_for(&arrival.called, arrival.service.as_ref());
        let circuit = match arrival.origin {
            Origin::Radio => {
                match self.components.linked(&service, &arrival.caller.id, circuit).await {
                    Some(circuit) => circuit,
                    None => return Answered::Transfer,
                }
            }
            Origin::Telnet { .. } | Origin::Ssh | Origin::Web => circuit,
        };
        let mut terminal = arrival.origin.terminal(self.settings.max_data_wait);
        if matches!(service, Service::Abtp) {
            terminal.config.mode = Mode::Raw;
        }
        let program = match self.answerer(&service) {
            Answerer::Program(program) => program,
            Answerer::TtyLink(port) => return Self::talk(port, &arrival, terminal, circuit),
        };
        let manager = self.manager.clone();
        tokio::spawn(async move { manager.run(program, arrival.caller, terminal, circuit).await });
        Answered::Transfer
    }

    fn talk(
        port: crate::ttylink::Port,
        arrival: &Arrival,
        terminal: Terminal,
        circuit: Circuit,
    ) -> Answered {
        let call =
            crate::ttylink::Call { caller: arrival.caller.id, protocol: arrival.caller.protocol };
        log::info!("{} called {}: TTY-Link", call.caller, arrival.called);
        tokio::spawn(async move { port.answer(call, terminal, circuit).await });
        Answered::Transfer
    }

    pub(crate) async fn offered(&self, offer: Offer) {
        let (protocol, origin, wanted, authenticated) = match offer.login {
            Login::Telnet { authenticated, local_echo } => {
                (Protocol::Telnet, Origin::Telnet { local_echo }, Wanted::Session, authenticated)
            }
            Login::Ssh(Channel::Shell) => (Protocol::Ssh, Origin::Ssh, Wanted::Session, true),
            Login::Ssh(Channel::Operator(port)) => {
                (Protocol::Ssh, Origin::Ssh, Wanted::Operator(port), true)
            }
            Login::Ssh(Channel::Sftp) => (Protocol::Sftp, Origin::Ssh, Wanted::Sftp, true),
            Login::Web => (Protocol::Http, Origin::Web, Wanted::Session, true),
        };
        let may_transmit =
            authenticated || self.settings.transmit.transmit_at(&offer.local).allows(&offer.local);
        let arrival = Arrival {
            caller: Caller {
                id: offer.user,
                protocol,
                authenticated,
                may_transmit,
                remote: offer.remote.map(Address::Socket),
                port: None,
            },
            origin,
            wanted,
            called: Address::Socket(offer.local),
            service: Some(offer.service),
        };
        self.answer(arrival, offer.circuit).await;
        if let Some(answered) = offer.answered {
            let _ = answered.send(());
        }
    }
}

#[async_trait::async_trait]
impl urf::session::Router for Router {
    async fn route(&self, info: Info, circuit: Circuit) -> Answered {
        let Some(id) = caller_of(&info) else {
            log::warn!("{} called {}: no callsign to run a session for", info.remote, info.local);
            circuit.disconnect();
            return Answered::Refused;
        };
        let protocol = info.protocol;
        if matches!(protocol, Protocol::Netrom | Protocol::Rose) {
            self.heard(id, info.port.clone());
        }
        let arrival = Arrival {
            caller: Caller {
                id,
                protocol,
                authenticated: info.authenticated,
                may_transmit: true,
                remote: Some(info.remote.clone()),
                port: info.port.clone(),
            },
            origin: Origin::Radio,
            wanted: Wanted::Session,
            called: info.local,
            service: info.service,
        };
        self.answer(arrival, circuit).await
    }
}

pub(crate) async fn serve_offers(router: Arc<Router>, offers: async_channel::Receiver<Offer>) {
    while let Ok(offer) = offers.recv().await {
        router.offered(offer).await;
    }
}
