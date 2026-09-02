// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Default session routing policy.
//!
//! Routes incoming engine sessions to the default radio session
//! handler: registers the session, then spawns
//! [`radio::handle_radio_session`](crate::apps::radio::handle_radio_session)
//! over the connection's [`Adapter`].  Implements the
//! [`SessionPolicy`](crate::core::policy::SessionPolicy) trait.

use std::sync::Arc;

use crate::apps::radio;
use crate::apps::session::mode::{AppModes, Maker};
use crate::apps::tty::TtyIo;
use crate::core::policy::{IncomingSessionInfo, SessionKind, SessionPolicy};
use crate::core::sessions::{Origin, SessionRecord, Sessions};
use crate::protocol::transport::Adapter;
use crate::types::station;

/// Default session policy: spawn the radio session handler.
pub struct DefaultSessionPolicy {
    maker: Maker,
    app_modes: Arc<AppModes<TtyIo>>,
    sessions: Sessions,
    ctext: String,
    node_id: station::Id,
}

impl DefaultSessionPolicy {
    /// Create a new default session policy.
    pub fn new(
        maker: Maker,
        app_modes: Arc<AppModes<TtyIo>>,
        sessions: Sessions,
        ctext: String,
        node_id: station::Id,
    ) -> Self {
        Self { maker, app_modes, sessions, ctext, node_id }
    }
}

impl SessionPolicy for DefaultSessionPolicy {
    fn route_session(&self, info: IncomingSessionInfo, adapter: Arc<dyn Adapter>) {
        let origin = match info.kind {
            SessionKind::Circuit => Origin::Circuit,
            SessionKind::Link => Origin::Link,
        };
        let record = SessionRecord {
            remote_id: Some(info.remote.clone()),
            ..SessionRecord::new(info.remote.clone(), info.destination.clone(), origin)
        };
        let session_key = self.sessions.inner().write().unwrap().insert(record);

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
                info.remote,
                adapter,
                ctext,
                node_id,
                info.kind,
            )
            .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::test_helpers::spawn_station;

    fn incoming(kind: SessionKind) -> IncomingSessionInfo {
        IncomingSessionInfo {
            remote: station::Id::parse("VK2DOT").unwrap(),
            destination: station::Id::parse("N7LEM").unwrap(),
            kind,
            port: None,
        }
    }

    #[tokio::test]
    async fn incoming_session_is_registered() {
        let (ts, _cancel) = spawn_station();
        let policy = DefaultSessionPolicy::new(
            ts.maker(),
            ts.app_modes(),
            ts.sessions.clone(),
            String::new(),
            ts.my_id.clone(),
        );

        let (near, _far) = crate::protocol::transport::pair(4);
        policy.route_session(incoming(SessionKind::Link), Arc::new(near));

        assert_eq!(ts.sessions.view().len(), 1);
        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot[0].record.origin, Origin::Link);
        assert_eq!(snapshot[0].record.user.to_string(), "VK2DOT");
    }

    #[tokio::test]
    async fn circuit_kind_registers_circuit_origin() {
        let (ts, _cancel) = spawn_station();
        let policy = DefaultSessionPolicy::new(
            ts.maker(),
            ts.app_modes(),
            ts.sessions.clone(),
            "Welcome\r".into(),
            ts.my_id.clone(),
        );

        let (near, _far) = crate::protocol::transport::pair(4);
        policy.route_session(incoming(SessionKind::Circuit), Arc::new(near));

        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot[0].record.origin, Origin::Circuit);
    }
}
