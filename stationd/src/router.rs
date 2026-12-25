// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::time::Duration;

use bytes::Bytes;

use chatd_client::conference::{Conference, Conferences};
use internet_utils::session::{Caller, Manager, Program, Runs};
use stationd::supervisor::Passer;
use urf::circuit::Circuit;
use urf::circuit::tty::Terminal;
use urf::config::services::Attach;
use urf::session::{Destinations, Ringing, Service};
use urf::station;
use urf::transport::{Address, Protocol};
use urf::types::mheard;
use userd_client::auth::AuthService;

const CHATD_ANSWERS: Duration = Duration::from_millis(250);

enum Serving {
    Program(Program),
    Stationd(Answerer),
}

enum Answerer {
    Barred,
    TtyLink(crate::ttylink::Port),
}

struct Arrival {
    caller: Caller,
    called: Address,
}

#[derive(Clone)]
pub(crate) struct Chatd {
    pub(crate) conferences: Conferences,
    pub(crate) passer: Passer,
}

pub(crate) struct Settings {
    pub(crate) ubbnode: PathBuf,
    pub(crate) term: PathBuf,
    pub(crate) services: urf::config::services::ServicesConfig,
    pub(crate) max_data_wait: Duration,
}

pub(crate) struct Router {
    destinations: Destinations<crate::ttylink::Port>,
    chatd: Option<Chatd>,
    auth: AuthService,
    mheard: urf::store::mheard::Handle,
    manager: Manager,
    settings: Settings,
}

pub(crate) fn hands_calls_over<T: Clone>(
    config: &urf::config::Config,
    destinations: &Destinations<T>,
) -> bool {
    let netrom = config.netrom.as_ref().map(|netrom| netrom.id);
    let mut called = destinations.ids().map(|(id, _)| *id).chain([config.station.id]).chain(netrom);
    config.rose.is_some()
        || called.any(|id| {
            let service = destinations.service_for(&Address::Station(id));
            !matches!(service, Service::TtyLink(_))
        })
}

impl Router {
    pub(crate) fn new(
        destinations: Destinations<crate::ttylink::Port>,
        auth: AuthService,
        mheard: urf::store::mheard::Handle,
        manager: Manager,
        settings: Settings,
        chatd: Option<Chatd>,
    ) -> Self {
        Self { destinations, chatd, auth, mheard, manager, settings }
    }

    async fn is_barred(&self, caller: &station::Id) -> bool {
        self.auth.is_disabled(caller.operator()).await
    }

    async fn linked(&self, arrival: &Arrival) -> Option<Conference> {
        let caller = &arrival.caller.id;
        if self.is_barred(caller).await {
            return None;
        }
        let services = &self.settings.services;
        match self.destinations.service_for(&arrival.called) {
            Service::Chat => {
                let configured = services.chat.as_ref()?.links_to(caller);
                (configured || self.is_chat_node(caller).await).then_some(Conference::Chat)
            }
            Service::Convers => {
                services.convers.as_ref()?.links_to(caller).then_some(Conference::Convers)
            }
            _ => None,
        }
    }

    fn running_chatd(&self) -> Option<&Chatd> {
        self.chatd.as_ref().filter(|chatd| chatd.passer.is_connected())
    }

    async fn is_chat_node(&self, caller: &station::Id) -> bool {
        let Some(chatd) = self.running_chatd() else { return false };
        let answer = chatd.conferences.is_partner(caller, Conference::Chat);
        let why = match tokio::time::timeout(CHATD_ANSWERS, answer).await {
            Ok(Ok(partner)) => return partner,
            Ok(Err(e)) => e.to_string(),
            Err(_) => format!("chatd did not answer within {CHATD_ANSWERS:?}"),
        };
        log::warn!("{caller} is taken for a user and not for a chat node: {why}");
        false
    }

    async fn link(&self, conference: Conference, arrival: &Arrival, call: Box<dyn Ringing>) {
        let rejected = |why: &dyn std::fmt::Display| {
            log::warn!(
                "{} called {}: rejecting the {conference:?} link: {why}",
                arrival.caller.id,
                arrival.called
            );
        };
        let Some(Chatd { passer, .. }) = self.running_chatd() else {
            return rejected(&"chatd is not running");
        };
        let connection = match call.hand().await {
            Ok(connection) => connection,
            Err(e) => return rejected(&e),
        };
        match passer.pass(conference.number(), connection.as_fd()) {
            Ok(()) => log::info!(
                "{} called {}: a {conference:?} link, passed to chatd",
                arrival.caller.id,
                arrival.called
            ),
            Err(e) => rejected(&e),
        }
    }

    async fn serving(&self, arrival: &Arrival) -> Serving {
        if self.is_barred(&arrival.caller.id).await {
            return Serving::Stationd(Answerer::Barred);
        }
        let service = self.destinations.service_for(&arrival.called);
        match Runs::of(&service, &self.settings.ubbnode) {
            Runs::Program { program, .. } => Serving::Program(self.over_the_air(program)),
            Runs::TtyLink(port) => Serving::Stationd(Answerer::TtyLink(port)),
        }
    }

    fn over_the_air(&self, program: Program) -> Program {
        let how: &[&str] = match program.attach {
            Attach::Tty => return program,
            Attach::Pty { signals: true } => &["pty", "--"],
            Attach::Pty { signals: false } => &["pty", "--no-signals", "--"],
            Attach::Socket => &["socket", "--"],
        };
        let how = how.iter().map(OsString::from);
        let args = how.chain([program.path.into()]).chain(program.args).collect();
        Program { path: self.settings.term.clone(), args, ..program }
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
        if let Err(e) = self.mheard.update(&heard) {
            log::warn!("heard-stations store: {e}");
        }
    }

    async fn turn_away(&self, arrival: &Arrival, circuit: &Circuit) {
        log::info!(
            "{} called {}: refused, the station is barred",
            arrival.caller.id,
            arrival.called
        );
        let line_ending = self.terminal().config.line_ending;
        let mut line = format!("{} is not allowed here.", arrival.caller.id).into_bytes();
        line.extend_from_slice(line_ending.as_bytes());
        let _ = circuit.send(Bytes::from(line)).await;
        circuit.disconnect();
    }

    fn terminal(&self) -> Terminal {
        Terminal::radio(self.settings.max_data_wait)
    }

    async fn answer(&self, answerer: Answerer, arrival: Arrival, circuit: Circuit) {
        match answerer {
            Answerer::Barred => self.turn_away(&arrival, &circuit).await,
            Answerer::TtyLink(port) => Self::talk(port, &arrival, self.terminal(), circuit),
        }
    }

    fn talk(port: crate::ttylink::Port, arrival: &Arrival, terminal: Terminal, circuit: Circuit) {
        let call =
            crate::ttylink::Call { caller: arrival.caller.id, protocol: arrival.caller.protocol };
        log::info!("{} called {}: TTY-Link", call.caller, arrival.called);
        tokio::spawn(async move { port.answer(call, terminal, circuit).await });
    }
}

#[async_trait::async_trait]
impl urf::session::Router for Router {
    async fn route(&self, call: Box<dyn Ringing>) {
        let info = call.info().clone();
        let Some(id) = info.caller() else {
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
            called: info.local,
        };
        if let Some(conference) = self.linked(&arrival).await {
            return self.link(conference, &arrival, call).await;
        }
        match self.serving(&arrival).await {
            Serving::Program(program) => {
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

#[cfg(test)]
mod tests;
