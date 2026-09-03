// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Placeholder router for incoming engine sessions.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md)
//!
//! [`InteractiveRouter`] routes every incoming session to the
//! interactive radio handler: it registers the session, then spawns
//! [`radio::handle_radio_session`] over the connection's [`Adapter`].
//! The config-driven destination table (callsign → service) replaces
//! it in phase 4 of the session-daemon split.

use std::sync::Arc;

use crate::apps::radio;
use crate::apps::session::mode::{AppModes, Maker};
use crate::apps::tty::TtyIo;
use crate::core::session::{Info, Kind, Router};
use crate::core::sessions::{Origin, SessionRecord, Sessions};
use crate::protocol::transport::Adapter;
use crate::types::station;

/// Routes every incoming session to the interactive radio handler.
pub struct InteractiveRouter {
    maker: Maker,
    app_modes: Arc<AppModes<TtyIo>>,
    sessions: Sessions,
    ctext: String,
    node_id: station::Id,
}

impl InteractiveRouter {
    /// Create the router.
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

impl Router for InteractiveRouter {
    fn route(&self, info: Info, adapter: Arc<dyn Adapter>) {
        let origin = match info.kind {
            Kind::Circuit => Origin::Circuit,
            Kind::Link => Origin::Link,
        };
        let record = SessionRecord {
            remote_id: Some(info.remote.clone()),
            ..SessionRecord::new(info.remote.clone(), info.local.clone(), origin)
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

    fn incoming(kind: Kind) -> Info {
        Info {
            remote: station::Id::parse("VK2DOT").unwrap(),
            local: station::Id::parse("N7LEM").unwrap(),
            kind,
            port: None,
        }
    }

    #[tokio::test]
    async fn incoming_session_is_registered() {
        let (ts, _cancel) = spawn_station();
        let router = InteractiveRouter::new(
            ts.maker(),
            ts.app_modes(),
            ts.sessions.clone(),
            String::new(),
            ts.my_id.clone(),
        );

        let (near, _far) = crate::protocol::transport::pair(4);
        router.route(incoming(Kind::Link), Arc::new(near));

        assert_eq!(ts.sessions.view().len(), 1);
        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot[0].record.origin, Origin::Link);
        assert_eq!(snapshot[0].record.user.to_string(), "VK2DOT");
    }

    #[tokio::test]
    async fn circuit_kind_registers_circuit_origin() {
        let (ts, _cancel) = spawn_station();
        let router = InteractiveRouter::new(
            ts.maker(),
            ts.app_modes(),
            ts.sessions.clone(),
            "Welcome\r".into(),
            ts.my_id.clone(),
        );

        let (near, _far) = crate::protocol::transport::pair(4);
        router.route(incoming(Kind::Circuit), Arc::new(near));

        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot[0].record.origin, Origin::Circuit);
    }
}
