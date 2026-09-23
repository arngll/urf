// SPDX-License-Identifier: MIT

//! Shared test helpers for the apps modules.
#![allow(dead_code)] // Not all helpers are used by every test module.

use std::sync::Arc;

use jiff::Timestamp;
use tokio_util::sync::CancellationToken;

use crate::core::monitor::MonitorLog;
use crate::core::sessions::Sessions;
use crate::core::transport::{Connector, Unattached};
use crate::test_util::test_config;
use crate::types::station;

/// Create an in-memory MHeard store handle for tests.
pub(crate) fn make_mheard() -> crate::store::mheard::Handle {
    crate::store::mheard::Handle::open(std::path::Path::new(":memory:"), crate::store::mheard::KEEP)
        .expect("open test mheard")
}

/// Leak a `station::Config` for test use (`&'static`).
fn leak_config(config: station::Config) -> &'static station::Config {
    Box::leak(Box::new(config))
}

/// Decomposed test station state.
///
/// Plain public fields for direct access in tests.  The connector is
/// [`Unattached`] — engine-backed operations fail honestly, exactly
/// as a backendless server behaves in production.
pub(crate) struct TestStation {
    /// Node's own callsign.
    pub my_id: station::Id,
    /// Node alias.
    pub my_alias: Option<crate::types::netrom::Alias>,
    /// Node configuration.
    pub config: &'static station::Config,
    /// Monitor log ring buffer.
    pub monitor_log: MonitorLog,
    /// Timestamp when the station was started.
    pub started_at: Timestamp,
    /// Control-plane seam to the (absent) protocol engine.
    pub connector: Arc<dyn Connector>,
    /// Session registry.
    pub sessions: Sessions,
    pub profiles: crate::store::profile::Handle,
    pub wp: crate::store::wp::Handle,
    pub hadr: crate::store::hadr::Handle,
    pub mheard: crate::store::mheard::Handle,
    pub messages: crate::store::message::Handle,
    pub identity: crate::identity::Local,
    pub auth: crate::apps::auth::AuthService,
    pub monitor_tx: tokio::sync::broadcast::Sender<crate::core::monitor::MonitorFrame>,
}

/// Create a [`TestStation`] with default test configuration.
///
/// The returned [`CancellationToken`] is for symmetry with service
/// tasks tests spawn themselves; no background tasks are started
/// here.
pub(crate) fn spawn_station() -> (TestStation, CancellationToken) {
    spawn_station_with_config(test_config())
}

/// Create a [`TestStation`] from a custom configuration.
pub(crate) fn spawn_station_with_config(
    config: station::Config,
) -> (TestStation, CancellationToken) {
    let config = leak_config(config);
    let crate::store::Stores { profiles, wp, hadr, mheard, messages } =
        crate::store::open_stores(config).expect("open test stores");
    let (monitor_tx, _) = tokio::sync::broadcast::channel(16);
    let identity: crate::identity::Local =
        crate::identity::Local::new(crate::identity::store::Handle::in_memory());
    let auth = crate::apps::auth::AuthService::new(
        crate::apps::auth::Config::from(config),
        identity.clone(),
    );
    let monitor_log = MonitorLog::new(crate::core::monitor::MONITOR_LOG_CAPACITY);

    let my_id = config.station.id.clone();
    let my_alias = config.node_alias().cloned();

    let bundle = TestStation {
        my_id,
        my_alias,
        config,
        monitor_log,
        started_at: Timestamp::now(),
        connector: Arc::new(Offering),
        sessions: Sessions::new(),
        profiles,
        wp,
        hadr,
        mheard,
        messages,
        identity,
        auth,
        monitor_tx,
    };

    (bundle, CancellationToken::new())
}

impl TestStation {
    /// Build a [`StationView`](crate::apps::session::mode::StationView)
    /// from this test station.
    pub(crate) fn station_view(&self) -> crate::apps::session::mode::StationView {
        crate::apps::session::mode::StationView {
            my_id: self.my_id.clone(),
            my_alias: self.my_alias.clone(),
            config: self.config,
            monitor_log: self.monitor_log.clone(),
            started_at: self.started_at,
        }
    }

