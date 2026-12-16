// SPDX-License-Identifier: ISC

use super::*;
use protocol::ax25::Unnumbered;
use std::collections::BTreeMap;
use std::num::NonZeroU32;

use crate::config::PortConfig;
use crate::port::{Description, num};

use urf::types::arngll::HamAddr;
use urf::types::arngll::testing::ham;
use urf::types::station::testing::id;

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
            Mac::configured_as(config, id("VK3XX"), ham("VK3XX"), BTreeMap::new(), port_tx)
                .unwrap(),
        );
        let mut ports = BTreeMap::new();
        ports.insert(num(1), Arc::clone(&mac));
        let switch = switch::Handle::new(Arc::new(ports), id("NJ7P"), mgmt_tx);
        let shutdown = Arc::new(AtomicBool::new(false));
        let mut port = Port::new(
            num(1),
            mac,
            config,
            PortHandle { rx: in_rx, tx: out_tx, dcd_rx: crossbeam_channel::bounded(1).1 },
            Arc::clone(&shutdown),
            SwitchPort { switch, port_rx },
        );
        let thread = std::thread::spawn(move || port.run());
        Self { heard, given, shutdown, thread }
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
    let mut config = PortConfig::for_tests("vhf");
    config.arngll.beacon_interval = Some(Duration::from_millis(50));
    config.arngll.protocol = 90;
    let mut running = Running::start(&config);

    // The periodic beacon, from the port's address to all nodes.
    let sent = running.next_given().expect("a beacon");
    let (frame, payload) = protocol::arngll::FrameInfo::parse(&sent.payload).unwrap();
    assert_eq!(frame.frame_type(), protocol::arngll::FrameType::Beacon);
    assert_eq!(frame.src(), ham("VK3XX"));
    assert_eq!(frame.dst(), HamAddr::BROADCAST);
    assert_eq!(protocol::arngll::beacon::Beacon::parse(payload).unwrap().protocol, 90);

    // A request to us, off the air: answered with the nonce.
    let nonce = protocol::arngll::beacon::Nonce::new(&[7, 7, 7]).unwrap();
    let request = protocol::arngll::FrameInfo::data(ham("VK3XX"), ham("N7LEM"), None)
        .as_type(protocol::arngll::FrameType::MacCommand)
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
    assert_eq!(mac.baud_rate().get(), 64000);
    assert_eq!(transmission(&config.medium), None, "a wire asks for no modulation");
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
    PortHandle { rx, tx, dcd_rx: crossbeam_channel::bounded(1).1 }
}

fn port_on_switch(
    config: &PortConfig,
    handle: PortHandle,
    mgmt_tx: crossbeam_channel::Sender<switch::Command>,
) -> (Port, switch::Handle) {
    // Build a switch::Handle with a port transmit channel.
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let mac = Arc::new(
        Mac::configured_as(config, id("VK3XX"), ham("VK3XX"), BTreeMap::new(), port_tx).unwrap(),
    );

    // Register the Mac in the switch so route_frame can find it.
    let mut ports = BTreeMap::new();
    ports.insert(num(1), Arc::clone(&mac));
    let switch = switch::Handle::new(Arc::new(ports), id("NJ7P"), mgmt_tx);

    let switch_port = SwitchPort { switch: switch.clone(), port_rx };
    let port =
        Port::new(num(1), mac, config, handle, Arc::new(AtomicBool::new(false)), switch_port);
    (port, switch)
}

fn test_port_channels() -> (Port, TestChannels) {
    let (in_tx, in_rx) = crossbeam_channel::bounded(HEARD_STATIONS.get() + 16);
    let (out_tx, out_rx) = tokio::sync::mpsc::channel(16);

    let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();

    let config = PortConfig { channel: "test-ch".into(), ..PortConfig::for_tests("test") };

    let (port, switch) = port_on_switch(&config, port_handle(in_rx, out_tx), mgmt_tx);
    (port, TestChannels { _in_tx: in_tx, _out_rx: out_rx, _switch: switch, _mgmt_rx: mgmt_rx })
}

