// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Placeholder router for incoming engine sessions.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md)
//!
//! [`ServiceRouter`] answers an incoming session as the service the
//! caller asked for: it resolves the called callsign against
//! [`Destinations`], registers the session, and spawns
//! [`radio::handle_radio_session`] over the connection's [`Adapter`]
//! in that service's mode.  A callsign no service claims reaches the
//! node, as it always did.

use std::sync::Arc;

use crate::apps::radio;
use crate::apps::session::mode::{AppModes, Maker};
use crate::apps::session::mode::{Next, SpawnCommand};
use crate::apps::tty::TtyIo;
use crate::core::session::{Destinations, Info, Router, Service};
use crate::core::sessions::{Origin, SessionRecord, Sessions};
use crate::core::transport::Address;
use crate::protocol::transport::Adapter;
use crate::types::station;

/// Answers incoming sessions as the service the caller asked for.
pub struct ServiceRouter {
    destinations: Destinations,
    maker: Maker,
    app_modes: Arc<AppModes<TtyIo>>,
    sessions: Sessions,
    ctext: String,
    node_id: station::Id,
}

impl ServiceRouter {
    /// Create the router over a station's destination table.
    pub fn new(
        destinations: Destinations,
        maker: Maker,
        app_modes: Arc<AppModes<TtyIo>>,
        sessions: Sessions,
        ctext: String,
        node_id: station::Id,
    ) -> Self {
        Self { destinations, maker, app_modes, sessions, ctext, node_id }
    }
}

/// The callsign a session runs for: the operator the engine names
/// behind the circuit, else the caller's address if it names one.
///
/// A HAM-64 address is often a plain callsign; an X.121 number never
/// is, so a ROSE caller the engine names no operator for is declined
/// rather than given a session under a name that is not theirs.
fn caller(info: &Info) -> Option<station::Id> {
    if let Some(user) = &info.user {
        return Some(user.clone());
    }
    match &info.remote {
        Address::Station(id) => Some(id.clone()),
        Address::Ham(ham) => station::Id::parse(ham.as_str()).ok(),
        Address::X121(_) => None,
    }
}

impl Router for ServiceRouter {
    fn route(&self, info: Info, adapter: Arc<dyn Adapter>) {
        let Some(user) = caller(&info) else {
            log::warn!("{} called {}: no callsign to run a session for", info.remote, info.local);
            adapter.disconnect();
            return;
        };
        let my_id = match &info.local {
            Address::Station(id) => id.clone(),
            Address::X121(_) | Address::Ham(_) => self.node_id.clone(),
        };
        let record = SessionRecord {
            remote: Some(info.remote.clone()),
            circuit: Some(info.circuit),
            port: info.port,
            ..SessionRecord::new(user.clone(), my_id, Origin::Engine(info.protocol))
        };
        let session_key = self.sessions.inner().write().unwrap().insert(record);

        let initial = mode_for(self.destinations.service_for(&info.local));
        let maker = self.maker.clone();
        let app_modes = self.app_modes.clone();
        let sessions = self.sessions.clone();
        let ctext = self.ctext.clone();
        let node_id = self.node_id.clone();
        tokio::spawn(async move {
            let _ = radio::handle_radio_session(
                maker,
                app_modes,
                sessions,
                session_key,
                user,
                adapter,
                ctext,
                node_id,
                info.protocol,
                initial,
            )
            .await;
        });
    }
}

