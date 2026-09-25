// SPDX-License-Identifier: MIT

use super::*;

fn addr(s: &str) -> HamAddr {
    HamAddr::try_from_callsign(s).unwrap()
}

fn policy(interval: Option<Duration>) -> PortArngll {
    PortArngll {
        beacon_interval: interval,
        protocol: 90,
        network_name: Some("TEST".into()),
        netid: Some(0x1337),
        ..PortArngll::default()
    }
}

fn beacon_of((frame, says): &(FrameInfo, Vec<u8>)) -> (FrameInfo, Beacon) {
    (frame.clone(), Beacon::parse(says).unwrap())
}

#[test]
fn a_port_that_beacons_sends_one_every_interval_from_its_address_to_all_nodes() {
    let start = Instant::now();
    let beacons = Beacons::new(&policy(Some(Duration::from_secs(60))), start);
    assert_eq!(beacons.until_due(start), Some(Duration::from_secs(60)));
    assert!(beacons.due(start, addr("VK3XX")).is_none());
    let at = start + Duration::from_secs(60);
    let bytes = beacons.due(at, addr("VK3XX")).expect("a beacon");
    let (frame, beacon) = beacon_of(&bytes);
    assert_eq!(frame.frame_type(), FrameType::Beacon);
    assert_eq!(frame.dst(), HamAddr::BROADCAST);
    assert_eq!(frame.src(), addr("VK3XX"));
    assert_eq!(frame.network_id(), Some(NetworkId::new(0x1337)));
    assert_eq!(
        beacon,
        Beacon {
            protocol: 90,
            params: vec![Param::Caps(Caps::RELAY), Param::NetworkName("TEST".into()),],
            nonce: None,
        }
    );
    // The next is an interval later.
    assert!(beacons.due(at, addr("VK3XX")).is_none());
    assert_eq!(beacons.until_due(at), Some(Duration::from_secs(60)));
}

#[test]
fn a_port_that_does_not_beacon_still_answers_a_request_echoing_its_nonce() {
    let start = Instant::now();
    let beacons = Beacons::new(&policy(None), start);
    assert_eq!(beacons.until_due(start), None);
    let nonce = Nonce::new(&[1, 2, 3, 4]).unwrap();
    beacons.asked(start, Duration::from_millis(40), Some(nonce.clone()));
    assert_eq!(beacons.until_due(start), Some(Duration::from_millis(40)));
    assert!(
        beacons
            .due(start + Duration::from_millis(39), addr("VK3XX"))
            .is_none()
    );
    let bytes = beacons
        .due(start + Duration::from_millis(40), addr("VK3XX"))
        .expect("the answer");
    let (_, beacon) = beacon_of(&bytes);
    assert_eq!(beacon.nonce, Some(nonce));
    assert_eq!(beacons.until_due(start + Duration::from_secs(1)), None);
}

#[test]
fn a_request_asked_sooner_wins_and_the_backoff_is_within_bounds_and_spread() {
    let start = Instant::now();
    let beacons = Beacons::new(&policy(None), start);
    beacons.asked(start, Duration::from_millis(90), None);
    beacons.asked(
        start,
        Duration::from_millis(10),
        Some(Nonce::new(&[9]).unwrap()),
    );
    assert_eq!(beacons.until_due(start), Some(Duration::from_millis(10)));
    beacons.asked(start, Duration::from_millis(50), None);
    assert_eq!(beacons.until_due(start), Some(Duration::from_millis(10)));

    for request in [0u16, 1, 0xBEEF, 0xFFFF] {
        assert!(backoff(request, addr("VK3XX")) <= MAX_BACKOFF);
    }
    assert_ne!(
        backoff(0xBEEF, addr("VK3XX")),
        backoff(0xBEEF, addr("N7LEM"))
    );
    assert_eq!(
        backoff(0xBEEF, addr("VK3XX")),
        backoff(0xBEEF, addr("VK3XX"))
    );
}
