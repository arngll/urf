// SPDX-License-Identifier: ISC

use super::*;
use bytes::Bytes;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use urf::arngll::HamAddr;
use urf::arngll::testing::ham;
use urf::ax25::codec::Unnumbered;

use crate::busy::Report;
use crate::config::{Medium, PortConfig};
use crate::monitor;
use crate::port::{Description, Waits, WentOut, num};
use crate::subscribers::{Subscription, Told};

use protocol::ax25::state::DamaSlave;
use urf::monitor::wire::How;
use urf::packet::link::{Framing, Mode, Modulation};
use urf::station;
use urf::station::testing::id;

/// A port thread running as `config` says, as VK3XX.
struct Running {
    switch: switch::Handle,
    heard: crossbeam_channel::Sender<crate::modem::Frame>,
    given: tokio::sync::mpsc::Receiver<TransmitRequest>,
    shutdown: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

impl Running {
    fn start(config: &PortConfig) -> Self {
        let running = Self::waiting(config);
        running.switch.start_ports();
        running
    }

    fn waiting(config: &PortConfig) -> Self {
        let (heard, in_rx) = crossbeam_channel::unbounded();
        let (out_tx, given) = tokio::sync::mpsc::channel(16);
        let (port_tx, port_rx) = crossbeam_channel::unbounded();
        let mac = Arc::new(
            Mac::configured_as(config, id("VK3XX"), ham("VK3XX"), BTreeMap::new(), port_tx)
                .unwrap(),
        );
        let mut ports = BTreeMap::new();
        ports.insert(num(1), Arc::clone(&mac));
        let (switch, _mgmt_rx) = switch::Handle::waiting(Arc::new(ports), id("NJ7P"));
        let shutdown = Arc::new(AtomicBool::new(false));
        let mut port = Port::new(
            num(1),
            mac,
            PortHandle {
                rx: in_rx,
                tx: out_tx,
                channel_rx: crossbeam_channel::bounded(1).1,
                modes_rx: crossbeam_channel::never(),
                modem_up: tokio::sync::watch::channel(true).1,
            },
            Arc::clone(&shutdown),
            SwitchPort { switch: switch.clone(), port_rx },
        );
        let thread = std::thread::spawn(move || port.run());
        Self { switch, heard, given, shutdown, thread }
    }

    /// What the modem is given next, waited for a while.
    fn next_given(&mut self) -> Option<TransmitRequest> {
        testkit::polled(Duration::from_secs(5), || self.given.try_recv().ok())
    }

