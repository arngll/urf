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
        let neighbor = Neighbor { port: port.parse().unwrap(), passive: false, relaxed: false };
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
        named_nodes: Vec::new(),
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

fn rose_routes() -> Vec<urf::rose::wire::Route> {
    let route = |prefix: &str, neighbor, port: &str| urf::rose::wire::Route {
        prefix: prefix.parse().unwrap(),
        digits: urf::packet::wire::Bounded::new(4).unwrap(),
        neighbor: id(neighbor),
        port: port.parse().unwrap(),
    };
    vec![route("2080000000", "F6BVP-11", "f6bvp"), route("3020000000", "VE7APU-9", "vhf")]
}

fn rose_named_nodes() -> Vec<urf::rose::wire::NamedNode> {
    let named = |address: &str, ax25| urf::rose::wire::NamedNode {
        ax25: id(ax25),
        address: address.parse().unwrap(),
    };
    vec![
        named("2080175526", "F6BVP-10"),
        named("2080175520", "F6BVP-8"),
        named("3020123456", "VE7APU-9"),
        named("5050123456", "VK2DOT-2"),
    ]
}

fn rose_neighbors() -> Vec<urf::station::wire::NeighborStatus> {
    use urf::packetd::testing::neighbor_status;
    use urf::rose::wire::{NeighborState, Role};
    use urf::station::wire::NeighborStatus;
    let up = NeighborState {
        restarted: true,
        role: Role::Dte,
        restart_again_in: None,
        out_of_order_for: None,
        calls: 2,
    };
    let restarting = NeighborState { restarted: false, calls: 1, ..up };
    let minute = Some(Duration::from_secs(60));
    let failed = NeighborState { out_of_order_for: minute, calls: 0, ..restarting };
    let neighbor = |port: &str, address, state| NeighborStatus {
        rose: Some(state),
        ..neighbor_status(port.parse().unwrap(), id(address))
    };
    vec![
        neighbor("f6bvp", "F6BVP-11", up),
        neighbor("vhf", "KB1TAE-9", restarting),
        neighbor("vhf", "VE7APU-9", failed),
    ]
}

pub(crate) fn every_network() -> urf::packetd::Networks {
    use urf::ax25::wire::{Effective, NeighborLink};
    use urf::netrom::routing;
    use urf::packetd::testing::neighbor_link;
    let quality = routing::Quality::new(192).unwrap();
    let vhf = || "vhf".parse::<urf::port::Name>().unwrap();
    let mut networks = urf::packetd::Networks::from(routing::Tables {
        destinations: vec![routing::Destination {
            station: id("W1BKW-15"),
            aliases: vec![urf::netrom::Alias::parse("BKWNDE").unwrap()],
            neighbor: id("N1XP-15"),
            quality,
            word: routing::Word::Netrom { obsolescence: routing::Obsolescence::count(6).unwrap() },
            port: vhf(),
        }],
        neighbors: vec![routing::Neighbor {
            station: id("N1XP-15"),
            port: vhf(),
            quality,
            locked: false,
        }],
    });
    networks.routes.flexnet = flexnet_destinations();
    networks.routes.rose = rose_routes();
    networks.routes.rose_nodes = rose_named_nodes();
    networks.neighbors.extend(rose_neighbors());
    let effective = Effective {
        version: None,
        modulus: None,
        window: 7,
        n1: 256,
        paclen: 256,
        pid: 0xCE,
        compression: false,
    };
    networks.neighbor_links = vec![
        NeighborLink {
            effective: Some(effective),
            ..neighbor_link("inet".parse().unwrap(), id("N7LEM-8"), id("DB0FHN"))
        },
        neighbor_link(vhf(), id("N7LEM-8"), id("DB0ODW")),
    ];
    networks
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
            started: None,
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
