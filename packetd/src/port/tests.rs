// SPDX-License-Identifier: ISC

use super::*;
use protocol::ax25::state::Mod8Window;
use protocol::paclen::Tally;
use std::collections::BTreeMap;

use urf::arngll::testing::ham;
use urf::packet::link::{Framing, Loss, Medium, Modulation, Port};
use urf::station;
use urf::station::testing::id;
use urf::station::{Ssid, SsidRange};
use urf_protocol::ax25::Pid;

fn range(floor: u16, ceiling: u16) -> Range {
    Range::new(NonZeroU16::new(floor).unwrap(), NonZeroU16::new(ceiling).unwrap()).unwrap()
}

impl std::ops::Deref for Leaving {
    type Target = Bytes;

    fn deref(&self) -> &Bytes {
        &self.frame
    }
}

impl Leaving {
    pub(crate) fn for_tests(frame: &'static [u8]) -> Self {
        let frame = Bytes::from_static(frame);
        Self { frame, modulus: None, mode: None, link: None, waits: Waits::AsLongAsItTakes }
    }
}

impl Neighbor {
    pub(crate) fn sent_to_in(mode: Mode) -> Self {
        Self {
            via: Path::DIRECT,
            mode: Some(mode),
            max_calls: None,
            options: NeighborOptions::default(),
        }
    }
}

impl Mac {
    /// A Mac on modem `tw`, channel `2m`, at 1200 baud with a 600 s
    /// kill timeout and v2.0 defaults, for tests; what a test varies
    /// it sets with the `with_` methods.
    pub(crate) fn for_tests(
        name: &str,
        local_id: station::Id,
        tx: crossbeam_channel::Sender<crate::port::Leaving>,
    ) -> Self {
        Self {
            name: crate::port::name(name),
            modem: "tw".into(),
            channel: "2m".into(),
            answers: crate::sync::RwLock::new(Answers {
                address: Some(local_id),
                layer3: [(Owner::Netrom, local_id)].into(),
                ..Answers::default()
            }),
            switch: None,
            bound: Vec::new(),
            digipeat: Digipeat::On,
            digipeat_n_n: Vec::new(),
            digipeat_preempt: None,
            repeated: crate::dupe::Repeated::new(),
            default_params: NegotiatedParams::v2_0_defaults(),
            paclen: NonZeroU16::new(256).unwrap().into(),
            counts: crate::sync::Mutex::default(),
            medium: crate::config::Medium::Radio(urf::packet::link::Mode {
                modulation: urf::packet::link::Modulation::Afsk1200,
                framing: urf::packet::link::Framing::Hdlc,
            }),
            modem_up: watch::channel(true).1,
            modem_lists: crate::sync::RwLock::new(Vec::new()),
            announced: crate::sync::Mutex::default(),
            neighbors: crate::sync::RwLock::new(Neighbors::default()),
            heard: crate::sync::Mutex::default(),
            kill_timeout: Some(Duration::from_secs(600)),
            frame_lifetime: None,
            versions: Versions::default(),
            tx,
            busy: watch::Sender::default(),
            from_masters: crossbeam_channel::unbounded(),
            beacons: crate::beacon::Beacons::new(&PortArngll::default(), Instant::now()),
            arngll: PortArngll::default(),
            dama_slave: None,
            long_info_fields: false,
            find_flexnet_neighbors: false,
            security: None,
        }
    }

    pub(crate) fn arngll_frame(
        &self,
        info: &protocol::arngll::FrameInfo,
        payload: &[u8],
    ) -> Result<bytes::Bytes, crate::security::NotSent> {
        self.arngll_from_us(info, payload)?.send(|frame| frame)
    }

    pub(crate) fn station_for_tests(
        name: &str,
        call: &str,
        tx: crossbeam_channel::Sender<crate::port::Leaving>,
    ) -> Self {
        Self::for_tests(name, id(call), tx).with_hamaddrs(&[ham(call)])
    }

    pub(crate) fn carrying(mut self, protocol: u32) -> Self {
        self.arngll.protocol = protocol;
        self
    }

    pub(crate) fn with_hamaddrs(self, hamaddrs: &[HamAddr]) -> Self {
        self.answer(Answers { hamaddr: hamaddrs.first().copied(), ..self.answering() });
        self
    }

    pub(crate) fn also_runs(&self, owner: Owner) {
        let mut answers = self.answering();
        let address = answers.address.expect("the port's address");
        answers.layer3.insert(owner, address);
        self.answer(answers);
    }

    pub(crate) fn stops_running(&self, owner: Owner) {
        let mut answers = self.answering();
        answers.layer3.remove(&owner);
        self.answer(answers);
    }

    pub(crate) fn configured_as(
        config: &PortConfig,
        id: station::Id,
        hamaddr: HamAddr,
        peer_versions: BTreeMap<station::Id, protocol::ax25::Version>,
        tx: crossbeam_channel::Sender<crate::port::Leaving>,
    ) -> std::io::Result<Self> {
        let versions = Versions { peers: peer_versions, ..Versions::default() };
        let mac = Self::from_config(config, versions, watch::channel(true).1, tx)?;
        mac.answer(Answers {
            address: Some(id),
            layer3: [(Owner::Netrom, id)].into(),
            hamaddr: Some(hamaddr),
            ..Answers::default()
        });
        Ok(mac)
    }

