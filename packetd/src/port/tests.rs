// SPDX-License-Identifier: ISC

use super::*;
use protocol::ax25::state::Mod8Window;
use std::collections::BTreeMap;

use urf::types::arngll::testing::ham;
use urf::types::station;
use urf::types::station::testing::id;
use urf::wire::link::{Framing, Medium, Modulation, Port};

impl std::ops::Deref for Leaving {
    type Target = Bytes;

    fn deref(&self) -> &Bytes {
        &self.frame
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
                callsign: Some(local_id),
                ..Answers::default()
            }),
            digipeat_to: None,
            digipeat: Digipeat::On,
            digipeat_n_n: Vec::new(),
            digipeat_preempt: None,
            repeated: crate::dupe::Repeated::new(),
            default_params: NegotiatedParams::v2_0_defaults(),
            medium: crate::config::Medium::Radio(urf::wire::link::Mode {
                modulation: urf::wire::link::Modulation::Afsk1200,
                framing: urf::wire::link::Framing::Hdlc,
            }),
            modem_lists: crate::sync::RwLock::new(Vec::new()),
            neighbor_modes: crate::sync::RwLock::new(BTreeMap::new()),
            kill_timeout: Some(Duration::from_secs(600)),
            frame_lifetime: None,
            peer_versions: BTreeMap::new(),
            tx,
            dcd: std::sync::atomic::AtomicBool::new(false),
            beacons: crate::beacon::Beacons::new(&PortArngll::default(), Instant::now()),
            arngll: PortArngll::default(),
            dama_slave: false,
            security: None,
        }
    }

    pub(crate) fn station_for_tests(
        name: &str,
        call: &str,
        tx: crossbeam_channel::Sender<crate::port::Leaving>,
    ) -> Self {
        Self::for_tests(name, id(call), tx).with_hamaddrs(&[ham(call)])
    }

    pub(crate) fn with_hamaddrs(self, hamaddrs: &[HamAddr]) -> Self {
        self.answer(Answers { hamaddr: hamaddrs.first().copied(), ..self.answering() });
        self
    }

    pub(crate) fn configured_as(
        config: &PortConfig,
        id: station::Id,
        hamaddr: HamAddr,
        peer_versions: BTreeMap<station::Id, protocol::ax25::Version>,
        tx: crossbeam_channel::Sender<crate::port::Leaving>,
    ) -> std::io::Result<Self> {
        let mac = Self::from_config(config, peer_versions, tx)?;
        mac.answer(Answers { callsign: Some(id), digipeat: Vec::new(), hamaddr: Some(hamaddr) });
        Ok(mac)
    }

    pub(crate) fn with_frame_lifetime(mut self, lifetime: Duration) -> Self {
        self.frame_lifetime = Some(lifetime);
        self
    }

    pub(crate) fn with_digipeat(mut self, ids: Vec<station::Id>, to: Option<Num>) -> Self {
        self.answer(Answers { digipeat: ids, ..self.answering() });
        self.digipeat_to = to;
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
        self.peer_versions = peer_versions;
        self
    }

    /// The same Mac, doing ARNGLL as `arngll` says (for tests).
    pub(crate) fn with_arngll(self, arngll: PortArngll) -> Self {
        Self { beacons: crate::beacon::Beacons::new(&arngll, Instant::now()), arngll, ..self }
    }

    /// The same Mac, on a port that is a DAMA slave (for tests).
    pub(crate) fn with_dama_slave(mut self) -> Self {
        self.dama_slave = true;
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
        .with_digipeat(vec![id("RELAY")], None)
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
    assert!(mac.peer_versions().is_empty());
}

#[test]
fn mac_transmit_sends_on_channel() {
    let (mac, rx) = test_mac();
    let leaving = Leaving { frame: Bytes::from_static(b"test-frame"), mode: None };
    mac.transmit(leaving.clone());
    assert_eq!(rx.try_recv(), Ok(leaving));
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
    mac.transmit(Leaving { frame: Bytes::from_static(b"dropped"), mode: None });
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
    mac.send_to_neighbors_in(BTreeMap::from([(id("N7LEM"), neighbor)]));
    for (next, given, expected) in [
        (Some(id("N7LEM")), Some(given), given),
        (Some(id("N7LEM")), None, neighbor),
        (Some(id("N7LEM-1")), None, default),
        (None, None, default),
        (None, Some(given), given),
    ] {
        assert_eq!(mac.mode_to(next, given), Some(expected));
    }
    mac.send_to_neighbors_in(BTreeMap::new());
    assert_eq!(mac.mode_to(Some(id("N7LEM")), None), Some(default));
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
fn a_port_offers_its_default_first_and_what_its_modem_lists_and_says_when_that_changes() {
    let (mac, _rx) = test_mac();
    let default = mode(Modulation::Afsk1200, Framing::Hdlc);
    let il2p = mode(Modulation::Afsk1200, Framing::Il2p);
    let offering = |modes: &[Mode]| Port {
        name: crate::port::name("vhf"),
        offers: Offers::Radio { default: Some(default), modes: modes.to_vec() },
        bit_rate: 1200,
        largest_frame: 256,
    };
    assert_eq!(mac.described(), offering(&[default]));
    assert_eq!(mac.listed(vec![default]), None);
    assert_eq!(mac.listed(vec![il2p, default]), Some(offering(&[default, il2p])));
    assert_eq!(mac.listed(vec![il2p]), None);
    assert_eq!(mac.described(), offering(&[default, il2p]));
    assert_eq!(mac.listed(vec![]), Some(offering(&[default])));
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
