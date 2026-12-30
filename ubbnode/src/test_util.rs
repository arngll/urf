// SPDX-License-Identifier: ISC

#![allow(dead_code)] // Not all helpers are used by every test module.

use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use tokio_util::sync::CancellationToken;

use crate::session::mode::convers::Entry;
use urf::circuit::IdleLimit;
pub(crate) use urf::circuit::testing::OnePacketEvery;
use urf::station::testing::id;
use urf_config::testing::config;
use urf_config::{ForwardRemoteConfig, MailConfig};

/// A test station, with public fields for tests to use directly.
pub(crate) struct TestStation {
    pub station: testkit::messagesd::TestStation,
    /// Node alias.
    pub my_alias: Option<urf::netrom::Alias>,
    /// The interface to packetd, which is a test double.
    pub packet: Arc<urf::packetd::Protocol>,
    pub monitor_tx: tokio::sync::broadcast::Sender<urf::monitor::wire::Event>,
    pub sessions: userd_client::sessions::Sessions,
}

impl std::ops::Deref for TestStation {
    type Target = testkit::messagesd::TestStation;

    fn deref(&self) -> &Self::Target {
        &self.station
    }
}

pub(crate) async fn within_an_hour<T>(running: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(3600), running).await.expect("the mode ends")
}

/// Create a [`TestStation`] with default test configuration.
///
/// The returned [`CancellationToken`] is for tasks that a test spawns
/// itself.  No background tasks are started here.
pub(crate) fn spawn_station() -> (TestStation, CancellationToken) {
    spawn_station_with_config(config())
}

pub(crate) fn w1aw() -> ForwardRemoteConfig {
    ForwardRemoteConfig {
        to_calls: vec![urf_mail::message::testing::recipient("W1AW")],
        ..ForwardRemoteConfig::new(urf::station::testing::id("W1AW"))
    }
}

pub(crate) fn mail_with_w1aw() -> MailConfig {
    MailConfig { forward_remotes: vec![w1aw()], ..MailConfig::default() }
}

pub(crate) fn config_with_w1aw() -> urf_config::Config {
    let mut config = config();
    config.services.get_or_insert_with(Default::default).bbs = Some(mail_with_w1aw());
    config
}

/// Create a [`TestStation`] from a custom configuration.
pub(crate) fn spawn_station_with_config(
    config: urf_config::Config,
) -> (TestStation, CancellationToken) {
    let (station, cancel) = testkit::messagesd::spawn_station_with_config(config);
    let (monitor_tx, _) = tokio::sync::broadcast::channel(16);
    let bundle = TestStation {
        my_alias: station.config.node_alias().cloned(),
        station,
        packet: Arc::new(urf::packetd::testing::Double::offering().protocol()),
        monitor_tx,
        sessions: userd::test_util::sessions(),
    };

    (bundle, cancel)
}

pub(crate) fn config_with_every_network() -> urf_config::Config {
    use urf::flexnet::wire::Neighbor;
    let mut flexnet = urf::flexnet::wire::Node::new(flexnet_addresses("N7LEM-8", "N7LEM-9"));
    for (address, port) in [("DB0FHN", "inet"), ("DB0ODW", "vhf")] {
        let neighbor = Neighbor { port: port.parse().unwrap(), passive: false };
        flexnet.add_neighbor(id(address), neighbor).unwrap();
    }
    let mut config = config();
    config.flexnet = Some(flexnet);
    config.netrom = Some(urf::packet::identity::Netrom { id: id("N7LEM-3"), routes: Vec::new() });
    config.rose = Some(urf::packet::identity::Rose {
        node: urf::rose::wire::Node {
            ax25: id("N7LEM"),
            address: "3100555123".parse().unwrap(),
            coverage: Vec::new(),
            far_ends: urf::rose::wire::FarEnds::default(),
        },
        routes: Vec::new(),
    });
    config
}

fn flexnet_addresses(lowest: &str, highest: &str) -> urf::flexnet::Addresses {
    let (lowest, highest) = (id(lowest), id(highest));
    let ssids = urf::station::SsidRange::new(lowest.ssid(), highest.ssid()).unwrap();
    urf::flexnet::Addresses { callsign: lowest.callsign(), ssids }
}

