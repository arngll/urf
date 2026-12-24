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
use urf::session::{Destinations, Info, Ringing, Service};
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

enum Serving {
    Ubbnode { program: Program, mode: Mode },
    Stationd(Answerer),
}

enum Answerer {
    Barred,
    Sftp,
    Operator(crate::ttylink::Port),
    Chat(chatd::chat::Handle),
    Convers(chatd::convers::Handle),
    TtyLink(crate::ttylink::Port),
    Program(Program),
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
    ) -> Option<Answerer> {
        match (service, &self.chat, &self.convers) {
            (Service::Chat, Some(chat), _) if chat.answers(caller).await => {
                Some(Answerer::Chat(chat.clone()))
            }
            (Service::Convers, _, Some(convers)) if convers.answers(caller) => {
                Some(Answerer::Convers(convers.clone()))
            }
            _ => None,
        }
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

fn linked(arrival: &Arrival, answered: Result<(), Circuit>) {
    if let Err(circuit) = answered {
        log::warn!("{} called {}: its link has ended", arrival.caller.id, arrival.called);
        circuit.disconnect();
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

    async fn serving(&self, arrival: &Arrival) -> Serving {
        if self.auth.is_disabled(arrival.caller.id.operator()) {
            return Serving::Stationd(Answerer::Barred);
        }
        match &arrival.wanted {
            Wanted::Session => self.serving_session(arrival).await,
            Wanted::Sftp => Serving::Stationd(Answerer::Sftp),
            Wanted::Operator(port) => Serving::Stationd(Answerer::Operator(port.clone())),
        }
    }

    async fn serving_session(&self, arrival: &Arrival) -> Serving {
        let service = self.destinations.service_for(&arrival.called, arrival.service.as_ref());
        if arrival.origin == Origin::Radio
            && let Some(link) = self.components.linked(&service, &arrival.caller.id).await
        {
            return Serving::Stationd(link);
        }
        match Run::from(&service) {
            Run::Ubbnode(args) => Serving::Ubbnode {
                program: self.ubbnode(&args),
                mode: if matches!(service, Service::Abtp) { Mode::Raw } else { Mode::Cooked },
            },
            Run::Spawn(spawn) => Serving::Stationd(Answerer::Program(Program {
                path: spawn.program.as_path().to_path_buf(),
                args: spawn.args.clone(),
                attach: spawn.attach,
                service: spawn.name.to_string(),
            })),
            Run::TtyLink(port) => Serving::Stationd(Answerer::TtyLink(port.clone())),
        }
    }

    fn ubbnode(&self, args: &[&str]) -> Program {
        Program {
            path: self.settings.ubbnode.clone(),
            service: args[0].to_owned(),
            args: args.iter().map(OsString::from).collect(),
            attach: Attach::Tty,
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

    async fn turn_away(&self, arrival: &Arrival, circuit: &Circuit) {
        log::info!(
            "{} called {}: refused, the station is barred",
            arrival.caller.id,
            arrival.called
        );
        if matches!(arrival.wanted, Wanted::Session) {
            let line_ending = self.terminal(arrival.origin).config.line_ending;
            let mut line = format!("{} is not allowed here.", arrival.caller.id).into_bytes();
            line.extend_from_slice(line_ending.as_bytes());
            let _ = circuit.send(Bytes::from(line)).await;
        }
        circuit.disconnect();
    }

    fn terminal(&self, origin: Origin) -> Terminal {
        origin.terminal(self.settings.max_data_wait)
    }

    async fn answer(&self, answerer: Answerer, arrival: Arrival, circuit: Circuit) {
        match answerer {
            Answerer::Barred => self.turn_away(&arrival, &circuit).await,
            Answerer::Sftp => self.sftp(&arrival, circuit),
            Answerer::Operator(port) => Self::operate(&port, &arrival, circuit).await,
            Answerer::Chat(chat) => {
                linked(&arrival, chat.answer(&arrival.caller.id, circuit).await);
            }
            Answerer::Convers(convers) => {
                linked(&arrival, convers.answer(&arrival.caller.id, circuit).await);
            }
            Answerer::TtyLink(port) => {
                Self::talk(port, &arrival, self.terminal(arrival.origin), circuit);
            }
            Answerer::Program(program) => {
                self.run(program, arrival.caller, self.terminal(arrival.origin), circuit);
            }
        }
    }

    fn run(&self, program: Program, caller: Caller, terminal: Terminal, circuit: Circuit) {
        let manager = self.manager.clone();
        tokio::spawn(async move { manager.run(program, caller, terminal, circuit).await });
    }

    fn sftp(&self, arrival: &Arrival, circuit: Circuit) {
        log::info!("SFTP from {} to {}", arrival.caller.id, arrival.called);
        let sftp = urf_sftp::SftpSession::new(
            self.messagesd.messages.clone(),
            *self.auth.node_id(),
            *arrival.caller.id.operator(),
        );
        tokio::spawn(urf_sftp::serve(sftp, circuit));
    }

    async fn operate(port: &crate::ttylink::Port, arrival: &Arrival, circuit: Circuit) {
        log::info!("TTY-Link operator {} on {}", arrival.caller.id, arrival.called);
        let Some(operator) = port.open(circuit).await else {
            return;
        };
        tokio::spawn(operator.operate());
    }

    fn talk(port: crate::ttylink::Port, arrival: &Arrival, terminal: Terminal, circuit: Circuit) {
        let call =
            crate::ttylink::Call { caller: arrival.caller.id, protocol: arrival.caller.protocol };
        log::info!("{} called {}: TTY-Link", call.caller, arrival.called);
        tokio::spawn(async move { port.answer(call, terminal, circuit).await });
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
        match self.serving(&arrival).await {
            Serving::Ubbnode { program, mode } => {
                let mut terminal = self.terminal(arrival.origin);
                terminal.config.mode = mode;
                self.run(program, arrival.caller, terminal, offer.circuit);
            }
            Serving::Stationd(answerer) => self.answer(answerer, arrival, offer.circuit).await,
        }
        if let Some(answered) = offer.answered {
            let _ = answered.send(());
        }
    }
}

#[async_trait::async_trait]
impl urf::session::Router for Router {
    async fn route(&self, call: Box<dyn Ringing>) {
        let info = call.info().clone();
        let Some(id) = caller_of(&info) else {
            log::warn!("{} called {}: no callsign to run a session for", info.remote, info.local);
            return;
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
        match self.serving(&arrival).await {
            Serving::Ubbnode { program, .. } => {
                self.manager.hand(program, arrival.caller, call).await;
            }
            Serving::Stationd(answerer) => {
                if let Ok(established) = call.answer().await {
                    self.answer(answerer, arrival, established.circuit).await;
                }
            }
        }
    }
}

pub(crate) async fn serve_offers(router: Arc<Router>, offers: async_channel::Receiver<Offer>) {
    while let Ok(offer) = offers.recv().await {
        router.offered(offer).await;
    }
}

#[cfg(test)]
mod tests;
