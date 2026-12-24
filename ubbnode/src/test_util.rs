// SPDX-License-Identifier: ISC

#![allow(dead_code)] // Not all helpers are used by every test module.

use std::sync::Arc;

use jiff::Timestamp;
use tokio_util::sync::CancellationToken;

use urf::monitor::MonitorLog;
use urf::test_util::test_config;

/// A test station, with public fields for tests to use directly.
pub(crate) struct TestStation {
    pub station: messagesd::test_util::TestStation,
    /// Node alias.
    pub my_alias: Option<urf::types::netrom::Alias>,
    /// Monitor log ring buffer.
    pub monitor_log: MonitorLog,
    /// Timestamp when the station was started.
    pub started_at: Timestamp,
    /// The interface to packetd, which is a test double.
    pub packet: Arc<urf::packetd::Protocol>,
    pub calls: Option<urf::station::call::Calls>,
    pub monitor_tx: tokio::sync::broadcast::Sender<urf::wire::monitor::Event>,
}

impl std::ops::Deref for TestStation {
    type Target = messagesd::test_util::TestStation;

    fn deref(&self) -> &Self::Target {
        &self.station
    }
}

/// Create a [`TestStation`] with default test configuration.
///
/// The returned [`CancellationToken`] is for tasks that a test spawns
/// itself.  No background tasks are started here.
pub(crate) fn spawn_station() -> (TestStation, CancellationToken) {
    spawn_station_with_config(test_config())
}

/// Create a [`TestStation`] from a custom configuration.
pub(crate) fn spawn_station_with_config(
    config: urf::config::Config,
) -> (TestStation, CancellationToken) {
    let (station, cancel) = messagesd::test_util::spawn_station_with_config(config);
    let (monitor_tx, _) = tokio::sync::broadcast::channel(16);
    let bundle = TestStation {
        my_alias: station.config.node_alias().cloned(),
        station,
        monitor_log: MonitorLog::new(urf::monitor::MONITOR_LOG_CAPACITY),
        started_at: Timestamp::now(),
        packet: Arc::new(urf::test_util::Double::offering().protocol()),
        calls: None,
        monitor_tx,
    };

    (bundle, cancel)
}

pub(crate) fn opening(caller: &str, number: Option<u64>) -> userd_client::sessions::Opening {
    userd_client::sessions::Opening {
        number: number.and_then(userd_client::sessions::Number::new),
        caller: urf::types::station::testing::id(caller),
        protocol: urf::transport::Protocol::Telnet,
        service: "node".to_owned(),
        pid: None,
        since: jiff::Timestamp::constant(1_700_000_000, 0),
        remote: None,
        port: None,
        terminal: userd_client::sessions::Terminal::Holder,
    }
}

pub(crate) fn test_state() -> crate::session::State {
    let id = urf::types::station::testing::id("N7LEM");
    crate::session::State::new(id, crate::session::Proven::Nothing, id)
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
            sessions: None,
            monitor_tx: self.monitor_tx.clone(),
            capture: urf::monitor::Capture::default(),
            calls: self.calls.clone(),
        }
    }

    /// Build [`Stores`](urf::store::Stores) from this
    /// test station.
    pub(crate) fn store_handles(&self) -> urf::store::Stores {
        self.stores.clone()
    }

    /// Build a [`Maker`](crate::session::mode::Maker) from this
    /// test station.
    pub(crate) fn maker(&self) -> crate::session::mode::Maker {
        crate::session::mode::Maker::new(self.handles())
    }

    /// Build an [`AppModes`](crate::session::mode::AppModes) registry with
    /// no optional services, which offers only the Node mode.
    pub(crate) fn app_modes(&self) -> Arc<crate::session::mode::AppModes> {
        self.app_modes_with(&crate::session::mode::ServiceHandles::default())
    }

    pub(crate) fn app_modes_with(
        &self,
        services: &crate::session::mode::ServiceHandles,
    ) -> Arc<crate::session::mode::AppModes> {
        Arc::new(crate::wiring::app_modes(
            &self.station_view(),
            &self.handles(),
            &self.store_handles(),
            &self.messagesd,
            services,
            &self.auth,
        ))
    }
}
