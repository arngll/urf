// SPDX-License-Identifier: ISC

#![allow(dead_code)] // Not all helpers are used by every test module.

use std::sync::Arc;

use jiff::Timestamp;
use tokio_util::sync::CancellationToken;

use urf::monitor::MonitorLog;
use urf::sessions::Sessions;
use urf::test_util::test_config;
use urf::types::station;

/// Create an in-memory MHeard store handle for tests.
pub(crate) fn make_mheard() -> urf::store::mheard::Handle {
    urf::store::mheard::Handle::open(std::path::Path::new(":memory:"), urf::store::mheard::KEEP)
        .expect("open test mheard")
}

/// Decomposed test station state.
///
/// Plain public fields for direct access in tests.  The packet is
/// [`Unattached`] — engine-backed operations fail honestly, exactly
/// as a backendless server behaves in production.
pub(crate) struct TestStation {
    /// Node's own callsign.
    pub my_id: station::Id,
    /// Node alias.
    pub my_alias: Option<urf::types::netrom::Alias>,
    /// Node configuration.
    pub config: Arc<urf::config::Config>,
    /// Monitor log ring buffer.
    pub monitor_log: MonitorLog,
    /// Timestamp when the station was started.
    pub started_at: Timestamp,
    /// Control-plane seam to the (absent) packetd.
    pub packet: Arc<urf::packetd::Protocol>,
    pub calls: Option<urf::station::call::Calls>,
    /// Session registry.
    pub sessions: Sessions,
    pub profiles: urf::store::profile::Handle,
    pub wp: urf::store::wp::Handle,
    pub hadr: urf::store::hadr::Handle,
    pub mheard: urf::store::mheard::Handle,
    pub messages: urf::store::message::Handle,
    pub identity: urf::identity::Local,
    pub auth: urf::auth::AuthService,
    pub monitor_tx: tokio::sync::broadcast::Sender<urf::monitor::MonitorFrame>,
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
    config: urf::config::Config,
) -> (TestStation, CancellationToken) {
    let config = Arc::new(config);
    let urf::store::Stores { profiles, wp, hadr, mheard, messages } =
        urf::store::open_stores(&config).expect("open test stores");
    let (monitor_tx, _) = tokio::sync::broadcast::channel(16);
    let identity: urf::identity::Local =
        urf::identity::Local::new(urf::identity::store::Handle::in_memory());
    let auth =
        urf::auth::AuthService::new(urf::auth::Config::from(config.as_ref()), identity.clone());
    let monitor_log = MonitorLog::new(urf::monitor::MONITOR_LOG_CAPACITY);

    let my_id = config.station.id;
    let my_alias = config.node_alias().cloned();

    let bundle = TestStation {
        my_id,
        my_alias,
        config,
        monitor_log,
        started_at: Timestamp::now(),
        packet: Arc::new(urf::test_util::Double::offering().protocol()),
        calls: None,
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
    /// Build a [`StationView`](crate::session::mode::StationView)
    /// from this test station.
    pub(crate) fn station_view(&self) -> crate::session::mode::StationView {
        crate::session::mode::StationView {
            my_id: self.my_id,
            my_alias: self.my_alias,
            config: Arc::clone(&self.config),
            monitor_log: self.monitor_log.clone(),
            started_at: self.started_at,
        }
    }

    /// Build [`Handles`](crate::session::mode::Handles)
    /// from this test station.
    pub(crate) fn handles(&self) -> crate::session::mode::Handles {
        crate::session::mode::Handles {
            packet: self.packet.clone(),
            sessions: self.sessions.clone(),
            monitor_tx: self.monitor_tx.clone(),
            capture: urf::monitor::Capture::default(),
            station: None,
            calls: self.calls.clone(),
        }
    }

    /// Build [`Stores`](urf::store::Stores) from this
    /// test station.
    pub(crate) fn store_handles(&self) -> urf::store::Stores {
        urf::store::Stores {
            messages: self.messages.clone(),
            profiles: self.profiles.clone(),
            wp: self.wp.clone(),
            hadr: self.hadr.clone(),
            mheard: self.mheard.clone(),
        }
    }

    /// Build a [`Maker`](crate::session::mode::Maker) from this
    /// test station.
    pub(crate) fn maker(&self) -> crate::session::mode::Maker {
        crate::session::mode::Maker::new(self.handles())
    }

    /// Assemble an [`AppModes`](crate::session::mode::AppModes)
    /// registry with no optional services configured — Node only,
    /// with no forward/chat/APRS handles and no BBS.
    pub(crate) fn app_modes(&self) -> Arc<crate::session::mode::AppModes> {
        let services = crate::wiring::ServiceHandles::default();
        Arc::new(crate::wiring::app_modes(
            &self.station_view(),
            &self.handles(),
            &self.store_handles(),
            &services,
            &self.auth,
        ))
    }
}
