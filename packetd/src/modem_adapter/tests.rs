// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;

use super::*;

#[test]
fn a_modem_came_back_only_after_it_was_seen_down() {
    let mut seen_down = false;
    assert!(!came_back(&mut seen_down, true));
    assert!(!came_back(&mut seen_down, true));
    assert!(!came_back(&mut seen_down, false));
    assert!(seen_down);
    assert!(!came_back(&mut seen_down, false));
    assert!(came_back(&mut seen_down, true));
    assert!(!seen_down);
    assert!(!came_back(&mut seen_down, true));
}

#[test]
fn demux_dispatches_to_correct_port() {
    let (tx_a, rx_a) = crossbeam_channel::bounded(4);
    let (tx_b, rx_b) = crossbeam_channel::bounded(4);
    let mut senders = HashMap::new();
    senders.insert(crate::config::ChannelName::from("2m"), tx_a);
    senders.insert(crate::config::ChannelName::from("70cm"), tx_b);

    let frame_a = modem_api::Frame {
        channel: "2m".into(),
        ..Default::default()
    };
    let frame_b = modem_api::Frame {
        channel: "70cm".into(),
        ..Default::default()
    };
    let frame_unknown = modem_api::Frame {
        channel: "unknown".into(),
        ..Default::default()
    };

    demux_frame(&senders, frame_a);
    demux_frame(&senders, frame_b);
    demux_frame(&senders, frame_unknown); // should be dropped, not panic

    assert_eq!(rx_a.try_recv().unwrap().channel, "2m");
    assert_eq!(rx_b.try_recv().unwrap().channel, "70cm");
    assert!(rx_a.try_recv().is_err()); // no more
    assert!(rx_b.try_recv().is_err()); // no more
}

#[test]
fn demux_drops_frame_when_channel_full() {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let mut senders = HashMap::new();
    senders.insert(crate::config::ChannelName::from("2m"), tx);

    // Fill the channel.
    let frame1 = modem_api::Frame {
        channel: "2m".into(),
        ..Default::default()
    };
    demux_frame(&senders, frame1);

    // This should be dropped (channel full), not panic.
    let frame2 = modem_api::Frame {
        channel: "2m".into(),
        payload: Bytes::from_static(&[0xff]),
        ..Default::default()
    };
    demux_frame(&senders, frame2);

    // Only the first frame should be present.
    assert_eq!(rx.try_recv().unwrap().payload, Vec::<u8>::new());
    assert!(rx.try_recv().is_err());
}

#[test]
fn demux_drops_frame_when_receiver_disconnected() {
    let (tx, rx) = crossbeam_channel::bounded(4);
    let mut senders = HashMap::new();
    senders.insert(crate::config::ChannelName::from("2m"), tx);

    // Drop the receiver to simulate disconnect.
    drop(rx);

    // Should not panic.
    let frame = modem_api::Frame {
        channel: "2m".into(),
        ..Default::default()
    };
    demux_frame(&senders, frame);
}

// --- Oversized frame guard ---

#[test]
fn demux_drops_oversized_frame() {
    let (tx, rx) = crossbeam_channel::bounded(4);
    let mut senders = HashMap::new();
    senders.insert(crate::config::ChannelName::from("2m"), tx);

    let frame = modem_api::Frame {
        channel: "2m".into(),
        payload: Bytes::from(vec![0u8; super::MAX_RAW_FRAME_SIZE + 1]),
        ..Default::default()
    };
    demux_frame(&senders, frame);

    assert!(rx.try_recv().is_err(), "oversized frame should be dropped");
}

#[test]
fn demux_accepts_max_size_frame() {
    let (tx, rx) = crossbeam_channel::bounded(4);
    let mut senders = HashMap::new();
    senders.insert(crate::config::ChannelName::from("2m"), tx);

    let frame = modem_api::Frame {
        channel: "2m".into(),
        payload: Bytes::from(vec![0u8; super::MAX_RAW_FRAME_SIZE]),
        ..Default::default()
    };
    demux_frame(&senders, frame);

    assert!(
        rx.try_recv().is_ok(),
        "frame at max size should be accepted"
    );
}

// --- Backoff ---

#[test]
fn a_retry_waits_between_a_tenth_of_a_second_and_the_cap_and_starts_over_on_reset() {
    let max = Duration::from_secs(5);
    let mut b = retrying(max);
    let first = wait_of(&mut b);
    assert!(
        (Duration::from_millis(50)..=Duration::from_millis(150)).contains(&first),
        "a tenth of a second, give or take the jitter: {first:?}"
    );
    for _ in 0..20 {
        assert!(
            wait_of(&mut b) <= max + max / 2,
            "never more than the cap and its jitter"
        );
    }
    assert!(
        wait_of(&mut b) >= max / 2,
        "at the cap, give or take the jitter"
    );
    b.reset();
    assert!(wait_of(&mut b) <= Duration::from_millis(150), "starts over");
}

// --- TransmitRequest ---

#[test]
fn transmit_request_fields() {
    let req = TransmitRequest {
        modulation: modem_api::Modulation::Afsk1200,
        framing: modem_api::Framing::Fx25,
        payload: bytes::Bytes::from_static(&[0xDE, 0xAD]),
    };
    assert_eq!(req.modulation, modem_api::Modulation::Afsk1200);
    assert_eq!(req.framing, modem_api::Framing::Fx25);
    assert_eq!(&req.payload[..], &[0xDE, 0xAD]);
}

const TWO_MODEMS: &str = r#"
node {
callsign "VK3XX"
hamaddr "VK3XX"
}
sessions {
address tcp "127.0.0.1" 50052
}
modem "tw" {
address url "http://127.0.0.1:50051"
}
modem "udp" {
address url "http://[::1]:50061"
}
port "vhf" {
modem "tw"
channel "2m"
modulation "AFSK1200"
framing "HDLC"
}
port "uhf" {
modem "tw"
channel "70cm"
modulation "G3RUH9600"
framing "HDLC"
}
port "axip" {
modem "udp"
channel "vk2rza"
modulation "AFSK1200"
framing "HDLC"
}
"#;

#[test]
fn a_modem_spec_groups_the_ports_on_each_modem() {
    let config = crate::config::Config::parse(TWO_MODEMS).unwrap();
    let ports = |spec: &ModemSpec| {
        spec.ports
            .iter()
            .map(|p| (p.name.to_string(), p.channel.to_string()))
            .collect::<Vec<_>>()
    };
    let specs = specs(&config);
    assert_eq!(
        specs
            .iter()
            .map(|m| (&*m.name, m.address.to_string(), ports(m)))
            .collect::<Vec<_>>(),
        [
            (
                "tw",
                "http://127.0.0.1:50051/".to_owned(),
                vec![
                    ("uhf".to_owned(), "70cm".to_owned()),
                    ("vhf".to_owned(), "2m".to_owned())
                ]
            ),
            (
                "udp",
                "http://[::1]:50061/".to_owned(),
                vec![("axip".to_owned(), "vk2rza".to_owned())]
            ),
        ]
    );
}

#[test]
fn port_spec_fields() {
    let spec = PortSpec {
        name: "vhf".into(),
        channel: "2m".into(),
    };
    assert_eq!(spec.name, "vhf");
    assert_eq!(spec.channel, "2m");
}