    fn stop(self) {
        self.shutdown.store(true, Ordering::Relaxed);
        drop(self.heard);
        self.thread.join().unwrap();
    }
}

#[test]
fn a_port_that_beacons_sends_one_when_it_is_due_and_answers_a_request() {
    let mut config = PortConfig::for_tests("vhf");
    config.arngll.beacon_interval = Some(Duration::from_millis(50));
    config.arngll.protocol = 90;
    config.arngll.netid = protocol::arngll::NetworkId::new(0x1337);
    let mut running = Running::start(&config);

    // The periodic beacon, from the port's address to all nodes.
    let sent = running.next_given().expect("a beacon");
    let (frame, payload) = protocol::arngll::FrameInfo::parse(&sent.payload).unwrap();
    assert_eq!(frame.frame_type(), protocol::arngll::FrameType::Beacon);
    assert_eq!(frame.src(), ham("VK3XX"));
    assert_eq!(frame.dst(), HamAddr::BROADCAST);
    assert_eq!(frame.network_id(), Some(protocol::arngll::NetworkId::new(0x1337)));
    assert_eq!(protocol::arngll::beacon::Beacon::parse(payload).unwrap().protocol, 90);

    // A request to us, off the air: answered with the nonce.
    let nonce = protocol::arngll::beacon::Nonce::new(&[7, 7, 7]).unwrap();
    let request = protocol::arngll::FrameInfo::data(ham("VK3XX"), ham("N7LEM"), None)
        .as_type(protocol::arngll::FrameType::MacCommand)
        .on_network(protocol::arngll::NetworkId::new(0x1337))
        .to_vec(
            &protocol::arngll::beacon::MacCommand::BeaconRequest { nonce: Some(nonce.clone()) }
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
fn a_port_whose_default_mode_is_fx25_beacons_in_its_modulation_and_hdlc() {
    let fx25 = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Fx25 };
    let mut config = PortConfig { medium: Medium::Radio(fx25), ..PortConfig::for_tests("vhf") };
    config.arngll.beacon_interval = Some(Duration::from_millis(50));
    let mut running = Running::start(&config);

    let sent = running.next_given().expect("a beacon");
    assert_eq!(sent.modulation, modem_api::Modulation::G3ruh9600);
    assert_eq!(sent.framing, modem_api::Framing::Hdlc);
    running.stop();
}

#[test]
fn a_port_sends_no_beacon_until_the_ports_are_started_and_its_first_then() {
    let mut config = PortConfig::for_tests("vhf");
    config.arngll.beacon_interval = Some(Duration::from_millis(50));
    let mut running = Running::waiting(&config);

    std::thread::sleep(Duration::from_millis(200));
    assert!(running.given.try_recv().is_err(), "no beacon goes out before the ports start");
    running.switch.start_ports();
    let sent = running.next_given().expect("a beacon");
    let (frame, _) = protocol::arngll::FrameInfo::parse(&sent.payload).unwrap();
    assert_eq!(frame.frame_type(), protocol::arngll::FrameType::Beacon);
    running.stop();
}

#[test]
fn a_secured_port_seals_its_beacons_with_the_key_it_sends_by() {
    let dir = tempfile::tempdir().unwrap();
    let key = protocol::arngll::security::Key::new(*b"the index key #1");
    let mut config = PortConfig::for_tests("vhf");
    config.arngll.beacon_interval = Some(Duration::from_millis(50));
    config.arngll.security = Some(
        crate::config::ArngllSecurity::keyless(dir.path().join("vhf.counter"))
            .sending_by(1, key.clone()),
    );
    let mut running = Running::start(&config);

    let sent = running.next_given().expect("a beacon");
    let (frame, payload) = protocol::arngll::FrameInfo::parse(&sent.payload).unwrap();
    assert_eq!(
        (frame.frame_type(), frame.security().map(|s| (s.key(), s.counter()))),
        (protocol::arngll::FrameType::Beacon, Some((protocol::arngll::KeyId::Index(1), 0)))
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
    let mut config = PortConfig::for_tests("vhf");
    config.arngll.beacon_interval = Some(Duration::from_millis(50));
    config.arngll.security =
        Some(crate::config::ArngllSecurity::keyless(counter).sending_by(1, key));
    let mut running = Running::start(&config);

    assert_eq!(running.next_given().map(|sent| sent.payload), None);
    running.stop();
}

#[test]
fn a_port_on_a_wire_reckons_t1_from_its_rate_and_asks_for_no_modulation() {
    let config = PortConfig {
        medium: Medium::Wire { rate: NonZeroU32::new(64000).unwrap() },
        ..PortConfig::for_tests("axip")
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac = Mac::configured_as(&config, id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
    assert_eq!(mac.baud_rate(None).get(), 64000);
    let mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
    assert_eq!(mac.mode_to(Some(id("N7LEM")), Some(mode)), None, "a wire has no mode");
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
        channel_rx: crossbeam_channel::bounded(1).1,
        modes_rx: crossbeam_channel::never(),
        modem_up: tokio::sync::watch::channel(true).1,
    }
}

fn port_on_switch(
    config: &PortConfig,
    handle: PortHandle,
) -> (Port, switch::Handle, crossbeam_channel::Receiver<switch::Command>) {
    // Build a switch::Handle with a port transmit channel.
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let mac = Arc::new(
        Mac::configured_as(config, id("VK3XX"), ham("VK3XX"), BTreeMap::new(), port_tx).unwrap(),
    );

    // Register the Mac in the switch so route_frame can find it.
    let mut ports = BTreeMap::new();
    ports.insert(num(1), Arc::clone(&mac));
    let (switch, mgmt_rx) = switch::Handle::new(Arc::new(ports), id("NJ7P"));

    let switch_port = SwitchPort { switch: switch.clone(), port_rx };
    let port = Port::new(num(1), mac, handle, Arc::new(AtomicBool::new(false)), switch_port);
    (port, switch, mgmt_rx)
}

fn test_port_channels() -> (Port, TestChannels) {
    test_port_channels_as(PortConfig::for_tests("test"))
}

fn test_port_channels_as(config: PortConfig) -> (Port, TestChannels) {
    let (in_tx, in_rx) = crossbeam_channel::bounded(16);
    let (out_tx, out_rx) = tokio::sync::mpsc::channel(16);

    let config = PortConfig { channel: "test-ch".into(), ..config };

    let (port, switch, mgmt_rx) = port_on_switch(&config, port_handle(in_rx, out_tx));
    (port, TestChannels { _in_tx: in_tx, _out_rx: out_rx, _switch: switch, _mgmt_rx: mgmt_rx })
}

#[test]
fn what_the_modem_says_of_a_frame_goes_with_it() {
    let (mut port, ch) = test_port_channels();
    let vk3xx = crate::listener::Address::Station(id("VK3XX-9"));
    let every = crate::listener::Ports::Every;
    let (_id, arrivals) = port.switch.listeners().open(crate::listener::Kind::Ax25, vk3xx, every);
    let pid = urf_protocol::ax25::Pid::NoLayer3;
    let ui = urf::ax25::codec::Frame::ui(id("VK3XX-9"), id("N7LEM"), &[], pid, b"hello");
    let frame = crate::modem::Frame {
        channel: "test-ch".into(),
        modulation: 1,
        framing: 2,
        payload: ui.encode(),
        signal: Some(crate::modem::SignalReport {
            level: 0.5,
            noise_floor: 0.25,
            snr_db: 6.0,
            rs_corrections: Some(4),
        }),
        ..Default::default()
    };
    ch._in_tx.send(frame).unwrap();
    drop(ch);
    port.run();
    let heard = futures_util::FutureExt::now_or_never(arrivals.take()).flatten();
    let Some(crate::listener::Told::Arrived(crate::listener::Arrival::Packet(packet))) = heard
    else {
        panic!("no packet arrived");
    };
    let reception = packet.reception.expect("how it was heard");
    assert_eq!((reception.snr_db, reception.corrected), (6.0, Some(4)));
    assert_eq!(reception.mode.unwrap().to_string(), "AFSK1200 FX25");
}

// -- how a frame goes out --

fn sabm(dst: &str, src: &str) -> urf::ax25::codec::Frame {
    urf::ax25::codec::Frame::command_u(
        id(dst),
        id(src),
        Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    )
}

fn sent(out_rx: &mut tokio::sync::mpsc::Receiver<TransmitRequest>) -> (i32, i32) {
    let req = out_rx.try_recv().expect("a frame was given to the modem");
    (req.modulation as i32, req.framing as i32)
}

#[test]
fn a_port_says_its_channel_is_busy_as_its_modem_last_said() {
    let (_in_tx, in_rx) = crossbeam_channel::bounded(1);
    let (out_tx, _out_rx) = tokio::sync::mpsc::channel(1);
    let (channel_tx, channel_rx) = crossbeam_channel::bounded(1);
    let modes_rx = crossbeam_channel::never();
    let handle = PortHandle {
        rx: in_rx,
        tx: out_tx,
        channel_rx,
        modes_rx,
        modem_up: tokio::sync::watch::channel(true).1,
    };
    let (mut port, _switch, _mgmt_rx) = port_on_switch(&PortConfig::for_tests("vhf"), handle);
    port.shutdown.store(true, Ordering::Relaxed);
    let mut busy = Vec::new();
    for report in [Report::Carrier(true), Report::Carrier(false), Report::Sending(true)] {
        channel_tx.send(report).unwrap();
        port.run();
        busy.push(port.mac.busy(Instant::now()).busy);
    }
    assert_eq!(busy, [true, false, true]);
}

#[test]
fn a_port_wakes_its_links_when_its_channel_becomes_clear_and_not_before() {
    let (_in_tx, in_rx) = crossbeam_channel::bounded(1);
    let (out_tx, _out_rx) = tokio::sync::mpsc::channel(1);
    let (channel_tx, channel_rx) = crossbeam_channel::bounded(1);
    let modes_rx = crossbeam_channel::never();
    let handle = PortHandle {
        rx: in_rx,
        tx: out_tx,
        channel_rx,
        modes_rx,
        modem_up: tokio::sync::watch::channel(true).1,
    };
    let (mut port, switch, _mgmt_rx) = port_on_switch(&PortConfig::for_tests("vhf"), handle);
    port.shutdown.store(true, Ordering::Relaxed);
    let (entry, inbox) = switch::LinkEntry::new();
    switch.insert_link(switch::LinkKey::between(num(1), "N7LEM", "VK3XX"), entry);
    let mut woken = Vec::new();
    for report in [
        Report::Carrier(true),
        Report::Carrier(false),
        Report::Sending(true),
        Report::Carrier(true),
        Report::Sending(false),
        Report::Carrier(false),
    ] {
        channel_tx.send(report).unwrap();
        port.run();
        woken.push(inbox.clear.try_iter().count());
    }
    assert_eq!(woken, [0, 1, 0, 0, 0, 1]);
}

#[test]
fn a_frame_is_given_to_the_modem_in_its_mode_and_on_a_wire_in_none() {
    let (port, mut ch) = test_port_channels();
    let il2p = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Il2p };
    let frame = sabm("N7LEM", "VK3XX-1").encode();
    let departs = |mode| {
        let leaving = Leaving { frame: frame.clone(), mode, ..leaving(b"") };
        port.transmit_to_modem(Departure { leaving, skip_persistence: false });
    };
    departs(Some(il2p));
    assert_eq!(sent(&mut ch._out_rx), (2, 3));
    departs(None);
    assert_eq!(sent(&mut ch._out_rx), (0, 0));
}

fn leaving(frame: &'static [u8]) -> Leaving {
    Leaving::for_tests(frame)
}

fn given_in_one_pass(port: &mut Port, ch: &mut TestChannels) -> Vec<(Bytes, bool)> {
    port.shutdown.store(true, Ordering::Relaxed);
    port.run();
    std::iter::from_fn(|| ch._out_rx.try_recv().ok())
        .map(|request| (request.payload, request.skip_persistence))
        .collect()
}

#[test]
fn a_port_under_a_master_gives_the_modem_nothing_until_a_turn_whose_frames_skip_persistence() {
    let (mut port, mut ch) = test_port_channels();
    let [rr, beacon, text] = [&b"rr"[..], b"beacon", b"text"];

    let master = port.mac.master_speaks();
    port.mac.transmit(leaving(beacon));
    assert_eq!(given_in_one_pass(&mut port, &mut ch), []);
    assert!(port.mac.busy(Instant::now()).busy);

    port.mac.take_turn(dama::Turn { answer: vec![leaving(rr)], data: vec![leaving(text)] });
    assert_eq!(
        given_in_one_pass(&mut port, &mut ch),
        [rr, beacon, text].map(|frame| (Bytes::from_static(frame), true))
    );
    assert!(!port.mac.busy(Instant::now()).busy);

    port.mac.transmit(leaving(beacon));
    assert_eq!(given_in_one_pass(&mut port, &mut ch), []);
    drop(master);
    let by_carrier_sense = (Bytes::from_static(beacon), false);
    assert_eq!(given_in_one_pass(&mut port, &mut ch), std::slice::from_ref(&by_carrier_sense));
    port.mac.transmit(leaving(beacon));
    assert_eq!(given_in_one_pass(&mut port, &mut ch), [by_carrier_sense]);
}

const RR_WITH_P_FROM_A_MASTER: [u8; 15] =
    [0xAC, 0x96, 0x66, 0xB0, 0xB0, 0x40, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x41, 0x11];
const RR_WITH_P_UNMARKED: [u8; 15] =
    [0xAC, 0x96, 0x66, 0xB0, 0xB0, 0x40, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, 0x11];
const DM_WITH_F: [u8; 15] =
    [0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60, 0xAC, 0x96, 0x66, 0xB0, 0xB0, 0x40, 0xE1, 0x1F];

fn dama_slave_port() -> (Port, TestChannels) {
    let mut config = PortConfig::for_tests("test");
    config.ax25.dama_slave = Some(DamaSlave { master_silence: Duration::from_secs(180) });
    test_port_channels_as(config)
}

fn in_turn(frame: &'static [u8]) -> (Bytes, bool) {
    (Bytes::from_static(frame), true)
}

fn by_carrier_sense(frame: &'static [u8]) -> (Bytes, bool) {
    (Bytes::from_static(frame), false)
}

#[test]
fn a_masters_poll_for_a_link_that_is_gone_is_a_turn_for_the_dm_and_then_the_beacon_held() {
    let (mut port, mut ch) = dama_slave_port();
    let _master = port.mac.master_speaks();
    port.mac.transmit(leaving(b"beacon"));
    assert_eq!(given_in_one_pass(&mut port, &mut ch), []);

    port.switch.route_frame(num(1), &RR_WITH_P_FROM_A_MASTER);
    assert_eq!(given_in_one_pass(&mut port, &mut ch), [in_turn(&DM_WITH_F), in_turn(b"beacon")]);

    port.mac.transmit(leaving(b"the next beacon"));
    assert_eq!(given_in_one_pass(&mut port, &mut ch), []);
}

#[test]
fn a_masters_poll_for_a_link_that_is_gone_is_a_turn_when_no_link_is_under_a_master() {
    let (mut port, mut ch) = dama_slave_port();
    port.switch.route_frame(num(1), &RR_WITH_P_FROM_A_MASTER);
    assert_eq!(given_in_one_pass(&mut port, &mut ch), [in_turn(&DM_WITH_F)]);

    port.mac.transmit(leaving(b"beacon"));
    assert_eq!(given_in_one_pass(&mut port, &mut ch), [by_carrier_sense(b"beacon")]);
}

#[test]
fn the_dm_for_a_poll_that_is_not_marked_is_held_while_the_port_sends_in_turns() {
    let (mut port, mut ch) = dama_slave_port();
    let master = port.mac.master_speaks();
    port.switch.route_frame(num(1), &RR_WITH_P_UNMARKED);
    assert_eq!(given_in_one_pass(&mut port, &mut ch), []);

    drop(master);
    assert_eq!(given_in_one_pass(&mut port, &mut ch), [by_carrier_sense(&DM_WITH_F)]);
}

#[test]
fn a_port_that_is_no_dama_slave_answers_a_marked_poll_by_carrier_sense() {
    let (mut port, mut ch) = test_port_channels();
    port.switch.route_frame(num(1), &RR_WITH_P_FROM_A_MASTER);
    assert_eq!(given_in_one_pass(&mut port, &mut ch), [by_carrier_sense(&DM_WITH_F)]);
}

type Watching = Subscription<monitor::Event>;

fn seen_sent(watching: &mut Watching) -> Vec<(station::Id, How)> {
    std::iter::from_fn(|| watching.try_recv())
        .map(|told| {
            let Told::Item(monitor::Event::Frame(passed)) = told else {
                panic!("not a frame: {told:?}");
            };
            let urf::monitor::wire::Frame::Ax25(seen) = passed.observed.frame else {
                panic!("not AX.25");
            };
            (seen.frame.dst, passed.observed.how)
        })
        .collect()
}

fn hears_n7lem_and_then_watches(port: &Port) -> Watching {
    port.switch.route_frame(num(1), &sabm("W1AW", "N7LEM").encode());
    port.switch.monitor().subscribe(monitor::Filter::every_frame())
}

fn counted_to_n7lem(port: &Port) -> u64 {
    port.mac.observed(Instant::now())[&id("N7LEM")].sent.frames
}

#[test]
fn a_frame_held_for_a_master_is_seen_and_counted_as_sent_when_its_turn_comes_and_not_before() {
    let (mut port, mut ch) = test_port_channels();
    let mut watching = hears_n7lem_and_then_watches(&port);
    let _master = port.mac.master_speaks();
    ch._switch.transmit_on_port(num(1), &sabm("N7LEM", "VK3XX"), None);
    assert_eq!(given_in_one_pass(&mut port, &mut ch), []);
    assert_eq!((seen_sent(&mut watching), counted_to_n7lem(&port)), (vec![], 0));

    port.mac.take_turn(dama::Turn::default());
    assert_eq!(given_in_one_pass(&mut port, &mut ch), [(sabm("N7LEM", "VK3XX").encode(), true)]);
    let mode = port.mac.mode_to(None, None);
    let sent = vec![(id("N7LEM"), How::Transmitted(mode))];
    assert_eq!((seen_sent(&mut watching), counted_to_n7lem(&port)), (sent, 1));
}

#[test]
fn a_frame_the_modem_has_no_room_for_is_neither_seen_nor_counted_as_sent() {
    let (_in_tx, in_rx) = crossbeam_channel::bounded(1);
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel(1);
    let (mut port, switch, _mgmt_rx) =
        port_on_switch(&PortConfig::for_tests("vhf"), port_handle(in_rx, out_tx));
    let mut watching = hears_n7lem_and_then_watches(&port);
    for _ in 0..2 {
        switch.transmit_on_port(num(1), &sabm("N7LEM", "VK3XX"), None);
    }
    port.shutdown.store(true, Ordering::Relaxed);
    port.run();
    assert!(out_rx.try_recv().is_ok());
    assert!(out_rx.try_recv().is_err(), "the second had no room");
    assert_eq!((seen_sent(&mut watching).len(), counted_to_n7lem(&port)), (1, 1));
}

#[test]
fn a_port_that_sends_what_it_held_wakes_its_links() {
    let (mut port, mut ch) = test_port_channels();
    let (entry, inbox) = switch::LinkEntry::new();
    ch._switch.insert_link(switch::LinkKey::between(num(1), "N7LEM", "VK3XX"), entry);
    let master = port.mac.master_speaks();
    port.mac.transmit(leaving(b"beacon"));
    given_in_one_pass(&mut port, &mut ch);
    assert_eq!(inbox.clear.try_iter().count(), 0);
    drop(master);
    given_in_one_pass(&mut port, &mut ch);
    assert_eq!(inbox.clear.try_iter().count(), 1);
}

#[test]
fn a_port_offers_the_modes_its_modem_last_listed() {
    let (_in_tx, in_rx) = crossbeam_channel::bounded(1);
    let (out_tx, _out_rx) = tokio::sync::mpsc::channel(1);
    let (modes_tx, modes_rx) = crossbeam_channel::bounded(1);
    let handle = PortHandle {
        rx: in_rx,
        tx: out_tx,
        channel_rx: crossbeam_channel::never(),
        modes_rx,
        modem_up: tokio::sync::watch::channel(true).1,
    };
    let (mut port, _switch, _mgmt_rx) = port_on_switch(&PortConfig::for_tests("vhf"), handle);
    port.shutdown.store(true, Ordering::Relaxed);
    let il2p = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
    modes_tx.send(vec![il2p]).unwrap();
    port.run();
    assert!(port.mac.described().offers.offers(il2p));
}

#[test]
fn an_mtu_announced_an_hour_ago_lapses_though_nothing_more_is_heard() {
    use protocol::arngll::beacon::{Beacon, Param, PhyMtu};
    let (_in_tx, in_rx) = crossbeam_channel::bounded(1);
    let (out_tx, _out_rx) = tokio::sync::mpsc::channel(1);
    let (channel_rx, modes_rx) = (crossbeam_channel::never(), crossbeam_channel::never());
    let handle = PortHandle {
        rx: in_rx,
        tx: out_tx,
        channel_rx,
        modes_rx,
        modem_up: tokio::sync::watch::channel(true).1,
    };
    let (mut port, _switch, _mgmt_rx) = port_on_switch(&PortConfig::for_tests("vhf"), handle);
    let mtu = PhyMtu::new(200).unwrap();
    let says = Beacon { protocol: 1, params: vec![Param::PhyMtu(mtu)], nonce: None }.encode();
    let to_all = urf::arngll::HamAddr::BROADCAST;
    let from = urf::arngll::testing::ham("N7LEM");
    let info = protocol::arngll::FrameInfo::data(to_all, from, None)
        .as_type(protocol::arngll::FrameType::Beacon);
    let an_hour_ago = Instant::now() - crate::announced::HOLDS_FOR;
    let changed = port.mac.hear_beacon(&info, &says, an_hour_ago);
    assert_eq!(changed.map(|port| port.largest_frame), Some(172));
    port.shutdown.store(true, Ordering::Relaxed);
    port.run();
    assert_eq!(port.mac.described().largest_frame, 256);
}

// -- Port::new --

#[test]
fn a_mac_says_the_modem_and_channel_it_is_on() {
    let (port, _ch) = test_port_channels();
    assert_eq!(
        port.mac.description(num(1)),
        Description {
            id: num(1),
            name: crate::port::name("test"),
            modem: "tw".into(),
            channel: "test-ch".into(),
        }
    );
}

// -- run loop integration --

#[test]
fn run_loop_processes_frame_from_channel() {
    let (in_tx, in_rx) = crossbeam_channel::bounded(16);
    let (out_tx, _out_rx) = tokio::sync::mpsc::channel(16);

    let config = PortConfig::for_tests("run-test");

    let (mut port, switch, mgmt_rx) = port_on_switch(&config, port_handle(in_rx, out_tx));
    // The node answers only calls a listener registered for.
    let (_listener, calls) = switch.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("VK3XX-1")),
        crate::listener::Ports::Every,
    );

    // Send a SABM frame via the inbound channel, then drop to trigger shutdown.
    let sabm = urf::ax25::codec::Frame::command_u(
        id("VK3XX-1"),
        id("N7LEM"),
        Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    let raw = sabm.encode();

    in_tx
        .send(crate::modem::Frame { channel: "ch".into(), payload: raw, ..Default::default() })
        .unwrap();

    // Drop sender to cause the run loop to exit after processing.
    drop(in_tx);

    // Run the loop -- it processes the frame then exits on disconnect.
    port.run();
    let _session = calls.accept_held();

    // A link entry should have been created in the switch.
    let key: switch::LinkKey = switch::LinkKey::between(crate::port::num(1), "N7LEM", "VK3XX-1");
    assert!(switch.lookup_link(&key).is_some(), "link entry should be created via run loop");

    // A NewLink command should have been sent to management.
    let cmd = mgmt_rx.try_recv().expect("expected NewLink command");
    assert!(matches!(cmd, switch::Command::NewLink { .. }), "expected NewLink command");
}

#[test]
fn a_port_told_to_stop_gives_the_modem_what_was_sent_to_it_first() {
    let (in_tx, in_rx) = crossbeam_channel::bounded(1);
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel(4);
    let (mut port, switch, _mgmt_rx) =
        port_on_switch(&PortConfig::for_tests("vhf"), port_handle(in_rx, out_tx));
    let frames = [sabm("N7LEM", "VK3XX"), sabm("W1AW", "VK3XX"), sabm("KZ2X", "VK3XX")];
    for frame in &frames {
        switch.transmit_on_port(num(1), frame, None);
    }
    port.shutdown.store(true, Ordering::Relaxed);
    port.run();
    drop(in_tx);
    let given = std::iter::from_fn(|| out_rx.try_recv().ok().map(|request| request.payload));
    assert_eq!(given.collect::<Vec<_>>(), frames.map(|frame| frame.encode()));
}

#[test]
fn a_frame_that_waited_too_long_is_not_given_to_the_modem() {
    let (mut port, mut ch) = test_port_channels();
    let now = Instant::now();
    let later = now + Duration::from_secs(60);
    for (frame, waits) in [
        (&b"sent on late"[..], Waits::SentOnUntil(now - Duration::from_secs(1))),
        (b"sent on", Waits::SentOnUntil(later)),
        (b"late hello", Waits::HelloUntil { until: now, went_out: WentOut::default() }),
        (b"hello", Waits::HelloUntil { until: later, went_out: WentOut::default() }),
    ] {
        port.mac.transmit(Leaving { waits, ..leaving(frame) });
    }
    let given = given_in_one_pass(&mut port, &mut ch);
    assert_eq!(given, [(Bytes::from("sent on"), false), (Bytes::from("hello"), false)]);
}

#[test]
fn a_hello_is_given_to_the_modem_with_where_to_say_that_it_went_out() {
    let (port, mut ch) = test_port_channels();
    let went_out = WentOut::default();
    let until = Instant::now() + Duration::from_secs(60);
    let waits = Waits::HelloUntil { until, went_out: went_out.clone() };
    let leaving = Leaving { waits, ..leaving(b"hello") };
    port.transmit_to_modem(Departure { leaving, skip_persistence: false });
    assert!(!went_out.is_told());
    ch._out_rx.try_recv().unwrap().went_out.unwrap().tell();
    assert!(went_out.is_told());
}

#[test]
fn a_port_says_the_hello_of_its_switch_when_it_is_due() {
    let (mut port, mut ch) = test_port_channels();
    port.switch = {
        let (tx, rx) = crossbeam_channel::unbounded();
        port.port_rx = rx;
        let mac = Arc::new(Mac::station_for_tests("vhf", "NJ7P", tx).with_switch("lan"));
        let ports = Arc::new(BTreeMap::from([(port.port_id, Arc::clone(&mac))]));
        port.mac = mac;
        let tree = crate::config::SpanningTree { priority: 128 };
        let (switch, _) = switch::Handle::new(ports, id("NJ7P"));
        switch.with_switches(
            &BTreeMap::from([("lan".into(), tree)]),
            crate::config::DEFAULT_REMEMBER_LINK,
        )
    };
    let given = given_in_one_pass(&mut port, &mut ch);
    assert_eq!(given.len(), 1);
    let (_, payload) = protocol::arngll::FrameInfo::parse(&given[0].0).unwrap();
    let said = protocol::arngll::beacon::MacCommand::parse(payload);
    assert!(matches!(said, Ok(protocol::arngll::beacon::MacCommand::Hello(_))));
}
