// SPDX-License-Identifier: ISC

use super::*;
use urf::arngll::testing::ham;

fn policy(interval: Option<Duration>) -> PortArngll {
    PortArngll {
        beacon_interval: interval,
        protocol: 90,
        network_name: NetworkName::new("TEST"),
        ..PortArngll::default()
    }
}

fn beacon_of((frame, says): &(FrameInfo, Vec<u8>)) -> (FrameInfo, Beacon) {
    (frame.clone(), Beacon::parse(says).unwrap())
}

fn between(src: &str, dst: &str) -> Ends {
    Ends { src: ham(src), dst: ham(dst), relay: None }
}

fn to_all() -> Ends {
    Ends { src: ham("VK3XX"), dst: HamAddr::BROADCAST, relay: None }
}

#[test]
fn a_port_that_beacons_sends_one_every_interval_from_its_address_to_all_nodes() {
    let start = Instant::now();
    let beacons = Beacons::new(&policy(Some(Duration::from_secs(60))), start);
    assert_eq!(beacons.until_due(start), Some(Duration::from_secs(60)));
    assert!(beacons.due(start, Some(ham("VK3XX"))).is_none());
    let at = start + Duration::from_secs(60);
    let bytes = beacons.due(at, Some(ham("VK3XX"))).expect("a beacon");
    let (frame, beacon) = beacon_of(&bytes);
    assert_eq!(frame.frame_type(), FrameType::Beacon);
    assert_eq!(frame.dst(), HamAddr::BROADCAST);
    assert_eq!(frame.src(), ham("VK3XX"));
    assert_eq!(
        beacon,
        Beacon {
            protocol: 90,
            params: vec![
                Param::Caps(Caps::RELAY),
                Param::NetworkName(NetworkName::new("TEST").unwrap()),
            ],
            nonce: None,
        }
    );
    // The next is an interval later.
    assert!(beacons.due(at, Some(ham("VK3XX"))).is_none());
    assert_eq!(beacons.until_due(at), Some(Duration::from_secs(60)));
}

#[test]
fn a_port_that_does_not_beacon_still_answers_a_request_echoing_its_nonce() {
    let start = Instant::now();
    let beacons = Beacons::new(&policy(None), start);
    assert_eq!(beacons.until_due(start), None);
    let nonce = Nonce::new(&[1, 2, 3, 4]).unwrap();
    beacons.asked(start, Duration::from_millis(40), to_all(), Some(nonce.clone()));
    assert_eq!(beacons.until_due(start), Some(Duration::from_millis(40)));
    assert!(beacons.due(start + Duration::from_millis(39), Some(ham("VK3XX"))).is_none());
    let bytes =
        beacons.due(start + Duration::from_millis(40), Some(ham("VK3XX"))).expect("the answer");
    let (_, beacon) = beacon_of(&bytes);
    assert_eq!(beacon.nonce, Some(nonce));
    assert_eq!(beacons.until_due(start + Duration::from_secs(1)), None);
}

#[test]
fn a_request_asked_sooner_wins_and_the_backoff_is_within_bounds_and_spread() {
    let start = Instant::now();
    let beacons = Beacons::new(&policy(None), start);
    beacons.asked(start, Duration::from_millis(90), to_all(), None);
    beacons.asked(start, Duration::from_millis(10), to_all(), Some(Nonce::new(&[9]).unwrap()));
    assert_eq!(beacons.until_due(start), Some(Duration::from_millis(10)));
    beacons.asked(start, Duration::from_millis(50), to_all(), None);
    assert_eq!(beacons.until_due(start), Some(Duration::from_millis(10)));

    for request in [0u16, 1, 0xBEEF, 0xFFFF] {
        assert!(backoff(request, ham("VK3XX")) <= MAX_BACKOFF);
    }
    assert_ne!(backoff(0xBEEF, ham("VK3XX")), backoff(0xBEEF, ham("N7LEM")));
    assert_eq!(backoff(0xBEEF, ham("VK3XX")), backoff(0xBEEF, ham("VK3XX")));
}

#[test]
fn an_answer_to_one_station_goes_to_it_and_leaves_what_is_due_to_the_others() {
    let start = Instant::now();
    let beacons = Beacons::new(&policy(Some(Duration::from_secs(60))), start);
    let nonce = |octet| Some(Nonce::new(&[octet]).unwrap());
    let at = start + Duration::from_secs(60);
    beacons.asked(start, Duration::from_secs(60), to_all(), nonce(1));
    beacons.asked(start, Duration::ZERO, between("VK3XX", "N7LEM"), nonce(2));
    beacons.asked(start, Duration::from_secs(1), between("VK3XX", "W1AW"), nonce(3));

    let sent = || {
        let (frame, beacon) = beacon_of(&beacons.due(at, Some(ham("VK3XX")))?);
        Some((frame.dst(), beacon.nonce))
    };
    assert_eq!(sent(), Some((ham("N7LEM"), nonce(2))));
    assert_eq!(sent(), Some((ham("W1AW"), nonce(3))));
    assert_eq!(sent(), Some((HamAddr::BROADCAST, nonce(1))));
    assert_eq!(sent(), None);
    assert_eq!(beacons.until_due(at), Some(Duration::from_secs(60)));
}

#[test]
fn an_answer_is_from_the_address_asked_on_a_port_with_an_address_of_its_own_or_none() {
    let start = Instant::now();
    let beacons = Beacons::new(&policy(None), start);
    beacons.asked(start, Duration::ZERO, between("KZ2X", "N7LEM"), None);
    beacons.asked(start, Duration::from_millis(1), between("NJ7P", "N7LEM"), None);
    let at = start + Duration::from_millis(1);
    let sent = |us| {
        let (frame, _) = beacons.due(at, us)?;
        Some((frame.src(), frame.dst()))
    };
    assert_eq!(sent(Some(ham("VK3XX"))), Some((ham("KZ2X"), ham("N7LEM"))));
    assert_eq!(sent(None), Some((ham("NJ7P"), ham("N7LEM"))));
    assert_eq!(sent(None), None);
}

#[test]
fn an_answer_goes_through_the_relay_that_the_request_came_through() {
    use protocol::arngll::Direction;
    let start = Instant::now();
    let beacons = Beacons::new(&policy(None), start);
    let direct = between("VK3XX", "N7LEM");
    let relayed = Ends { relay: Some(ham("W1AW")), ..direct };
    beacons.asked(start, Duration::ZERO, relayed, None);
    beacons.asked(start, Duration::from_millis(1), direct, None);
    let at = start + Duration::from_millis(1);
    let relay = || Some(beacons.due(at, None)?.0.relay());
    assert_eq!(relay(), Some(Some((ham("W1AW"), Direction::Inbound))));
    assert_eq!(relay(), Some(None));
    assert_eq!(relay(), None);
}
