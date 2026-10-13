// SPDX-License-Identifier: ISC

use super::*;
use protocol::ax25::state::Mod8Window;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::config::Ax25Params;

use urf::types::station;
use urf_protocol::ax25::UnnumberedKind;

impl Mac {
    /// A Mac on modem `tw`, channel `2m`, at 1200 baud with a 600 s
    /// kill timeout and v2.0 defaults, for tests; what a test varies
    /// it sets with the `with_` methods.
    pub(crate) fn for_tests(
        name: &str,
        local_id: station::Id,
        tx: crossbeam_channel::Sender<Bytes>,
    ) -> Self {
        Self {
            name: name.into(),
            modem: "tw".into(),
            channel: "2m".into(),
            local_id,
            hamaddrs: Vec::new(),
            digipeat_ids: Vec::new(),
            digipeat_to: None,
            digipeat: Digipeat::On,
            digipeat_n_n: Vec::new(),
            digipeat_preempt: None,
            repeated: crate::dupe::Repeated::new(),
            default_params: NegotiatedParams::v2_0_defaults(),
            baud_rate: NonZeroU32::new(1200).unwrap(),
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

    pub(crate) fn with_hamaddrs(mut self, hamaddrs: Vec<HamAddr>) -> Self {
        self.hamaddrs = hamaddrs;
        self
    }

    pub(crate) fn with_frame_lifetime(mut self, lifetime: Duration) -> Self {
        self.frame_lifetime = Some(lifetime);
        self
    }

    pub(crate) fn with_digipeat(mut self, ids: Vec<station::Id>, to: Option<Id>) -> Self {
        self.digipeat_ids = ids;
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
        Self {
            beacons: crate::beacon::Beacons::new(&arngll, Instant::now()),
            arngll,
            ..self
        }
    }

    /// The same Mac, on a port that is a DAMA slave (for tests).
    pub(crate) fn with_dama_slave(mut self) -> Self {
        self.dama_slave = true;
        self
    }

    /// The same Mac, secured as `security` says (for tests).
    pub(crate) fn with_security(self, security: crate::security::Port) -> Self {
        Self {
            security: Some(security),
            ..self
        }
    }
}

impl Id {
    /// The port numbered `n`, for a number known not to be zero.
    ///
    /// A zero panics.  Where the compiler evaluates the call -- a const
    /// context -- that panic is a compile error; anywhere else it is the
    /// test failing at the call, which is the point either way.
    pub(crate) const fn num(n: u16) -> Self {
        match Self::new(n) {
            Some(id) => id,
            None => panic!("ports are numbered from one"),
        }
    }
}

// -- port::Id --

#[test]
fn a_port_name_as_a_metrics_label_is_the_name() {
    assert_eq!(Name::from("vhf").shared(), Arc::from("vhf"));
}

#[test]
fn port_id_display() {
    let id = Id::num(42);
    assert_eq!(format!("{id}"), "42");
}

#[test]
fn port_id_copy_eq_ord() {
    let a = Id::num(1);
    let b = Id::num(2);
    let a2 = a; // Copy
    assert_eq!(a, a2);
    assert_ne!(a, b);
    assert!(a < b);
}

#[test]
fn port_id_btree_key() {
    let mut map = BTreeMap::new();
    map.insert(Id::num(1), "vhf");
    map.insert(Id::num(2), "uhf");
    assert_eq!(map[&Id::num(1)], "vhf");
    assert_eq!(map[&Id::num(2)], "uhf");
}

fn test_id(s: &str) -> station::Id {
    station::Id::try_from(s).unwrap()
}

fn ham(s: &str) -> HamAddr {
    HamAddr::try_from_callsign(s).unwrap()
}

/// A port thread running as `config` says, as VK3XX.
struct Running {
    heard: crossbeam_channel::Sender<crate::modem::Frame>,
    given: tokio::sync::mpsc::Receiver<TransmitRequest>,
    shutdown: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

impl Running {
    fn start(config: &PortConfig) -> Self {
        let (heard, in_rx) = crossbeam_channel::unbounded();
        let (out_tx, given) = tokio::sync::mpsc::channel(16);
        let (port_tx, port_rx) = crossbeam_channel::unbounded();
        let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
        let mac = Arc::new(
            Mac::from_config(
                config,
                test_id("VK3XX"),
                ham("VK3XX"),
                BTreeMap::new(),
                port_tx,
            )
            .unwrap(),
        );
        let mut ports = BTreeMap::new();
        ports.insert(Id::num(1), Arc::clone(&mac));
        let switch = switch::Handle::new(Arc::new(ports), test_id("NJ7P"), mgmt_tx);
        let shutdown = Arc::new(AtomicBool::new(false));
        let mut port = Port::new(
            Id::num(1),
            mac,
            config,
            PortHandle {
                rx: in_rx,
                tx: out_tx,
                dcd_rx: crossbeam_channel::bounded(1).1,
            },
            Arc::clone(&shutdown),
            SwitchPort { switch, port_rx },
        );
        let thread = std::thread::spawn(move || port.run());
        Self {
            heard,
            given,
            shutdown,
            thread,
        }
    }

    /// What the modem is given next, waited for a while.
    fn next_given(&mut self) -> Option<TransmitRequest> {
        testkit::polled(Duration::from_secs(2), || self.given.try_recv().ok())
    }

    fn stop(self) {
        self.shutdown.store(true, Ordering::Relaxed);
        drop(self.heard);
        self.thread.join().unwrap();
    }
}

#[test]
fn a_port_that_beacons_sends_one_when_it_is_due_and_answers_a_request() {
    let mut config = test_port_config("vhf", None);
    config.arngll.beacon_interval = Some(Duration::from_millis(50));
    config.arngll.protocol = 90;
    let mut running = Running::start(&config);

    // The periodic beacon, from the port's address to all nodes.
    let sent = running.next_given().expect("a beacon");
    let (frame, payload) = protocol::arngll::FrameInfo::parse(&sent.payload).unwrap();
    assert_eq!(frame.frame_type(), protocol::arngll::FrameType::Beacon);
    assert_eq!(frame.src(), ham("VK3XX"));
    assert_eq!(frame.dst(), HamAddr::BROADCAST);
    assert_eq!(
        protocol::arngll::beacon::Beacon::parse(payload)
            .unwrap()
            .protocol,
        90
    );

    // A request to us, off the air: answered with the nonce.
    let nonce = protocol::arngll::beacon::Nonce::new(&[7, 7, 7]).unwrap();
    let request = protocol::arngll::FrameInfo::data(ham("VK3XX"), ham("N7LEM"), None)
        .as_type(protocol::arngll::FrameType::MacCommand)
        .to_vec(
            &protocol::arngll::beacon::MacCommand::BeaconRequest {
                nonce: Some(nonce.clone()),
            }
            .encode(),
        );
    running
        .heard
        .send(crate::modem::Frame {
            channel: "ch".into(),
            payload: request.into(),
            ..Default::default()
        })
        .unwrap();
    let answered = loop {
        let sent = running.next_given().expect("the answer");
        let (_, payload) = protocol::arngll::FrameInfo::parse(&sent.payload).unwrap();
        let beacon = protocol::arngll::beacon::Beacon::parse(payload).unwrap();
        if beacon.nonce.is_some() {
            break beacon;
        }
    };
    assert_eq!(answered.nonce, Some(nonce));
    running.stop();
}

#[test]
fn a_secured_port_seals_its_beacons_with_the_key_it_sends_by() {
    let dir = tempfile::tempdir().unwrap();
    let key = protocol::arngll::security::Key::new(*b"the index key #1");
    let mut config = test_port_config("vhf", None);
    config.arngll.beacon_interval = Some(Duration::from_millis(50));
    config.arngll.security = Some(
        crate::config::ArngllSecurity::keyless(dir.path().join("vhf.counter"))
            .sending_by(1, key.clone()),
    );
    let mut running = Running::start(&config);

    let sent = running.next_given().expect("a beacon");
    let (frame, payload) = protocol::arngll::FrameInfo::parse(&sent.payload).unwrap();
    assert_eq!(
        (
            frame.frame_type(),
            frame.security().map(|s| (s.key(), s.counter()))
        ),
        (
            protocol::arngll::FrameType::Beacon,
            Some((protocol::arngll::KeyId::Index(1), 0))
        )
    );
    assert_eq!(
        protocol::arngll::security::open(&key, &sent.payload),
        Ok((frame, payload.to_vec()))
    );
    running.stop();
}

#[test]
fn a_secured_port_whose_frame_counter_is_used_up_sends_no_beacon() {
    let dir = tempfile::tempdir().unwrap();
    let counter = dir.path().join("vhf.counter");
    std::fs::write(&counter, "4294967295").unwrap();
    let key = protocol::arngll::security::Key::new(*b"the index key #1");
    let mut config = test_port_config("vhf", None);
    config.arngll.beacon_interval = Some(Duration::from_millis(50));
    config.arngll.security =
        Some(crate::config::ArngllSecurity::keyless(counter).sending_by(1, key));
    let mut running = Running::start(&config);

    assert_eq!(running.next_given().map(|sent| sent.payload), None);
    running.stop();
}

#[test]
fn a_port_with_its_own_hamaddr_answers_on_it_and_one_without_on_the_nodes() {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mut config = test_port_config("uhf", None);
    config.hamaddr = Some(ham("VK3XX-2"));
    let mac =
        Mac::from_config(&config, test_id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
    assert_eq!(mac.hamaddrs(), &[ham("VK3XX-2")]);
    assert_eq!(mac.hamaddr(), ham("VK3XX-2"));

    let (tx, _rx) = crossbeam_channel::unbounded();
    let config = test_port_config("vhf", None);
    let mac =
        Mac::from_config(&config, test_id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
    assert_eq!(mac.hamaddrs(), &[ham("VK3XX")]);
}

// -- Mac::from_config --

fn test_port_config(name: &str, callsign: Option<&str>) -> PortConfig {
    PortConfig {
        digipeat_to: None,
        digipeat: Digipeat::On,
        digipeat_n_n: Vec::new(),
        digipeat_preempt: None,
        name: name.into(),
        number: Id::num(1),
        modem: "tw".into(),
        channel: "ch".into(),
        callsign: callsign.map(test_id),
        hamaddr: None,
        medium: Medium::Radio {
            modulation: Modulation::Afsk1200,
            framing: Framing::Hdlc,
        },
        ax25: Ax25Params::default(),
        digipeat_aliases: vec![test_id("RELAY")],
        netrom: crate::config::PortNetrom::default(),
        arngll: crate::config::PortArngll::default(),
    }
}

#[test]
fn a_port_from_config_passes_the_n_n_aliases_it_names() {
    use protocol::ax25::n_n::{Alias, Kind};
    let aliases = vec![
        Alias::new("WIDE", 2, Kind::Trace).unwrap(),
        Alias::new("TEMP", 2, Kind::Flood).unwrap(),
    ];
    let mut config = test_port_config("vhf", None);
    config.digipeat_n_n.clone_from(&aliases);
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac =
        Mac::from_config(&config, test_id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
    assert_eq!(mac.digipeat_n_n(), aliases);
}

#[test]
fn mac_from_config_derives_fields() {
    let config = test_port_config("vhf", Some("VK3XX-1"));
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac =
        Mac::from_config(&config, test_id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
    assert_eq!(mac.name(), "vhf");
    // Port callsign overrides node_id.
    assert_eq!(mac.local_id(), test_id("VK3XX-1"));
    assert_eq!(mac.digipeat_ids(), &[test_id("RELAY")]);
    assert_eq!(mac.baud_rate().get(), 1200);
}

#[test]
fn mac_from_config_falls_back_to_node_id() {
    let config = test_port_config("uhf", None);
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac =
        Mac::from_config(&config, test_id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
    assert_eq!(mac.local_id(), test_id("VK3XX"));
}

// -- port::Mac --

fn test_mac() -> (Mac, crossbeam_channel::Receiver<Bytes>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mac = Mac::for_tests("vhf", test_id("VK3XX-1"), tx)
        .with_hamaddrs(vec![ham("VK3XX")])
        .with_digipeat(vec![test_id("RELAY")], None)
        .with_params(NegotiatedParams::from(protocol::ax25::state::Configured {
            window_size: Mod8Window::new(7).unwrap(),
            ..Default::default()
        }));
    (mac, rx)
}

#[test]
fn a_port_on_a_wire_reckons_t1_from_its_rate_and_asks_for_no_modulation() {
    let config = PortConfig {
        medium: Medium::Wire {
            rate: NonZeroU32::new(64000).unwrap(),
        },
        ..test_port_config("axip", None)
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac =
        Mac::from_config(&config, test_id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
    assert_eq!(mac.baud_rate().get(), 64000);
    assert_eq!(
        transmission(&config.medium),
        None,
        "a wire asks for no modulation"
    );
}

#[test]
fn mac_accessors() {
    let (mac, _rx) = test_mac();
    assert_eq!(mac.name(), "vhf");
    assert_eq!(mac.local_id(), test_id("VK3XX-1"));
    assert_eq!(
        mac.hamaddrs(),
        &[HamAddr::try_from_callsign("VK3XX").unwrap()]
    );
    assert_eq!(mac.digipeat_ids(), &[test_id("RELAY")]);
    assert_eq!(mac.baud_rate().get(), 1200);
    assert_eq!(mac.kill_timeout(), Some(Duration::from_secs(600)));
    assert!(mac.peer_versions().is_empty());
}

#[test]
fn mac_transmit_sends_on_channel() {
    let (mac, rx) = test_mac();
    mac.transmit(Bytes::from_static(b"test-frame"));
    let received = rx.try_recv().expect("expected bytes on channel");
    assert_eq!(&received[..], b"test-frame");
}

#[test]
fn mac_transmit_full_channel_does_not_panic() {
    let (tx, _rx) = crossbeam_channel::bounded(0); // zero-capacity
    let mac = Mac::for_tests("full", test_id("VK3XX"), tx)
        .with_params(NegotiatedParams::from(protocol::ax25::state::Configured {
            window_size: Mod8Window::new(7).unwrap(),
            ..Default::default()
        }))
        .with_kill_timeout(None);
    // Should log a warning, not panic.
    mac.transmit(Bytes::from_static(b"dropped"));
}

/// Holds channel endpoints that must stay alive for the port to work.
/// Dropping this struct cleanly disconnects both channels.
struct TestChannels {
    _in_tx: crossbeam_channel::Sender<crate::modem::Frame>,
    _out_rx: tokio::sync::mpsc::Receiver<TransmitRequest>,
    _switch: switch::Handle,
    _mgmt_rx: crossbeam_channel::Receiver<switch::Command>,
}

fn port_handle(
    rx: crossbeam_channel::Receiver<crate::modem::Frame>,
    tx: tokio::sync::mpsc::Sender<TransmitRequest>,
) -> PortHandle {
    PortHandle {
        rx,
        tx,
        dcd_rx: crossbeam_channel::bounded(1).1,
    }
}

fn port_on_switch(
    config: &PortConfig,
    handle: PortHandle,
    mgmt_tx: crossbeam_channel::Sender<switch::Command>,
) -> (Port, switch::Handle) {
    // Build a switch::Handle with a port transmit channel.
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let mac = Arc::new(
        Mac::from_config(
            config,
            test_id("VK3XX"),
            ham("VK3XX"),
            BTreeMap::new(),
            port_tx,
        )
        .unwrap(),
    );

    // Register the Mac in the switch so route_frame can find it.
    let mut ports = BTreeMap::new();
    ports.insert(Id::num(1), Arc::clone(&mac));
    let switch = switch::Handle::new(Arc::new(ports), test_id("NJ7P"), mgmt_tx);

    let switch_port = SwitchPort {
        switch: switch.clone(),
        port_rx,
    };
    let port = Port::new(
        Id::num(1),
        mac,
        config,
        handle,
        Arc::new(AtomicBool::new(false)),
        switch_port,
    );
    (port, switch)
}

fn test_port_channels() -> (Port, TestChannels) {
    let (in_tx, in_rx) = crossbeam_channel::bounded(HEARD_STATIONS.get() + 16);
    let (out_tx, out_rx) = tokio::sync::mpsc::channel(16);

    let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();

    let config = PortConfig {
        channel: "test-ch".into(),
        ..test_port_config("test", Some("VK3XX-1"))
    };

    let (port, switch) = port_on_switch(&config, port_handle(in_rx, out_tx), mgmt_tx);
    (
        port,
        TestChannels {
            _in_tx: in_tx,
            _out_rx: out_rx,
            _switch: switch,
            _mgmt_rx: mgmt_rx,
        },
    )
}

// -- how a frame goes out --

fn sabm(dst: &str, src: &str) -> Bytes {
    protocol::ax25::Frame::command_u(
        test_id(dst),
        test_id(src),
        UnnumberedKind::Sabm,
        urf_protocol::ax25::Poll::Poll,
    )
    .encode()
}

fn heard(
    in_tx: &crossbeam_channel::Sender<crate::modem::Frame>,
    from: &str,
    modulation: i32,
    framing: i32,
) {
    in_tx
        .send(crate::modem::Frame {
            channel: "test-ch".into(),
            modulation,
            framing,
            payload: sabm("VK3XX-1", from),
            ..Default::default()
        })
        .unwrap();
}

/// What the port answered the frames it heard with, which is not
/// what these tests are about.
fn drain(out_rx: &mut tokio::sync::mpsc::Receiver<TransmitRequest>) {
    while out_rx.try_recv().is_ok() {}
}

fn sent(out_rx: &mut tokio::sync::mpsc::Receiver<TransmitRequest>) -> (i32, i32) {
    let req = out_rx.try_recv().expect("a frame was given to the modem");
    (req.modulation as i32, req.framing as i32)
}

#[test]
fn a_reply_goes_out_the_way_the_frame_it_answers_came_in() {
    let (mut port, mut ch) = test_port_channels();
    heard(&ch._in_tx, "N7LEM", 1, 3);
    heard(&ch._in_tx, "VK2DOT", 2, 2);
    heard(&ch._in_tx, "VK2DOT", 2, 1);
    drop(std::mem::replace(
        &mut ch._in_tx,
        crossbeam_channel::bounded(1).0,
    ));
    port.run();
    drain(&mut ch._out_rx);

    port.transmit_to_modem(sabm("N7LEM", "VK3XX-1"));
    assert_eq!(
        sent(&mut ch._out_rx),
        (1, 3),
        "N7LEM was last heard in IL2P"
    );
    port.transmit_to_modem(sabm("VK2DOT", "VK3XX-1"));
    assert_eq!(
        sent(&mut ch._out_rx),
        (2, 1),
        "VK2DOT was last heard in HDLC at 9600"
    );
    port.transmit_to_modem(sabm("W1AW", "VK3XX-1"));
    assert_eq!(
        sent(&mut ch._out_rx),
        (1, 1),
        "a station never heard gets the port's own"
    );
}

#[test]
fn a_modem_that_does_not_say_how_it_heard_leaves_the_port_its_choice() {
    let (mut port, mut ch) = test_port_channels();
    heard(&ch._in_tx, "N7LEM", 0, 0);
    heard(&ch._in_tx, "VK2DOT", 0, 3);
    heard(&ch._in_tx, "W1AW", 2, 0);
    drop(std::mem::replace(
        &mut ch._in_tx,
        crossbeam_channel::bounded(1).0,
    ));
    port.run();
    drain(&mut ch._out_rx);

    port.transmit_to_modem(sabm("N7LEM", "VK3XX-1"));
    assert_eq!(sent(&mut ch._out_rx), (1, 1));
    port.transmit_to_modem(sabm("VK2DOT", "VK3XX-1"));
    assert_eq!(
        sent(&mut ch._out_rx),
        (1, 3),
        "the framing was said, the modulation was not"
    );
    port.transmit_to_modem(sabm("W1AW", "VK3XX-1"));
    assert_eq!(
        sent(&mut ch._out_rx),
        (2, 1),
        "the modulation was said, the framing was not"
    );
}

#[test]
fn a_frame_that_is_not_ax25_leaves_no_station_remembered() {
    let (mut port, _ch) = test_port_channels();
    port.note_heard(&crate::modem::Frame {
        modulation: 1,
        framing: 3,
        payload: Bytes::from_static(b"not AX.25"),
        ..Default::default()
    });
    assert_eq!(port.heard.len(), 0);
}

#[test]
fn a_port_says_carrier_is_detected_as_its_modem_last_said() {
    let (_in_tx, in_rx) = crossbeam_channel::bounded(1);
    let (out_tx, _out_rx) = tokio::sync::mpsc::channel(1);
    let (dcd_tx, dcd_rx) = crossbeam_channel::bounded(1);
    let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
    let handle = PortHandle {
        rx: in_rx,
        tx: out_tx,
        dcd_rx,
    };
    let (mut port, _switch) = port_on_switch(&test_port_config("vhf", None), handle, mgmt_tx);
    port.shutdown.store(true, Ordering::Relaxed);
    let mut detected = Vec::new();
    for active in [true, false] {
        dcd_tx.send(active).unwrap();
        port.run();
        detected.push(port.mac.dcd());
    }
    assert_eq!(detected, [true, false]);
}

#[test]
fn the_stations_a_port_remembers_hearing_are_bounded() {
    let (mut port, mut ch) = test_port_channels();
    heard(&ch._in_tx, "N7LEM", 1, 3);
    for n in 0..HEARD_STATIONS.get() {
        heard(&ch._in_tx, &format!("K{n:05}"), 1, 2);
    }
    drop(std::mem::replace(
        &mut ch._in_tx,
        crossbeam_channel::bounded(1).0,
    ));
    port.run();
    drain(&mut ch._out_rx);

    port.transmit_to_modem(sabm("N7LEM", "VK3XX-1"));
    assert_eq!(sent(&mut ch._out_rx), (1, 1), "the oldest was forgotten");
    port.transmit_to_modem(sabm("K00000", "VK3XX-1"));
    assert_eq!(sent(&mut ch._out_rx), (1, 2));
}

// -- modulation/framing mapping --

#[test]
fn a_configured_modulation_is_the_proto_value_of_the_same_name() {
    use crate::modem::Modulation as Wire;
    assert_eq!(Wire::from(Modulation::Afsk1200) as i32, 1);
    assert_eq!(Wire::from(Modulation::G3ruh9600) as i32, 2);
    assert_eq!(Wire::from(Modulation::Qpsk) as i32, 3);
    assert_eq!(Wire::from(Modulation::Oqpsk) as i32, 4);
}

#[test]
fn a_configured_framing_is_the_proto_value_of_the_same_name() {
    use crate::modem::Framing as Wire;
    assert_eq!(Wire::from(Framing::Hdlc) as i32, 1);
    assert_eq!(Wire::from(Framing::Fx25) as i32, 2);
    assert_eq!(Wire::from(Framing::Il2p) as i32, 3);
    assert_eq!(Wire::from(Framing::Ieee802154) as i32, 4);
}

// -- Port::new --

#[test]
fn a_mac_says_the_modem_and_channel_it_is_on() {
    let (port, _ch) = test_port_channels();
    assert_eq!(
        port.mac.description(Id::num(1)),
        Description {
            id: Id::num(1),
            name: "test".into(),
            station: test_id("VK3XX-1"),
            modem: "tw".into(),
            channel: "test-ch".into(),
        }
    );
}

#[test]
fn port_new_uses_port_callsign() {
    let (port, _ch) = test_port_channels();
    assert_eq!(port.mac.local_id(), test_id("VK3XX-1"));
}

#[test]
fn port_new_falls_back_to_node_id() {
    let (_in_tx, in_rx) = crossbeam_channel::bounded(16);
    let (out_tx, _out_rx) = tokio::sync::mpsc::channel(16);
    let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let switch = switch::Handle::new(Arc::new(BTreeMap::new()), test_id("NJ7P"), mgmt_tx);

    let config = PortConfig {
        digipeat_to: None,
        digipeat: Digipeat::On,
        digipeat_n_n: Vec::new(),
        digipeat_preempt: None,
        name: "fallback".into(),
        number: Id::num(1),
        modem: "tw".into(),
        channel: "ch".into(),
        callsign: None,
        hamaddr: None,
        medium: Medium::Radio {
            modulation: Modulation::Afsk1200,
            framing: Framing::Hdlc,
        },
        ax25: Ax25Params::default(),
        digipeat_aliases: vec![],
        netrom: crate::config::PortNetrom::default(),
        arngll: crate::config::PortArngll::default(),
    };

    let mac = Arc::new(
        Mac::from_config(
            &config,
            test_id("VK3XX"),
            ham("VK3XX"),
            BTreeMap::new(),
            port_tx,
        )
        .unwrap(),
    );

    let switch_port = SwitchPort { switch, port_rx };
    let port = Port::new(
        Id::num(1),
        mac,
        &config,
        PortHandle {
            rx: in_rx,
            tx: out_tx,
            dcd_rx: crossbeam_channel::bounded(1).1,
        },
        Arc::new(AtomicBool::new(false)),
        switch_port,
    );
    assert_eq!(port.mac.local_id(), test_id("VK3XX"));
}

// -- run loop integration --

#[test]
fn run_loop_processes_frame_from_channel() {
    let (in_tx, in_rx) = crossbeam_channel::bounded(16);
    let (out_tx, _out_rx) = tokio::sync::mpsc::channel(16);
    let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();

    let config = PortConfig {
        digipeat_aliases: vec![],
        ..test_port_config("run-test", Some("VK3XX-1"))
    };

    let (mut port, switch) = port_on_switch(&config, port_handle(in_rx, out_tx), mgmt_tx);
    // The node answers only calls a listener registered for.
    let (_listener, _calls) = switch.listeners().register(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(test_id("VK3XX-1")),
        crate::listener::Ports::Every,
        std::num::NonZeroUsize::new(4).unwrap(),
    );

    // Send a SABM frame via the inbound channel, then drop to trigger shutdown.
    let sabm = protocol::ax25::Frame::command_u(
        test_id("VK3XX-1"),
        test_id("N7LEM"),
        UnnumberedKind::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    let raw = sabm.encode();

    in_tx
        .send(crate::modem::Frame {
            channel: "ch".into(),
            payload: raw,
            ..Default::default()
        })
        .unwrap();

    // Drop sender to cause the run loop to exit after processing.
    drop(in_tx);

    // Run the loop -- it processes the frame then exits on disconnect.
    port.run();

    // A link entry should have been created in the switch.
    let key: switch::LinkKey = (test_id("N7LEM"), test_id("VK3XX-1"));
    assert!(
        switch.lookup_link(&key).is_some(),
        "link entry should be created via run loop"
    );

    // A NewLink command should have been sent to management.
    let cmd = mgmt_rx.try_recv().expect("expected NewLink command");
    assert!(
        matches!(cmd, switch::Command::NewLink { .. }),
        "expected NewLink command"
    );
}