    /// Build [`EngineHandles`](crate::apps::session::mode::EngineHandles)
    /// from this test station.
    pub(crate) fn engine_handles(&self) -> crate::apps::session::mode::EngineHandles {
        crate::apps::session::mode::EngineHandles {
            connector: self.connector.clone(),
            sessions: self.sessions.clone(),
            monitor_tx: self.monitor_tx.clone(),
            capture: crate::core::monitor::Capture::default(),
        }
    }

    /// Build [`StoreHandles`](crate::apps::StoreHandles) from this
    /// test station.
    pub(crate) fn store_handles(&self) -> crate::apps::StoreHandles {
        crate::apps::StoreHandles {
            messages: self.messages.clone(),
            profiles: self.profiles.clone(),
            wp: self.wp.clone(),
            hadr: self.hadr.clone(),
            mheard: self.mheard.clone(),
        }
    }

    /// Build a [`Maker`](crate::apps::session::mode::Maker) from this
    /// test station.
    pub(crate) fn maker(&self) -> crate::apps::session::mode::Maker {
        crate::apps::session::mode::Maker::new(self.station_view(), self.engine_handles())
    }

    /// Assemble an [`AppModes`](crate::apps::session::mode::AppModes)
    /// registry with no optional services configured — Node only,
    /// with no forward/chat/APRS handles and no BBS.
    pub(crate) fn app_modes(&self) -> Arc<crate::apps::session::mode::AppModes> {
        let services = crate::apps::ServiceHandles::default();
        Arc::new(crate::apps::app_modes(
            &self.station_view(),
            &self.engine_handles(),
            &self.store_handles(),
            &services,
            &self.auth,
        ))
    }
}

pub(crate) struct Offering;

#[async_trait::async_trait]
impl Connector for Offering {
    async fn connect(
        &self,
        endpoint: crate::core::transport::Endpoint,
    ) -> Result<crate::core::transport::Established, crate::core::transport::EngineError> {
        Unattached.connect(endpoint).await
    }

    async fn send_ui(
        &self,
        port: &str,
        src: station::Id,
        dst: station::Id,
        path: &[station::Id],
        payload: bytes::Bytes,
    ) -> Result<(), crate::core::transport::EngineError> {
        Unattached.send_ui(port, src, dst, path, payload).await
    }

    async fn send_arngll(
        &self,
        port: &str,
        src: crate::types::arngll::Address,
        dst: crate::types::arngll::Address,
        relay: Option<crate::types::arngll::Address>,
        ack: Option<bool>,
        payload: bytes::Bytes,
    ) -> Result<crate::core::transport::Sent, crate::core::transport::EngineError> {
        Unattached.send_arngll(port, src, dst, relay, ack, payload).await
    }

    fn ports(
        &self,
    ) -> std::collections::BTreeMap<crate::types::port::Num, crate::core::transport::Port> {
        ["vhf0", "vhf1", "udp0"]
            .into_iter()
            .enumerate()
            .map(|(at, name)| {
                let num = crate::types::port::Num::new(u16::try_from(at + 1).unwrap()).unwrap();
                (
                    num,
                    crate::core::transport::Port {
                        name: name.to_owned(),
                        num,
                        station: None,
                        modem: "test".to_owned(),
                        channel: name.to_owned(),
                    },
                )
            })
            .collect()
    }

    async fn routes(
        &self,
    ) -> Result<crate::types::netrom::routing::Tables, crate::core::transport::EngineError> {
        Unattached.routes().await
    }

    async fn status(
        &self,
    ) -> Result<crate::core::transport::Status, crate::core::transport::EngineError> {
        Unattached.status().await
    }

    fn listen(&self, router: Arc<dyn crate::core::session::Router>) {
        Unattached.listen(router);
    }
}

pub(crate) fn ports_named(
    ports: &[(u16, &str)],
) -> std::collections::BTreeMap<crate::types::port::Num, crate::core::transport::Port> {
    ports
        .iter()
        .map(|&(num, name)| {
            let num = crate::types::port::Num::new(num).expect("a port number");
            (
                num,
                crate::core::transport::Port {
                    num,
                    name: name.to_owned(),
                    station: None,
                    modem: "test".to_owned(),
                    channel: name.to_owned(),
                },
            )
        })
        .collect()
}