/// The mode a session answered by `service` starts in.
fn mode_for(service: Service) -> Next {
    match service {
        Service::Node => Next::Node,
        Service::Bbs => Next::Bbs,
        Service::Chat => Next::Chat,
        Service::Spawn(cfg) => Next::Spawn(SpawnCommand {
            program: cfg.program.clone(),
            args: cfg.args.iter().map(|a| a.to_string_lossy().into_owned()).collect(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::test_helpers::spawn_station;
    use crate::core::transport::CircuitId;
    use crate::core::transport::Protocol;

    fn incoming(protocol: Protocol) -> Info {
        Info {
            remote: Address::Station(station::Id::parse("VK2DOT").unwrap()),
            local: Address::Station(station::Id::parse("N7LEM").unwrap()),
            user: None,
            protocol,
            port: None,
            circuit: CircuitId(7),
        }
    }

    fn router(ts: &crate::apps::test_helpers::TestStation) -> ServiceRouter {
        ServiceRouter::new(
            Destinations::default(),
            ts.maker(),
            ts.app_modes(),
            ts.sessions.clone(),
            String::new(),
            ts.my_id.clone(),
        )
    }

    #[tokio::test]
    async fn an_arngll_caller_whose_address_is_a_callsign_gets_a_session_as_it() {
        let (ts, _cancel) = spawn_station();
        let info = Info {
            remote: Address::Ham(crate::types::arngll::Address::parse("VK2DOT-7").unwrap()),
            local: Address::Ham(crate::types::arngll::Address::parse("N7LEM").unwrap()),
            ..incoming(Protocol::Arngll)
        };
        let (near, _far) = crate::protocol::transport::pair(4);
        router(&ts).route(info, Arc::new(near));

        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].record.user, station::Id::parse("VK2DOT-7").unwrap());
        assert_eq!(snapshot[0].record.my_id, ts.my_id);
        assert_eq!(snapshot[0].record.origin, Origin::Engine(Protocol::Arngll));
        assert_eq!(
            snapshot[0].record.remote,
            Some(Address::Ham(crate::types::arngll::Address::parse("VK2DOT-7").unwrap()))
        );
    }

    #[tokio::test]
    async fn a_rose_caller_runs_a_session_as_the_operator_the_engine_names() {
        let (ts, _cancel) = spawn_station();
        let remote = Address::X121(crate::types::rose::Address::parse("2080110001").unwrap());
        let info = Info {
            remote: remote.clone(),
            local: Address::X121(crate::types::rose::Address::parse("2043651001").unwrap()),
            user: Some(station::Id::parse("VK2DOT-7").unwrap()),
            ..incoming(Protocol::Rose)
        };
        let (near, _far) = crate::protocol::transport::pair(4);
        router(&ts).route(info, Arc::new(near));

        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].record.user, station::Id::parse("VK2DOT-7").unwrap());
        assert_eq!(snapshot[0].record.my_id, ts.my_id);
        assert_eq!(snapshot[0].record.origin, Origin::Engine(Protocol::Rose));
        assert_eq!(snapshot[0].record.remote, Some(remote));
    }

    #[tokio::test]
    async fn a_caller_with_no_callsign_is_declined_rather_than_answered() {
        let (ts, _cancel) = spawn_station();
        let info = Info {
            remote: Address::X121(crate::types::rose::Address::parse("2080110001").unwrap()),
            local: Address::X121(crate::types::rose::Address::parse("2043651001").unwrap()),
            ..incoming(Protocol::Rose)
        };
        let (near, far) = crate::protocol::transport::pair(4);
        router(&ts).route(info, Arc::new(near));

        assert_eq!(ts.sessions.view().len(), 0);
        assert_eq!(far.recv().await, Ok(None));
    }

    #[tokio::test]
    async fn incoming_session_is_registered() {
        let (ts, _cancel) = spawn_station();
        let router = ServiceRouter::new(
            Destinations::default(),
            ts.maker(),
            ts.app_modes(),
            ts.sessions.clone(),
            String::new(),
            ts.my_id.clone(),
        );

        let (near, _far) = crate::protocol::transport::pair(4);
        router.route(incoming(Protocol::Ax25), Arc::new(near));

        assert_eq!(ts.sessions.view().len(), 1);
        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot[0].record.origin, Origin::Engine(Protocol::Ax25));
        assert_eq!(snapshot[0].record.user.to_string(), "VK2DOT");
        assert_eq!(snapshot[0].record.circuit, Some(CircuitId(7)));
        assert_eq!(snapshot[0].record.port, None);
    }

    #[tokio::test]
    async fn circuit_kind_registers_circuit_origin() {
        let (ts, _cancel) = spawn_station();
        let router = ServiceRouter::new(
            Destinations::default(),
            ts.maker(),
            ts.app_modes(),
            ts.sessions.clone(),
            "Welcome\r".into(),
            ts.my_id.clone(),
        );

        let (near, _far) = crate::protocol::transport::pair(4);
        router.route(incoming(Protocol::Netrom), Arc::new(near));

        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot[0].record.origin, Origin::Engine(Protocol::Netrom));
        assert_eq!(
            snapshot[0].record.remote,
            Some(Address::Station(station::Id::parse("VK2DOT").unwrap()))
        );
    }
}