pub(crate) fn flexnet_destinations() -> Vec<urf::flexnet::wire::Destination> {
    use urf::flexnet::wire::Destination;
    let destination = |lowest, highest, cost, neighbor, port: &str| Destination {
        addresses: flexnet_addresses(lowest, highest),
        cost: std::num::NonZeroU32::new(cost).unwrap(),
        neighbor: id(neighbor),
        port: port.parse().unwrap(),
        held_down: false,
    };
    vec![
        destination("DB0FHN", "DB0FHN-15", 12, "DB0FHN", "inet"),
        destination("DB0RGB", "DB0RGB-9", 47, "DB0FHN", "inet"),
        Destination { held_down: true, ..destination("DB0XYZ-3", "DB0XYZ-3", 60, "DB0ODW", "vhf") },
    ]
}

pub(crate) fn opening(caller: &str, number: Option<u64>) -> userd_client::sessions::Opening {
    userd_client::sessions::Opening {
        number: number.and_then(userd_client::sessions::Number::new),
        caller: urf::station::testing::id(caller),
        protocol: urf::transport::Protocol::Telnet,
        service: "node".to_owned(),
        pid: None,
        since: jiff::Timestamp::constant(1_700_000_000, 0),
        remote: None,
        port: None,
        terminal: userd_client::sessions::Terminal::Holder,
    }
}

pub(crate) const FIVE_MINUTES: IdleLimit = IdleLimit::After(Duration::from_secs(300));

pub(crate) fn test_state() -> crate::session::State {
    state_limited_to(FIVE_MINUTES)
}

pub(crate) fn state_limited_to(idle_limit: IdleLimit) -> crate::session::State {
    let id = urf::station::testing::id("N7LEM");
    crate::session::State::new(
        id,
        crate::session::Proven::Nothing,
        id,
        userd::test_util::sessions(),
        idle_limit,
    )
}

impl TestStation {
    /// Build a [`StationView`](crate::session::mode::StationView)
    /// from this test station.
    pub(crate) fn station_view(&self) -> crate::session::mode::StationView {
        crate::session::mode::StationView {
            my_id: self.my_id,
            my_alias: self.my_alias,
            config: Arc::clone(&self.config),
        }
    }

    /// Build [`Handles`](crate::session::mode::Handles)
    /// from this test station.
    pub(crate) fn handles(&self) -> crate::session::mode::Handles {
        let own = std::collections::BTreeSet::new();
        let sources = crate::calls::sources(self.my_id, crate::calls::Transmit::Proved, &own);
        crate::session::mode::Handles {
            packet: self.packet.clone(),
            sessions: self.sessions.clone(),
            monitor_tx: self.monitor_tx.clone(),
            calls: crate::calls::Calls::new(self.my_id, sources, self.packet.clone(), None),
            mail: self.mail(),
        }
    }

    /// Build a [`Maker`](crate::session::mode::Maker) from this
    /// test station.
    pub(crate) fn maker(&self) -> crate::session::mode::Maker {
        crate::session::mode::Maker::new(self.handles())
    }

    pub(crate) fn mail(&self) -> crate::session::mode::MailHandles {
        crate::session::mode::MailHandles {
            clock: urf::time::Clock::fixed(Timestamp::constant(1_700_000_000, 0)),
            messages: self.messagesd.messages.clone(),
            profiles: self.users.profiles.clone(),
            forward: self.messagesd.forward(),
            auth: self.users.auth.clone(),
        }
    }

    /// Build an [`AppModes`](crate::session::mode::AppModes) registry with
    /// no optional services, which offers only the Node mode.
    pub(crate) fn app_modes(&self) -> Arc<crate::session::mode::AppModes> {
        self.app_modes_with(&crate::session::mode::ServiceHandles::default(), Entry::Node)
    }

    pub(crate) fn app_modes_with(
        &self,
        services: &crate::session::mode::ServiceHandles,
        convers: Entry,
    ) -> Arc<crate::session::mode::AppModes> {
        Arc::new(crate::wiring::app_modes(
            &self.station_view(),
            &self.handles(),
            &self.users,
            &self.messagesd,
            &self.mheard,
            services,
            convers,
        ))
    }
}