pub(crate) struct Answering(
    pub  tokio::sync::mpsc::Sender<(
        crate::core::transport::Endpoint,
        crate::protocol::transport::Circuit,
    )>,
);

#[async_trait::async_trait]
impl Connector for Answering {
    async fn connect(
        &self,
        endpoint: crate::core::transport::Endpoint,
    ) -> Result<crate::core::transport::Established, crate::core::transport::EngineError> {
        let (near, far) = crate::protocol::transport::pair(16);
        self.0.send((endpoint, far)).await.expect("the test holds the far end");
        Ok(crate::core::transport::Established {
            id: crate::core::transport::CircuitId(9),
            protocol: crate::core::transport::Protocol::Ax25,
            port: Some("vhf0".to_owned()),
            circuit: near,
        })
    }

    async fn send_ui(
        &self,
        port: &str,
        src: station::Id,
        dst: station::Id,
        path: &[station::Id],
        payload: bytes::Bytes,
    ) -> Result<(), crate::core::transport::EngineError> {
        Unattached.send_ui(port, src, dst, path, payload).await
    }

    async fn send_arngll(
        &self,
        port: &str,
        src: crate::types::arngll::Address,
        dst: crate::types::arngll::Address,
        relay: Option<crate::types::arngll::Address>,
        ack: Option<bool>,
        payload: bytes::Bytes,
    ) -> Result<crate::core::transport::Sent, crate::core::transport::EngineError> {
        Unattached.send_arngll(port, src, dst, relay, ack, payload).await
    }

    fn ports(
        &self,
    ) -> std::collections::BTreeMap<crate::types::port::Num, crate::core::transport::Port> {
        ports_named(&[(1, "vhf0"), (7, "hf0")])
    }

    async fn routes(
        &self,
    ) -> Result<crate::types::netrom::routing::Tables, crate::core::transport::EngineError> {
        Unattached.routes().await
    }

    async fn status(
        &self,
    ) -> Result<crate::core::transport::Status, crate::core::transport::EngineError> {
        Unattached.status().await
    }

    fn listen(&self, router: Arc<dyn crate::core::session::Router>) {
        Unattached.listen(router)
    }
}

pub(crate) struct Routing(pub crate::types::netrom::routing::Tables);

#[async_trait::async_trait]
impl Connector for Routing {
    async fn connect(
        &self,
        endpoint: crate::core::transport::Endpoint,
    ) -> Result<crate::core::transport::Established, crate::core::transport::EngineError> {
        Unattached.connect(endpoint).await
    }

    async fn send_ui(
        &self,
        port: &str,
        src: station::Id,
        dst: station::Id,
        path: &[station::Id],
        payload: bytes::Bytes,
    ) -> Result<(), crate::core::transport::EngineError> {
        Unattached.send_ui(port, src, dst, path, payload).await
    }

    async fn send_arngll(
        &self,
        port: &str,
        src: crate::types::arngll::Address,
        dst: crate::types::arngll::Address,
        relay: Option<crate::types::arngll::Address>,
        ack: Option<bool>,
        payload: bytes::Bytes,
    ) -> Result<crate::core::transport::Sent, crate::core::transport::EngineError> {
        Unattached.send_arngll(port, src, dst, relay, ack, payload).await
    }

    fn ports(
        &self,
    ) -> std::collections::BTreeMap<crate::types::port::Num, crate::core::transport::Port> {
        ports_named(&[(1, "vhf0"), (2, "vhf1"), (3, "udp0")])
    }

    async fn routes(
        &self,
    ) -> Result<crate::types::netrom::routing::Tables, crate::core::transport::EngineError> {
        Ok(self.0.clone())
    }

    async fn status(
        &self,
    ) -> Result<crate::core::transport::Status, crate::core::transport::EngineError> {
        Unattached.status().await
    }

    fn listen(&self, router: Arc<dyn crate::core::session::Router>) {
        Unattached.listen(router);
    }
}
