// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::sync::Arc;

use rand::rngs::StdRng;
use tokio::task::JoinHandle;
use tokio::time::Duration;
use tokio_util::sync::CancellationToken;

use messagesd_client::forward::{Call, Called, Handle};
use urf::config::{ForwardRemoteConfig, ForwardVia};
use urf::packetd::Protocol;
use urf::transport::Endpoint;
use urf::types::station;
use urf::types::time::Clock;
use urf_forward::abtp::handshake::Caller;

use super::{abtp, session};
use crate::mail::script::{Script, parse_script};

const ASK_AGAIN: Duration = Duration::from_secs(5);

pub(crate) struct Setup {
    pub(crate) forward: Handle,
    pub(crate) partners: Vec<ForwardRemoteConfig>,
    pub(crate) packet: Arc<Protocol>,
    pub(crate) my_id: station::Id,
    pub(crate) clock: Clock,
    pub(crate) rng: StdRng,
}

pub(crate) fn spawn(setup: Setup, cancel: CancellationToken) {
    let Setup { forward, partners, packet, my_id, clock, rng } = setup;
    let mut placing = Placing {
        forward,
        partners: partners.into_iter().map(|config| (config.id, Arc::new(config))).collect(),
        packet,
        my_id,
        clock,
        rng,
        sessions: HashMap::new(),
    };
    tokio::spawn(async move {
        tokio::select! {
            () = cancel.cancelled() => {}
            () = placing.run() => {}
        }
    });
}

struct Placing {
    forward: Handle,
    partners: HashMap<station::Id, Arc<ForwardRemoteConfig>>,
    packet: Arc<Protocol>,
    my_id: station::Id,
    clock: Clock,
    rng: StdRng,
    sessions: HashMap<station::Id, JoinHandle<()>>,
}

impl Placing {
    async fn run(&mut self) {
        loop {
            match self.forward.place_calls().await {
                Ok(mut calls) => {
                    while let Some(Call { remote, reply }) = calls.recv().await {
                        let _ = reply.send(Ok(self.call(&remote)));
                    }
                }
                Err(e) => log::warn!("asking which partners to call: {e}"),
            }
            tokio::time::sleep(ASK_AGAIN).await;
        }
    }

    fn forwarding_to(&self, remote: &station::Id) -> bool {
        self.sessions.get(remote).is_some_and(|session| !session.is_finished())
    }

    fn call(&mut self, remote: &station::Id) -> Called {
        let Some(partner) = self.partners.get(remote).cloned() else {
            log::warn!("Forward: unknown remote {remote}");
            return Called::NotAPartner;
        };
        if self.forwarding_to(remote) {
            return Called::AlreadyForwarding;
        }
        let Some(session) = self.session(partner) else { return Called::Failed };
        self.sessions.insert(*remote, session);
        Called::Started
    }

    fn session(&mut self, partner: Arc<ForwardRemoteConfig>) -> Option<JoinHandle<()>> {
        let remote = partner.id;
        let (packet, forward) = (self.packet.clone(), self.forward.clone());
        if let Some(abtp) = &partner.abtp {
            let dst = abtp.id.unwrap_or(remote);
            let endpoint = endpoint(&partner.via, dst, &self.my_id);
            let caller = Caller::new(&mut self.rng, &self.my_id, abtp.password.as_str());
            let call = abtp::Call { remote, endpoint, caller };
            return Some(tokio::spawn(abtp::run_abtp_session(packet, forward, call)));
        }
        let endpoint = endpoint(&partner.via, first_call(&partner)?, &self.my_id);
        let now = self.clock.now();
        let running = session::run_forward_session(packet, forward, endpoint, partner, now);
        Some(tokio::spawn(running))
    }
}

fn first_call(partner: &ForwardRemoteConfig) -> Option<station::Id> {
    let remote = partner.id;
    // If the connect script starts by calling a station, call that
    // one instead of the remote.
    let script = Script::new(parse_script(&partner.connect_script));
    let Some(first_call) = script.first_connect_call() else { return Some(remote) };
    match station::Id::parse(first_call) {
        Ok(id) => {
            log::info!("Forward[{remote}]: script overrides L4 target: {remote} → {id}");
            Some(id)
        }
        Err(e) => {
            log::warn!("Forward[{remote}]: script names an invalid call '{first_call}': {e}");
            None
        }
    }
}

/// The endpoint at which to call a partner, as its configuration
/// describes it.  A BBS on the same channel is reached over an AX.25
/// link, and one that the network knows a route to is reached over a
/// NET/ROM circuit.
fn endpoint(via: &ForwardVia, dst: station::Id, my_id: &station::Id) -> Endpoint {
    match via.clone() {
        ForwardVia::Netrom => Endpoint::Netrom { dst, user: *my_id },
        ForwardVia::Ax25 { port, via } => {
            Endpoint::Ax25 { port: Some(port), dst, via, src: *my_id }
        }
    }
}