    pub(crate) fn with_modem(mut self, up: watch::Receiver<bool>) -> Self {
        self.modem_up = up;
        self
    }

    pub(crate) fn with_medium(mut self, medium: crate::config::Medium) -> Self {
        self.medium = medium;
        self
    }

    pub(crate) fn with_long_info_fields(mut self) -> Self {
        self.long_info_fields = true;
        self
    }

    pub(crate) fn finding_flexnet_neighbors(mut self) -> Self {
        self.find_flexnet_neighbors = true;
        self
    }

    pub(crate) fn with_frame_lifetime(mut self, lifetime: Duration) -> Self {
        self.frame_lifetime = Some(lifetime);
        self
    }

    pub(crate) fn with_digipeat(self, ids: Vec<station::Id>) -> Self {
        self.answer(Answers { digipeat: ids, ..self.answering() });
        self
    }

    pub(crate) fn with_switch(mut self, name: &str) -> Self {
        self.switch = Some(name.into());
        self
    }

    pub(crate) fn with_bound(mut self, stations: &[protocol::hops::Hop]) -> Self {
        self.bound = stations.to_vec();
        self
    }

    pub(crate) fn with_security(mut self, security: crate::config::ArngllSecurity) -> Self {
        self.security = Some(crate::security::Port::start(security).unwrap());
        self
    }

    pub(crate) fn with_digipeating(mut self, digipeat: Digipeat) -> Self {
        self.digipeat = digipeat;
        self
    }

    pub(crate) fn with_preempt(
        mut self,
        preempt: Option<protocol::ax25::preempt::Preempt>,
    ) -> Self {
        self.digipeat_preempt = preempt;
        self
    }

    pub(crate) fn with_n_n(mut self, aliases: Vec<protocol::ax25::n_n::Alias>) -> Self {
        self.digipeat_n_n = aliases;
        self
    }

    pub(crate) fn with_params(mut self, params: NegotiatedParams) -> Self {
        self.default_params = params;
        self.paclen = params.max_info_len().into();
        self
    }

    pub(crate) fn with_largest_arngll_packet(mut self, octets: u16) -> Self {
        self.arngll.largest_packet = NonZeroU16::new(octets).unwrap();
        self
    }

    pub(crate) fn with_paclen(mut self, paclen: u16) -> Self {
        self.paclen = NonZeroU16::new(paclen).unwrap().into();
        self
    }

    pub(crate) fn with_paclen_range(mut self, floor: u16, ceiling: u16) -> Self {
        self.paclen = range(floor, ceiling);
        self
    }

    pub(crate) fn with_kill_timeout(mut self, kill_timeout: Option<Duration>) -> Self {
        self.kill_timeout = kill_timeout;
        self
    }

    pub(crate) fn with_peer_versions(
        mut self,
        peer_versions: BTreeMap<station::Id, protocol::ax25::Version>,
    ) -> Self {
        self.versions.peers = peer_versions;
        self
    }

    pub(crate) fn with_flexnet_neighbors_version(mut self, version: Version) -> Self {
        self.versions.flexnet_neighbors = Some(version);
        self
    }

    /// The same Mac, doing ARNGLL as `arngll` says (for tests).
    pub(crate) fn with_dama_slave(mut self) -> Self {
        self.dama_slave = Some(DamaSlave { master_silence: Duration::from_secs(180) });
        self
    }
}

#[test]
fn port_id_btree_key() {
    let mut map = BTreeMap::new();
    map.insert(num(1), "vhf");
    map.insert(num(2), "uhf");
    assert_eq!(map[&num(1)], "vhf");
    assert_eq!(map[&num(2)], "uhf");
}

// -- Mac::from_config --

