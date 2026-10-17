// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use bytes::Bytes;

use crate::internet::{Channel, Login, Offer};
use crate::session::{Caller, Manager, Program};
use urf::circuit::Circuit;
use urf::session::{Answered, Info};
use urf::session::{Destinations, Service};
use urf::station::Protocol;
use urf::transport::{self, Address};
use urf::tty::{Charset, EchoPolicy, LineEnding, Mode};
use urf::types::{mheard, station};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Radio,
    Telnet { local_echo: bool },
    Ssh,
    Web,
}

impl Origin {
    fn terminal(self) -> urf::tty::Config {
        let (echo, line_ending) = match self {
            Self::Radio => (None, LineEnding::Cr),
            Self::Telnet { local_echo: true } => (None, LineEnding::CrLf),
            Self::Telnet { local_echo: false } | Self::Ssh => {
                (Some(EchoPolicy::Character), LineEnding::CrLf)
            }
            Self::Web => (Some(EchoPolicy::Character), LineEnding::Lf),
        };
        urf::tty::Config { echo, line_ending, mode: Mode::Cooked, charset: Charset::Ascii }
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
    pub(crate) chat: Option<crate::chat::Handle>,
    pub(crate) convers: Option<crate::convers::Handle>,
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

pub(crate) struct Router {
    destinations: Destinations<crate::ttylink::Port>,
    components: Components,
    transmit: urf::config::services::ServicesConfig,
    auth: urf::auth::AuthService,
    stores: urf::store::Stores,
    manager: Manager,
    ubbnode: PathBuf,
}

fn protocol(protocol: transport::Protocol) -> Option<Protocol> {
    match protocol {
        transport::Protocol::Ax25 => Some(Protocol::Ax25),
        transport::Protocol::Netrom | transport::Protocol::Inp3 => Some(Protocol::NetRom),
        transport::Protocol::Rose => Some(Protocol::Rose),
        transport::Protocol::Telnet => Some(Protocol::Telnet),
        transport::Protocol::Ssh => Some(Protocol::Ssh),
        transport::Protocol::Sftp => None,
    }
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

impl Router {
    pub(crate) fn new(
        destinations: Destinations<crate::ttylink::Port>,
        auth: urf::auth::AuthService,
        stores: urf::store::Stores,
        manager: Manager,
        ubbnode: PathBuf,
        transmit: urf::config::services::ServicesConfig,
        components: Components,
    ) -> Self {
        Self { destinations, components, transmit, auth, stores, manager, ubbnode }
    }

    fn ubbnode(&self, mode: &str, more: &[&str]) -> Program {
        let mut args: Vec<OsString> = vec![mode.into()];
        args.extend(more.iter().map(OsString::from));
        Program {
            path: self.ubbnode.clone(),
            args,
            attach: urf::config::services::Attach::Tty,
            service: mode.to_owned(),
        }
    }

    fn answerer(&self, service: Service<crate::ttylink::Port>) -> Answerer {
        Answerer::Program(match service {
            Service::Node => self.ubbnode("node", &[]),
            Service::Bbs => self.ubbnode("bbs", &[]),
            Service::Chat => self.ubbnode("chat", &[]),
            Service::Convers => self.ubbnode("convers", &[]),
            Service::Abtp => self.ubbnode("abtp", &[]),
            Service::Gateway(gateway) => self.ubbnode("gateway", &[gateway.name.as_str()]),
            Service::Spawn(spawn) => Program {
                path: spawn.program.as_path().to_path_buf(),
                args: spawn.args.clone(),
                attach: spawn.attach,
                service: spawn.name.to_string(),
            },
            Service::TtyLink(port) => return Answerer::TtyLink(port),
        })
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
            let mut line = format!("{} is not allowed here.", arrival.caller.id).into_bytes();
            line.extend_from_slice(arrival.origin.terminal().line_ending.as_bytes());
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
        let sftp = stationd::sftp::SftpSession::new(
            self.stores.messages.clone(),
            *self.auth.node_id(),
            *arrival.caller.id.operator(),
        );
        tokio::spawn(stationd::sftp::serve(sftp, circuit));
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
        let mut terminal = arrival.origin.terminal();
        if matches!(service, Service::Abtp) {
            terminal.mode = Mode::Raw;
        }
        let program = match self.answerer(service) {
            Answerer::Program(program) => program,
            Answerer::TtyLink(port) => return Self::talk(port, arrival, terminal, circuit),
        };
        let manager = self.manager.clone();
        tokio::spawn(async move { manager.run(program, arrival.caller, terminal, circuit).await });
        Answered::Transfer
    }

    fn talk(
        port: crate::ttylink::Port,
        arrival: Arrival,
        terminal: urf::tty::Config,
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
            Login::Ssh(Channel::Sftp) => (Protocol::Ssh, Origin::Ssh, Wanted::Sftp, true),
            Login::Web => (Protocol::Http, Origin::Web, Wanted::Session, true),
        };
        let may_transmit =
            authenticated || self.transmit.transmit_at(&offer.local).allows(&offer.local);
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
        let (Some(id), Some(protocol)) = (caller_of(&info), protocol(info.protocol)) else {
            log::warn!("{} called {}: no callsign to run a session for", info.remote, info.local);
            circuit.disconnect();
            return Answered::Refused;
        };
        if matches!(protocol, Protocol::NetRom | Protocol::Rose) {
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
