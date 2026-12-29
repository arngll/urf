// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;

use chatd_client::conference::{Conference, Conferences};
use stationd::supervisor::Passer;
use stationd::ttylink;
use stationd_session::session::{Caller, Program, Refusal, Runs, Server};
use stationd_session::tty::Terminal;
use urf::circuit::Circuit;
use urf::session::Ringing;
use urf::station;
use urf::stationd::heard;
use urf::transport::{Address, Protocol};
use urf_config::destinations::{Destinations, Service};
use urf_config::services::Attach;
use userd_client::auth::AuthService;

const CHATD_ANSWERS: Duration = Duration::from_millis(250);

enum Serving {
    Program(Program),
    TtyLink(ttylink::Port),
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
    pub(crate) services: urf_config::services::ServicesConfig,
    pub(crate) max_data_wait: Duration,
}

pub(crate) struct Router {
    destinations: Destinations<ttylink::Port>,
    chatd: Option<Chatd>,
    auth: AuthService,
    mheard: crate::mheard::Handle,
    server: Server,
    settings: Settings,
}

pub(crate) fn answers_over_the_air<T: Clone>(
    config: &urf_config::Config,
    destinations: &Destinations<T>,
) -> Vec<Service<T>> {
    let netrom = config.netrom.as_ref().map(|netrom| netrom.id);
    let called = destinations.ids().map(|(id, _)| *id).chain([config.station.id]).chain(netrom);
    let rose = config.rose.iter().map(|_| Service::Node);
    called.map(|id| destinations.service_for(&Address::Station(id))).chain(rose).collect()
}

pub(crate) fn hands_calls_over<T: Clone>(
    config: &urf_config::Config,
    destinations: &Destinations<T>,
) -> bool {
    let services = answers_over_the_air(config, destinations);
    services.iter().any(|service| !matches!(service, Service::TtyLink(_)))
}

pub(crate) fn over_the_air(program: Program, term: &Path) -> Program {
    let how: &[&str] = match program.attach {
        Attach::Tty => return program,
        Attach::Pty { signals: true } => &["pty", "--"],
        Attach::Pty { signals: false } => &["pty", "--no-signals", "--"],
        Attach::Socket => &["socket", "--"],
    };
    let how = how.iter().map(OsString::from);
    let args = how.chain([program.path.into()]).chain(program.args).collect();
    Program { path: term.to_owned(), args, ..program }
}

impl Router {
    pub(crate) fn new(
        destinations: Destinations<ttylink::Port>,
        auth: AuthService,
        mheard: crate::mheard::Handle,
        server: Server,
        settings: Settings,
        chatd: Option<Chatd>,
    ) -> Self {
        Self { destinations, chatd, auth, mheard, server, settings }
    }

    async fn linked(&self, arrival: &Arrival) -> Option<Conference> {
        let caller = &arrival.caller.id;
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

    fn serving(&self, arrival: &Arrival) -> Serving {
        let service = self.destinations.service_for(&arrival.called);
        match Runs::of(&service, &self.settings.ubbnode) {
            Runs::Program { program, .. } => {
                Serving::Program(over_the_air(program, &self.settings.term))
            }
            Runs::TtyLink(port) => Serving::TtyLink(port),
        }
    }

    fn heard(&self, caller: station::Id, port: Option<urf::port::Name>) {
        let heard = heard::Heard {
            id: caller,
            port,
            mode: heard::Mode::Connected,
            timestamp: jiff::Timestamp::now(),
            digis: Vec::new(),
            frequency: None,
            locator: None,
        };
        if let Err(e) = self.mheard.update(&heard) {
            log::warn!("heard-stations store: {e}");
        }
    }

    async fn turn_away(&self, refusal: Refusal, arrival: &Arrival, circuit: Circuit) {
        if let Refusal::Barred(caller) = refusal {
            log::info!("{caller} called {}: refused, the station is barred", arrival.called);
        }
        let mut line = refusal.to_string().into_bytes();
        line.extend_from_slice(self.terminal().config.line_ending.as_bytes());
        circuit.refuse(Bytes::from(line)).await;
    }

    fn terminal(&self) -> Terminal {
        Terminal::radio(self.settings.max_data_wait)
    }

    fn talk(port: ttylink::Port, arrival: &Arrival, terminal: Terminal, circuit: Circuit) {
        let call = ttylink::Call { caller: arrival.caller.id, protocol: arrival.caller.protocol };
        log::info!("{} called {}: TTY-Link", call.caller, arrival.called);
        tokio::spawn(async move { port.answer(call, terminal, circuit).await });
    }
}

#[async_trait::async_trait]
impl urf::session::Router for Router {
    async fn route(&self, call: Box<dyn Ringing>) {
        let info = call.info().clone();
        let Some(id) = info.caller() else {
            log::warn!(
                "{} called {}: no AX.25 address to run a session for",
                info.remote,
                info.local
            );
            return;
        };
        let protocol = info.protocol;
        if matches!(protocol, Protocol::Netrom | Protocol::Rose) {
            self.heard(id, info.port().cloned());
        }
        let arrival = Arrival {
            caller: Caller {
                id,
                protocol,
                authenticated: false,
                may_transmit: true,
                remote: Some(info.remote.clone()),
                port: info.port().cloned(),
            },
            called: info.local,
        };
        if let Some(refusal) = Refusal::of(arrival.caller.id, &self.auth).await {
            if let Ok(established) = call.answer().await {
                self.turn_away(refusal, &arrival, established.circuit).await;
            }
            return;
        }
        if let Some(conference) = self.linked(&arrival).await {
            return self.link(conference, &arrival, call).await;
        }
        match self.serving(&arrival) {
            Serving::Program(program) => {
                self.server.hand(program, arrival.caller, call).await;
            }
            Serving::TtyLink(port) => {
                if let Ok(established) = call.answer().await {
                    Self::talk(port, &arrival, self.terminal(), established.circuit);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