#[test]
fn a_port_from_config_passes_the_n_n_aliases_it_names() {
    use protocol::ax25::n_n::{Alias, Kind};
    let aliases = vec![
        Alias::new("WIDE", 2, Kind::Trace).unwrap(),
        Alias::new("TEMP", 2, Kind::Flood).unwrap(),
    ];
    let mut config = PortConfig::for_tests("vhf");
    config.digipeat_n_n.clone_from(&aliases);
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac = Mac::configured_as(&config, id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
    assert_eq!(mac.digipeat_n_n(), aliases);
}

#[test]
fn mac_from_config_derives_fields() {
    let config = PortConfig::for_tests("vhf");
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac = Mac::configured_as(&config, id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
    assert_eq!(mac.name(), "vhf");
    assert_eq!(mac.baud_rate(None).get(), 1200);
}

// -- port::Mac --

fn test_mac() -> (Mac, crossbeam_channel::Receiver<crate::port::Leaving>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mac = Mac::for_tests("vhf", id("VK3XX-1"), tx)
        .with_hamaddrs(&[ham("VK3XX")])
        .with_digipeat(vec![id("RELAY")])
        .with_params(NegotiatedParams::from(protocol::ax25::state::Configured {
            window_size: Mod8Window::new(7).unwrap(),
            ..Default::default()
        }));
    (mac, rx)
}

#[test]
fn mac_accessors() {
    let (mac, _rx) = test_mac();
    assert_eq!(mac.name(), "vhf");
    assert_eq!(mac.local_id(), Some(id("VK3XX-1")));
    assert_eq!(mac.hamaddrs(), vec![ham("VK3XX")]);
    assert_eq!(mac.digipeat_ids(), vec![id("RELAY")]);
    assert_eq!(mac.baud_rate(None).get(), 1200);
    assert_eq!(mac.kill_timeout(), Some(Duration::from_secs(600)));
    assert_eq!(mac.version_of(id("N7LEM")), Version::Auto);
}

#[test]
fn mac_transmit_sends_on_channel() {
    let (mac, rx) = test_mac();
    mac.transmit(Leaving::for_tests(b"test-frame"));
    assert_eq!(rx.try_recv().expect("the frame").frame, b"test-frame"[..]);
}

#[test]
fn mac_transmit_full_channel_does_not_panic() {
    let (tx, _rx) = crossbeam_channel::bounded(0); // zero-capacity
    let mac = Mac::for_tests("full", id("VK3XX"), tx)
        .with_params(NegotiatedParams::from(protocol::ax25::state::Configured {
            window_size: Mod8Window::new(7).unwrap(),
            ..Default::default()
        }))
        .with_kill_timeout(None);
    // Should log a warning, not panic.
    mac.transmit(Leaving::for_tests(b"dropped"));
}

const fn mode(modulation: Modulation, framing: Framing) -> Mode {
    Mode { modulation, framing }
}

#[test]
fn a_frame_goes_in_the_mode_given_else_its_neighbor_s_else_the_port_s() {
    let (mac, _rx) = test_mac();
    let default = mode(Modulation::Afsk1200, Framing::Hdlc);
    let neighbor = mode(Modulation::Afsk1200, Framing::Il2pc);
    let given = mode(Modulation::G3ruh9600, Framing::Fx25);
    mac.neighbors_are(BTreeMap::from([(id("N7LEM"), Neighbor::sent_to_in(neighbor))]));
    for (next, given, expected) in [
        (Some(id("N7LEM")), Some(given), given),
        (Some(id("N7LEM")), None, neighbor),
        (Some(id("N7LEM-1")), None, default),
        (None, None, default),
        (None, Some(given), given),
    ] {
        assert_eq!(mac.mode_to(next, given), Some(expected));
    }
    mac.neighbors_are(BTreeMap::new());
    assert_eq!(mac.mode_to(Some(id("N7LEM")), None), Some(default));
}

fn up_to_7(neighbor: &str) -> (station::Id, Addresses) {
    let neighbor = id(neighbor);
    let ssids = SsidRange::new(neighbor.ssid(), Ssid::S7).expect("the lowest first");
    (neighbor, Addresses { callsign: neighbor.callsign(), ssids })
}

#[test]
fn an_address_in_a_flexnet_neighbors_range_is_the_neighbor_unless_it_is_configured_itself() {
    let (mac, _rx) = test_mac();
    let default = mode(Modulation::Afsk1200, Framing::Hdlc);
    let il2p = mode(Modulation::Afsk1200, Framing::Il2p);
    let fx25 = mode(Modulation::Afsk1200, Framing::Fx25);
    let segments = ax25::wire::Workaround::SegmentUnnegotiated;
    let options = NeighborOptions { link: [segments].into(), ..NeighborOptions::default() };
    let relayed = Path::new(vec![id("RELAY")]).expect("a path");
    let n7lem = Neighbor { via: relayed.clone(), options, ..Neighbor::sent_to_in(il2p) };
    mac.neighbors_are(BTreeMap::from([
        (id("N7LEM-1"), n7lem),
        (id("N7LEM-5"), Neighbor::sent_to_in(fx25)),
    ]));
    let known = |call: &str| {
        let call = id(call);
        (mac.mode_to(Some(call), None), mac.neighbor_has(call, segments), mac.path_to(call))
    };
    let stranger = (Some(default), false, Path::DIRECT);
    assert_eq!(known("N7LEM-4"), stranger, "its range is not known yet");

    mac.flexnet_ranges_are(BTreeMap::from([up_to_7("N7LEM-1")]));
    let n7lem = (Some(il2p), true, relayed);
    assert_eq!(known("N7LEM-1"), n7lem);
    assert_eq!(known("N7LEM-4"), n7lem);
    assert_eq!(known("N7LEM-7"), n7lem);
    assert_eq!(known("N7LEM-5"), (Some(fx25), false, Path::DIRECT));
    for outside in ["N7LEM", "N7LEM-8", "VK2DOT-4"] {
        assert_eq!(known(outside), stranger, "{outside}");
    }

    mac.flexnet_ranges_are(BTreeMap::new());
    assert_eq!(known("N7LEM-4"), stranger);
    assert_eq!(known("N7LEM-1"), n7lem);
}

#[test]
fn a_station_is_the_neighbor_of_its_exact_address_or_else_the_one_whose_range_holds_it() {
    let (mac, _rx) = test_mac();
    let hdlc = mode(Modulation::Afsk1200, Framing::Hdlc);
    mac.neighbors_are(BTreeMap::from([(id("N7LEM-3"), Neighbor::sent_to_in(hdlc))]));
    mac.flexnet_ranges_are(BTreeMap::from([up_to_7("N7LEM-1"), up_to_7("N7LEM-5")]));
    let neighbor_of = |call: &str| mac.neighbor_of(id(call));
    assert_eq!(neighbor_of("N7LEM-1"), Some(id("N7LEM-1")));
    assert_eq!(neighbor_of("N7LEM-2"), Some(id("N7LEM-1")));
    assert_eq!(neighbor_of("N7LEM-3"), Some(id("N7LEM-3")));
    assert_eq!(neighbor_of("N7LEM-5"), Some(id("N7LEM-5")));
    assert_eq!(neighbor_of("N7LEM-8"), None);
}

#[test]
fn an_address_in_a_flexnet_neighbors_range_speaks_their_version_unless_peers_names_it() {
    let (mac, _rx) = test_mac();
    let peers = BTreeMap::from([(id("N7LEM-5"), Version::V22), (id("VK2DOT"), Version::V20Plus)]);
    let mac = mac.with_flexnet_neighbors_version(Version::V20).with_peer_versions(peers);
    let hdlc = mode(Modulation::Afsk1200, Framing::Hdlc);
    mac.neighbors_are(BTreeMap::from([
        (id("N7LEM-4"), Neighbor::sent_to_in(hdlc)),
        (id("G8BPQ"), Neighbor::sent_to_in(hdlc)),
    ]));
    let version_of = |call: &str| mac.version_of(id(call));
    assert_eq!(version_of("N7LEM-1"), Version::Auto, "it is not a FlexNet neighbor yet");

    mac.flexnet_ranges_are(BTreeMap::from([up_to_7("N7LEM-1")]));
    assert_eq!(version_of("N7LEM-1"), Version::V20);
    assert_eq!(version_of("N7LEM-4"), Version::V20);
    assert_eq!(version_of("N7LEM-7"), Version::V20);
    assert_eq!(version_of("N7LEM-5"), Version::V22);
    assert_eq!(version_of("VK2DOT"), Version::V20Plus);
    assert_eq!(version_of("G8BPQ"), Version::Auto);
    assert_eq!(version_of("N7LEM"), Version::Auto);
    assert_eq!(version_of("N7LEM-8"), Version::Auto);

    mac.flexnet_ranges_are(BTreeMap::new());
    assert_eq!(version_of("N7LEM-1"), Version::Auto);
}

#[test]
fn a_version_is_named_by_peers_or_for_flexnet_neighbors_and_for_no_other_station() {
    let named_in = |mac: &Mac, call: &str| mac.named_version_of(id(call));
    let (mac, _rx) = test_mac();
    let mac = mac.with_peer_versions(BTreeMap::from([(id("VK2DOT"), Version::Auto)]));
    mac.flexnet_ranges_are(BTreeMap::from([up_to_7("N7LEM-1")]));
    assert_eq!(named_in(&mac, "VK2DOT"), Some(Version::Auto));
    assert_eq!(named_in(&mac, "G8BPQ"), None);
    assert_eq!(named_in(&mac, "N7LEM-1"), None, "the flexnet block gives no version");

    let mac = mac.with_flexnet_neighbors_version(Version::Auto);
    assert_eq!(named_in(&mac, "N7LEM-1"), Some(Version::Auto));
    assert_eq!(named_in(&mac, "G8BPQ"), None);
}

#[test]
fn a_flexnet_neighbor_speaks_what_any_station_does_when_no_version_is_given_for_them() {
    let (mac, _rx) = test_mac();
    mac.flexnet_ranges_are(BTreeMap::from([up_to_7("N7LEM-1")]));
    assert_eq!(mac.version_of(id("N7LEM-1")), Version::Auto);
    assert_eq!(mac.version_of(id("N7LEM-4")), Version::Auto);
}

#[test]
fn a_link_s_bit_rate_is_its_mode_s_and_not_its_port_s() {
    let (mac, _rx) = test_mac();
    let g3ruh = mode(Modulation::G3ruh9600, Framing::Il2p);
    let link = mac.link(Some(g3ruh));
    assert_eq!((link.medium, link.bit_rate), (Medium::Radio(Some(g3ruh)), 9600));
    let default = mode(Modulation::Afsk1200, Framing::Hdlc);
    let link = mac.link(None);
    assert_eq!((link.medium, link.bit_rate), (Medium::Radio(Some(default)), 1200));
}

#[test]
fn a_links_paclen_is_the_ports_or_what_its_framing_is_sure_to_carry_through_its_digipeaters() {
    let paclen_in = |of_port: u16, framing, digipeaters| {
        let (mac, _rx) = test_mac();
        let mode = mode(Modulation::Afsk1200, framing);
        mac.with_paclen(of_port).paclen_in(Some(mode), digipeaters).ceiling().get()
    };
    assert_eq!(paclen_in(256, Framing::Hdlc, 8), 256);
    assert_eq!(paclen_in(256, Framing::Il2p, 1), 256);
    assert_eq!(paclen_in(256, Framing::Fx25, 0), 178);
    assert_eq!(paclen_in(256, Framing::Fx25, 1), 171);
    assert_eq!(paclen_in(160, Framing::Fx25, 0), 160);
    assert_eq!(paclen_in(160, Framing::Fx25, 2), 160);
    assert_eq!(paclen_in(160, Framing::Fx25, 3), 157);
    assert_eq!(paclen_in(256, Framing::Ieee802154, 1), 101);
}

#[test]
fn a_link_on_a_wire_has_the_ports_paclen_however_many_digipeaters_it_goes_through() {
    let (mac, _rx) = test_mac();
    assert_eq!(mac.with_paclen(160).paclen_in(None, 8).ceiling().get(), 160);
}

#[test]
fn a_link_has_its_ports_floor_held_to_what_its_framing_is_sure_to_carry() {
    let fx25_through = |digipeaters, floor| {
        let (mac, _rx) = test_mac();
        let mode = mode(Modulation::Afsk1200, Framing::Fx25);
        mac.with_paclen_range(floor, 256).paclen_in(Some(mode), digipeaters)
    };
    assert_eq!(fx25_through(1, 64), range(64, 171));
    assert_eq!(fx25_through(1, 200), range(171, 171));
}

#[test]
fn a_new_link_starts_at_the_size_that_fits_what_the_ports_links_have_lost() {
    let (mac, _rx) = test_mac();
    let mac = mac.with_paclen_range(64, 256);
    let fx25 = mode(Modulation::Afsk1200, Framing::Fx25);
    assert_eq!(mac.starting_size(None, 0).get(), 256);
    assert_eq!(mac.starting_size(Some(fx25), 0).get(), 178);
    mac.tally(Tally { frames: 4, data: 1000, lost: 1 }, 20);
    assert_eq!(mac.starting_size(None, 0).get(), 128);
    assert_eq!(mac.starting_size(None, 2).get(), 160);
    let (mac, _rx) = test_mac();
    let mac = mac.with_paclen(160);
    mac.tally(Tally { frames: 1, data: 480, lost: 5 }, 20);
    assert_eq!(mac.starting_size(None, 0).get(), 160);
}

#[test]
fn a_port_gives_what_its_links_have_lost_and_the_size_a_new_link_starts_at() {
    let (mac, _rx) = test_mac();
    let mac = mac.with_paclen_range(64, 256);
    let octets = |n| NonZeroU16::new(n).unwrap();
    assert_eq!(mac.loss_and_starting_size(), (None, octets(256)));
    mac.tally(Tally { frames: 1, data: 980, lost: 0 }, 20);
    assert_eq!(mac.loss_and_starting_size(), (Loss::new(0.0), octets(256)));
    mac.tally(Tally { frames: 1, data: 980, lost: 2 }, 20);
    assert_eq!(mac.loss_and_starting_size(), (Loss::new(0.001), octets(128)));
}

#[test]
fn a_loss_counted_while_a_port_hears_from_its_modem_is_not_a_change_of_the_port() {
    let (mac, _rx) = test_mac();
    let mac = mac.with_paclen_range(64, 256);
    let lost = Tally { frames: 1, data: 980, lost: 1 };
    assert_eq!(mac.changing(|mac| mac.tally(lost, 20)), None);
}

#[test]
fn a_port_offers_its_default_first_and_what_its_modem_lists_and_says_when_that_changes() {
    let (mac, _rx) = test_mac();
    let default = mode(Modulation::Afsk1200, Framing::Hdlc);
    let il2p = mode(Modulation::Afsk1200, Framing::Il2p);
    let offering = |modes: &[Mode]| Port {
        name: crate::port::name("vhf"),
        offers: Offers::Radio { default: Some(default), modes: modes.to_vec() },
        bit_rate: 1200,
        largest_frame: 256,
        largest_arngll_packet: NonZeroU16::new(256).unwrap(),
        paclen: NonZeroU16::new(256).unwrap(),
        arngll_protocol: urf::arngll::Protocol::new(1),
        loss: None,
        occupancy: None,
        effective_packet_size: None,
    };
    assert_eq!(mac.described(), offering(&[default]));
    assert_eq!(mac.listed(vec![default]), None);
    assert_eq!(mac.listed(vec![il2p, default]), Some(offering(&[default, il2p])));
    assert_eq!(mac.listed(vec![il2p]), None);
    assert_eq!(mac.described(), offering(&[default, il2p]));
    assert_eq!(mac.listed(vec![]), Some(offering(&[default])));
}

#[test]
fn a_port_with_long_info_fields_takes_260_octets_from_every_station_on_it() {
    let least = |long_info_fields| {
        let config = PortConfig { long_info_fields, ..PortConfig::for_tests("vhf") };
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mac =
            Mac::configured_as(&config, id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
        mac.least_receive_limit(id("N7LEM"))
    };
    assert_eq!([true, false].map(least), [260, 256]);
}

#[test]
fn a_wire_offers_no_mode_whatever_its_modem_lists() {
    let medium = crate::config::Medium::Wire { rate: NonZeroU32::new(64000).unwrap() };
    let config = PortConfig { medium, ..PortConfig::for_tests("axip") };
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac = Mac::configured_as(&config, id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
    assert_eq!(mac.listed(vec![mode(Modulation::Afsk1200, Framing::Hdlc)]), None);
    assert_eq!((mac.described().offers, mac.described().bit_rate), (Offers::Wire, 64000));
}

fn sizes_described(framing: Framing, max_frame_size: u16, paclen: u16) -> (u32, u16) {
    let ax25 = crate::config::Ax25Params {
        link: protocol::ax25::state::Configured {
            max_info_len: NonZeroU16::new(max_frame_size).unwrap(),
            ..Default::default()
        },
        paclen: NonZeroU16::new(paclen).unwrap().into(),
        ..crate::config::Ax25Params::default()
    };
    let modulation =
        if framing == Framing::Ieee802154 { Modulation::Oqpsk } else { Modulation::Afsk1200 };
    let medium = crate::config::Medium::Radio(mode(modulation, framing));
    let config = PortConfig { ax25, medium, ..PortConfig::for_tests("vhf") };
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac = Mac::configured_as(&config, id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
    let port = mac.described();
    (port.largest_frame, port.paclen.get())
}

#[test]
fn an_fx25_port_is_described_with_its_own_sizes() {
    assert_eq!(sizes_described(Framing::Fx25, 256, 178), (256, 178));
}

#[test]
fn an_il2p_port_is_described_with_the_most_its_ax25_frames_carry() {
    assert_eq!(sizes_described(Framing::Il2p, 1006, 1006), (1006, 1006));
}

#[test]
fn an_802_15_4_port_is_described_with_the_most_its_ax25_frames_carry() {
    assert_eq!(sizes_described(Framing::Ieee802154, 108, 108), (108, 108));
}

#[test]
fn a_ports_largest_arngll_packet_is_the_same_whatever_framing_its_default_mode_has() {
    let largest = |modulation, framing| {
        let (mac, _rx) = test_mac();
        let port = mac.with_medium(crate::config::Medium::Radio(mode(modulation, framing)));
        (port.described().largest_frame, port.described().largest_arngll_packet.get())
    };
    assert_eq!(largest(Modulation::Afsk1200, Framing::Hdlc), (256, 256));
    assert_eq!(largest(Modulation::Afsk1200, Framing::Fx25), (256, 256));
    assert_eq!(largest(Modulation::Afsk1200, Framing::Il2p), (256, 256));
    assert_eq!(largest(Modulation::Afsk1200, Framing::Il2pc), (256, 256));
    assert_eq!(largest(Modulation::Oqpsk, Framing::Ieee802154), (108, 256));
}

#[test]
fn an_mtu_that_bounds_only_the_arngll_packets_of_an_802_15_4_port_is_a_change_of_the_port() {
    let (mac, _rx) = test_mac();
    let mac =
        mac.with_medium(crate::config::Medium::Radio(mode(Modulation::Oqpsk, Framing::Ieee802154)));
    let (info, says) = beacon_from("N7LEM", Some(200));
    let changed = mac.hear_beacon(&info, &says, Instant::now()).unwrap();
    assert_eq!((changed.largest_frame, changed.largest_arngll_packet.get()), (108, 172));
}

#[test]
fn a_link_in_il2p_is_described_with_the_most_an_ax25_frame_carries_in_it() {
    let (mac, _rx) = test_mac();
    let mac = mac.with_params(NegotiatedParams::from(protocol::ax25::state::Configured {
        max_info_len: NonZeroU16::new(2000).unwrap(),
        ..Default::default()
    }));
    assert_eq!(mac.link(Some(mode(Modulation::Afsk1200, Framing::Il2p))).largest_frame, 1006);
    assert_eq!(mac.link(None).largest_frame, 2000);
}

fn beacon_from(call: &str, mtu: Option<u16>) -> (protocol::arngll::FrameInfo, Vec<u8>) {
    use protocol::arngll::beacon::{Beacon, Param, PhyMtu};
    let params = mtu.map(|mtu| Param::PhyMtu(PhyMtu::new(mtu).unwrap())).into_iter().collect();
    let says = Beacon { protocol: 1, params, nonce: None }.encode();
    let info = protocol::arngll::FrameInfo::data(HamAddr::BROADCAST, ham(call), None)
        .as_type(protocol::arngll::FrameType::Beacon);
    (info, says)
}

fn port_with(arngll: PortArngll) -> Mac {
    let config = PortConfig { arngll, ..PortConfig::for_tests("vhf") };
    let (tx, _rx) = crossbeam_channel::unbounded();
    Mac::configured_as(&config, id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap()
}

#[test]
fn a_smaller_mtu_announced_leaves_room_for_the_header_and_a_larger_one_changes_nothing() {
    let mac = port_with(PortArngll::default());
    let now = Instant::now();
    let sizes = |port: Port| (port.largest_frame, port.largest_arngll_packet.get());
    let hears = |mtu: Option<u16>| {
        let (info, says) = beacon_from("N7LEM", mtu);
        mac.hear_beacon(&info, &says, now).map(sizes)
    };
    assert_eq!(hears(Some(1500)), None);
    assert_eq!(hears(Some(200)), Some((172, 172)));
    assert_eq!(hears(Some(200)), None);
    assert_eq!(hears(Some(127)), Some((99, 99)));
    assert_eq!(hears(None), Some((256, 256)));
    assert_eq!(hears(Some(200)), Some((172, 172)));
    let lapsed = mac.announcements_lapse(now + Duration::from_secs(3600));
    assert_eq!(lapsed.map(sizes), Some((256, 256)));
}

#[test]
fn a_port_is_described_with_the_paclen_configured_or_its_largest_frame_when_that_is_shorter() {
    let ax25 = crate::config::Ax25Params {
        paclen: range(64, 160),
        ..crate::config::Ax25Params::default()
    };
    let config = PortConfig { ax25, ..PortConfig::for_tests("vhf") };
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac = Mac::configured_as(&config, id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
    let sizes = |port: Port| (port.largest_frame, port.paclen.get());
    assert_eq!(sizes(mac.described()), (256, 160));
    let hears = |mtu: u16| {
        let (info, says) = beacon_from("N7LEM", Some(mtu));
        mac.hear_beacon(&info, &says, Instant::now()).map(sizes)
    };
    assert_eq!(hears(200), Some((172, 160)));
    assert_eq!(hears(127), Some((99, 99)));
    let (info, _) = beacon_from("N7LEM", None);
    let announces_28 = [0x01, 0x81, 28];
    assert_eq!(mac.hear_beacon(&info, &announces_28, Instant::now()).map(sizes), Some((256, 160)));
}

#[test]
fn the_smallest_mtu_leaves_room_for_a_packet_behind_the_longest_secured_header() {
    use protocol::arngll::{KeyId, MicLen, Security};
    let dir = tempfile::tempdir().unwrap();
    let security = crate::config::ArngllSecurity {
        mic: MicLen::Octets16,
        ..crate::config::ArngllSecurity::keyless(dir.path().join("vhf.counter"))
    };
    let mac = port_with(PortArngll { security: Some(security), ..PortArngll::default() });
    let (info, says) = beacon_from("N7LEM", Some(127));
    let secured =
        info.with_security(Some(Security::authenticated(KeyId::Pair, 1, MicLen::Octets16)));
    let port = mac.hear_beacon(&secured, &says, Instant::now()).unwrap();
    let arngll = port.largest_arngll_packet.get();
    assert_eq!((port.largest_frame, port.paclen.get(), arngll), (77, 77, 77));
}

#[test]
fn the_largest_frame_in_a_mode_fits_an_ax25_frame_in_it_and_an_arngll_frame_in_the_mtu() {
    let mac = port_with(PortArngll::default());
    let largest = |modulation, framing| mac.link(Some(mode(modulation, framing))).largest_frame;
    assert_eq!(largest(Modulation::Oqpsk, Framing::Ieee802154), 108);
    assert_eq!(largest(Modulation::Oqpsk, Framing::Il2p), 256);
    assert_eq!(largest(Modulation::Afsk1200, Framing::Fx25), 256);
    let (info, says) = beacon_from("N7LEM", Some(200));
    let _ = mac.hear_beacon(&info, &says, Instant::now());
    assert_eq!(largest(Modulation::Oqpsk, Framing::Ieee802154), 108);
    assert_eq!(largest(Modulation::Oqpsk, Framing::Il2p), 172);
}

#[test]
fn a_secured_port_believes_only_a_secured_beacon_and_leaves_room_for_security_fields() {
    use protocol::arngll::{KeyId, MicLen, Security};
    let dir = tempfile::tempdir().unwrap();
    let security = crate::config::ArngllSecurity::keyless(dir.path().join("vhf.counter"));
    assert_eq!(security.mic, MicLen::Octets8);
    let mac = port_with(PortArngll { security: Some(security), ..PortArngll::default() });
    let (info, says) = beacon_from("N7LEM", Some(200));
    let now = Instant::now();
    assert_eq!(mac.hear_beacon(&info, &says, now), None);
    let secured =
        info.with_security(Some(Security::authenticated(KeyId::Pair, 1, MicLen::Octets8)));
    let changed = mac.hear_beacon(&secured, &says, now);
    let sizes = changed.map(|port| (port.largest_frame, port.largest_arngll_packet.get()));
    assert_eq!(sizes, Some((158, 158)));
}

fn arrived<'a>(
    info: &protocol::arngll::FrameInfo,
    payload: &'a [u8],
    raw: &'a [u8],
) -> protocol::arngll::relay::Arrived<'a> {
    use protocol::arngll::relay::Heard;
    match Heard::of(info.clone(), payload, raw) {
        Heard::Arrived(frame) => frame,
        heard => panic!("an Ack, or a frame on its way to a relay: {heard:?}"),
    }
}

#[test]
fn only_a_beacon_of_the_ports_own_network_says_its_mtu() {
    use crate::security::NotHeard;
    use protocol::arngll::NetworkId;
    let ours = port_with(on_network(7));
    let (info, says) = beacon_from("N7LEM", Some(200));
    let now = Instant::now();
    let hears = |info: &protocol::arngll::FrameInfo, says: &[u8]| {
        let raw = info.to_vec(says);
        let payload = ours.hear_arngll(&arrived(info, says, &raw), now)?;
        Ok(ours.hear_beacon(info, &payload, now).map(|port| port.largest_frame))
    };
    let elsewhere = |id| Err(NotHeard::Network(NetworkId::new(id)));
    assert_eq!(hears(&info, &says), elsewhere(0));
    let on = |id| info.clone().with_network_id(Some(NetworkId::new(id)));
    assert_eq!(hears(&on(8), &says), elsewhere(8));
    assert_eq!(hears(&on(7), &says), Ok(Some(172)));
    assert_eq!(hears(&on(7), &[0xFF, 0xFF, 0xFF, 0xFF]), Ok(None));
}

fn on_network(id: u16) -> PortArngll {
    PortArngll { netid: protocol::arngll::NetworkId::new(id), ..PortArngll::default() }
}

#[test]
fn a_port_names_its_network_in_the_frames_it_sends_and_leaves_zero_out_of_data() {
    use protocol::arngll::{FrameInfo, NetworkId};
    let sent = |port: PortArngll, info: &FrameInfo| {
        let frame = port_with(port).arngll_frame(info, b"hello").unwrap();
        FrameInfo::parse(&frame).unwrap().0.network_id()
    };
    let data = FrameInfo::data(ham("N7LEM"), ham("VK3XX"), None);
    let beacon = data.clone().as_type(protocol::arngll::FrameType::Beacon);
    assert_eq!(sent(on_network(7), &data), Some(NetworkId::new(7)));
    assert_eq!(sent(on_network(7), &beacon), Some(NetworkId::new(7)));
    assert_eq!(sent(PortArngll::default(), &data), None);
    assert_eq!(sent(PortArngll::default(), &beacon), Some(NetworkId::new(0)));

    let dir = tempfile::tempdir().unwrap();
    let key = protocol::arngll::security::Key::new(*b"the index key #1");
    let security = crate::config::ArngllSecurity::keyless(dir.path().join("vhf.counter"))
        .sending_by(1, key.clone());
    let secured = PortArngll { security: Some(security), ..on_network(7) };
    let frame = port_with(secured).arngll_frame(&data, b"hello").unwrap();
    let (opened, payload) = protocol::arngll::security::open(&key, &frame).unwrap();
    assert_eq!((opened.network_id(), &payload[..]), (Some(NetworkId::new(7)), &b"hello"[..]));
}

#[test]
fn a_beacon_request_that_names_no_network_asks_every_one_only_unsecured_and_to_all_nodes() {
    use crate::security::NotHeard;
    use protocol::arngll::beacon::MacCommand;
    use protocol::arngll::{FrameInfo, FrameType, NetworkId};
    let ours = port_with(on_network(7));
    let request = MacCommand::BeaconRequest { nonce: None }.encode();
    let hears = |info: &FrameInfo, says: &[u8]| {
        ours.hear_arngll(&arrived(info, says, &info.to_vec(says)), Instant::now()).map(|_| ())
    };
    let to = |dst| FrameInfo::data(dst, ham("N7LEM"), None).as_type(FrameType::MacCommand);
    let elsewhere = |id| Err(NotHeard::Network(NetworkId::new(id)));
    let all = to(HamAddr::BROADCAST);
    assert_eq!(hears(&all, &request), Ok(()));
    assert_eq!(hears(&all.clone().on_network(NetworkId::new(7)), &request), Ok(()));
    assert_eq!(hears(&all.clone().on_network(NetworkId::new(8)), &request), elsewhere(8));
    assert_eq!(hears(&to(ham("VK3XX")), &request), elsewhere(0));
    assert_eq!(
        hears(&all, &MacCommand::SignalReportRequest.encode()),
        elsewhere(0),
        "only a beacon request asks every network"
    );
}

#[test]
fn a_frame_counts_once_for_a_neighbor_and_through_a_digipeater_only_when_it_is_reached_so() {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac = Mac::for_tests("vhf", id("NJ7P"), tx);
    let through = Path::new(vec![id("K1ABC")]).unwrap();
    mac.neighbors_are(BTreeMap::from([
        (
            id("W1AW"),
            Neighbor {
                via: through,
                mode: None,
                max_calls: None,
                options: NeighborOptions::default(),
            },
        ),
        (
            id("N7LEM"),
            Neighbor {
                via: Path::DIRECT,
                mode: None,
                max_calls: None,
                options: NeighborOptions::default(),
            },
        ),
    ]));
    let now = Instant::now();
    let at = jiff::Timestamp::UNIX_EPOCH;
    let path = |to: &str, from: &str, hops: &[(station::Id, bool)]| {
        let mut frame = urf::ax25::codec::Frame::ui(id(to), id(from), &[], Pid::NoLayer3, b"");
        frame.along(hops);
        frame.path().clone()
    };
    for from in ["W1AW", "N7LEM"] {
        for hops in [&[][..], &[(id("K1ABC"), true)]] {
            let arrival = heard::Arrival { bytes: 10, reception: None, at, now };
            mac.hears(&path("NJ7P", from, hops), arrival);
        }
        for hops in [&[][..], &[(id("K1ABC"), false)]] {
            mac.sends(&path(from, "NJ7P", hops), 10, now);
        }
    }
    let observed = mac.observed(now);
    let frames = |of: &str| (observed[&id(of)].received.frames, observed[&id(of)].sent.frames);
    assert_eq!(frames("W1AW"), (2, 2), "reached through K1ABC");
    assert_eq!(frames("N7LEM"), (1, 1), "reached directly");
    assert_eq!(frames("K1ABC"), (2, 2));
}