#[test]
fn what_the_modem_says_of_a_frame_goes_with_it() {
    let (mut port, ch) = test_port_channels();
    let vk3xx = crate::listener::Address::Station(id("VK3XX-9"));
    let every = crate::listener::Ports::Every;
    let (_id, arrivals) = port.switch.listeners().open(crate::listener::Kind::Ax25, vk3xx, every);
    let pid = urf_protocol::ax25::Pid::NoLayer3;
    let ui = protocol::ax25::Frame::ui(id("VK3XX-9"), id("N7LEM"), &[], pid, b"hello");
    let frame = crate::modem::Frame {
        channel: "test-ch".into(),
        modulation: 1,
        framing: 2,
        payload: ui.encode(),
        signal: Some(crate::modem::SignalReport {
            level: 0.5,
            noise_floor: 0.25,
            snr_db: 6.0,
            rs_corrections: 4,
        }),
        ..Default::default()
    };
    ch._in_tx.send(frame).unwrap();
    drop(ch);
    port.run();
    let heard = futures_util::FutureExt::now_or_never(arrivals.take()).flatten();
    let Some(crate::listener::Arrival::Packet(packet)) = heard else {
        panic!("no packet arrived");
    };
    let reception = packet.reception.expect("how it was heard");
    assert_eq!((reception.snr_db, reception.corrected), (6.0, Some(4)));
    assert_eq!(reception.mode.unwrap().to_string(), "AFSK1200 FX25");
}

// -- how a frame goes out --

fn sabm(dst: &str, src: &str) -> Bytes {
    protocol::ax25::Frame::command_u(
        id(dst),
        id(src),
        Unnumbered::Sabm,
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
    drop(std::mem::replace(&mut ch._in_tx, crossbeam_channel::bounded(1).0));
    port.run();
    drain(&mut ch._out_rx);

    port.transmit_to_modem(sabm("N7LEM", "VK3XX-1"));
    assert_eq!(sent(&mut ch._out_rx), (1, 3), "N7LEM was last heard in IL2P");
    port.transmit_to_modem(sabm("VK2DOT", "VK3XX-1"));
    assert_eq!(sent(&mut ch._out_rx), (2, 1), "VK2DOT was last heard in HDLC at 9600");
    port.transmit_to_modem(sabm("W1AW", "VK3XX-1"));
    assert_eq!(sent(&mut ch._out_rx), (1, 1), "a station never heard gets the port's own");
}

#[test]
fn a_modem_that_does_not_say_how_it_heard_leaves_the_port_its_choice() {
    let (mut port, mut ch) = test_port_channels();
    heard(&ch._in_tx, "N7LEM", 0, 0);
    heard(&ch._in_tx, "VK2DOT", 0, 3);
    heard(&ch._in_tx, "W1AW", 2, 0);
    drop(std::mem::replace(&mut ch._in_tx, crossbeam_channel::bounded(1).0));
    port.run();
    drain(&mut ch._out_rx);

    port.transmit_to_modem(sabm("N7LEM", "VK3XX-1"));
    assert_eq!(sent(&mut ch._out_rx), (1, 1));
    port.transmit_to_modem(sabm("VK2DOT", "VK3XX-1"));
    assert_eq!(sent(&mut ch._out_rx), (1, 3), "the framing was said, the modulation was not");
    port.transmit_to_modem(sabm("W1AW", "VK3XX-1"));
    assert_eq!(sent(&mut ch._out_rx), (2, 1), "the modulation was said, the framing was not");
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
    let handle = PortHandle { rx: in_rx, tx: out_tx, dcd_rx };
    let (mut port, _switch) = port_on_switch(&PortConfig::for_tests("vhf"), handle, mgmt_tx);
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
    drop(std::mem::replace(&mut ch._in_tx, crossbeam_channel::bounded(1).0));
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
    let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();

    let config = PortConfig::for_tests("run-test");

    let (mut port, switch) = port_on_switch(&config, port_handle(in_rx, out_tx), mgmt_tx);
    // The node answers only calls a listener registered for.
    let (_listener, calls) = switch.listeners().register(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("VK3XX-1")),
        crate::listener::Ports::Every,
        std::num::NonZeroUsize::new(4).unwrap(),
    );

    // Send a SABM frame via the inbound channel, then drop to trigger shutdown.
    let sabm = protocol::ax25::Frame::command_u(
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
    let key: switch::LinkKey = (id("N7LEM"), id("VK3XX-1"));
    assert!(switch.lookup_link(&key).is_some(), "link entry should be created via run loop");

    // A NewLink command should have been sent to management.
    let cmd = mgmt_rx.try_recv().expect("expected NewLink command");
    assert!(matches!(cmd, switch::Command::NewLink { .. }), "expected NewLink command");
}
