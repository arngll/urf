// SPDX-License-Identifier: MIT

use super::*;
use bytes::Bytes;
use std::time::Instant;

#[test]
fn which_frames_are_lost_is_decided_by_the_seed_and_nothing_else() {
    // Seed 1, channel 0, a third lost: the same run loses the same
    // frames, and another seed loses others.
    let first: Vec<bool> = (0..12).map(|nth| lost(1, 0, nth, 1.0 / 3.0)).collect();
    assert_eq!(
        first,
        (0..12)
            .map(|nth| lost(1, 0, nth, 1.0 / 3.0))
            .collect::<Vec<_>>()
    );
    assert!(first.iter().any(|l| *l) && !first.iter().all(|l| *l));
    let other: Vec<bool> = (0..12).map(|nth| lost(2, 0, nth, 1.0 / 3.0)).collect();
    assert_ne!(first, other);
    // Nothing is lost at 0, everything at 1.
    assert!((0..100).all(|nth| !lost(7, 0, nth, 0.0)));
    assert!((0..100).all(|nth| lost(7, 0, nth, 1.0)));
    // About a third, over many.
    let share = (0..3000).filter(|nth| lost(3, 1, *nth, 1.0 / 3.0)).count();
    assert!((900..=1100).contains(&share), "{share} of 3000");
}

#[test]
fn a_frame_is_heard_on_its_channel_and_on_those_linked_to_it_as_theirs() {
    let names = ["2m".to_owned(), "70cm".to_owned(), "23cm".to_owned()];
    let links = [("2m".to_owned(), "70cm".to_owned())];
    let channels = Channels::new(&names, &[], &[], &[], &links, Duration::ZERO).unwrap();
    assert_eq!(
        channels.audience("2m").collect::<Vec<_>>(),
        vec!["2m", "70cm"]
    );
    assert_eq!(
        channels.audience("70cm").collect::<Vec<_>>(),
        vec!["70cm", "2m"]
    );
    assert_eq!(channels.audience("23cm").collect::<Vec<_>>(), vec!["23cm"]);

    let mut on_70cm = channels.named("70cm").unwrap().listeners.subscribe();
    let mut on_23cm = channels.named("23cm").unwrap().listeners.subscribe();
    channels.deliver(&OnAir {
        from: Connection::from(1),
        frame: modem::Frame {
            channel: "2m".into(),
            modulation: 0,
            framing: 0,
            payload: Bytes::from_static(&[1, 2, 3]),
            signal: None,
            timestamp_ns: 0,
        },
    });
    let heard = on_70cm.try_recv().expect("heard through the link");
    assert_eq!(
        heard.frame.channel, "70cm",
        "heard as the listener's own channel"
    );
    assert_eq!(heard.frame.payload, vec![1, 2, 3]);
    assert!(on_23cm.try_recv().is_err(), "23cm is not linked");
}

#[test]
fn duplicates_and_jitter_are_decided_by_the_seed_and_each_draw_is_its_own() {
    let twice: Vec<bool> = (0..12).map(|nth| duplicated(1, 0, nth, 0.5)).collect();
    assert_eq!(
        twice,
        (0..12)
            .map(|nth| duplicated(1, 0, nth, 0.5))
            .collect::<Vec<_>>()
    );
    assert!(twice.iter().any(|d| *d) && !twice.iter().all(|d| *d));
    assert!((0..100).all(|nth| !duplicated(7, 0, nth, 0.0)));
    assert!((0..100).all(|nth| duplicated(7, 0, nth, 1.0)));
    // Losing and duplicating are different draws of the same frame.
    let lost_half: Vec<bool> = (0..64).map(|nth| lost(3, 1, nth, 0.5)).collect();
    let twice_half: Vec<bool> = (0..64).map(|nth| duplicated(3, 1, nth, 0.5)).collect();
    assert_ne!(lost_half, twice_half);

    let air = Impairments {
        delay: Duration::from_millis(10),
        jitter: Duration::from_millis(100),
        ..Impairments::default()
    };
    let waits: Vec<Duration> = (0..8).map(|nth| air.wait(5, 0, nth, 0)).collect();
    assert_eq!(
        waits,
        (0..8).map(|nth| air.wait(5, 0, nth, 0)).collect::<Vec<_>>()
    );
    assert!(
        waits
            .iter()
            .all(|w| (Duration::from_millis(10)..Duration::from_millis(110)).contains(w))
    );
    assert!(
        waits.windows(2).any(|w| w[0] > w[1]),
        "some frame overtakes another"
    );
    assert_ne!(
        air.wait(5, 0, 3, 0),
        air.wait(5, 0, 3, 1),
        "a copy waits its own jitter"
    );
    let still = Impairments {
        delay: Duration::from_millis(10),
        ..Impairments::default()
    };
    assert!((0..8).all(|nth| still.wait(5, 0, nth, 0) == Duration::from_millis(10)));
}

#[tokio::test]
async fn frames_on_the_air_hold_the_carrier_up_and_a_shorter_wait_overtakes_a_longer_one() {
    let names = ["2m".to_owned()];
    let channels = Channels::new(&names, &[], &[], &[], &[], Duration::ZERO).unwrap();
    let ether = Ether::new(channels, 1);
    let channel = ether.channels.named("2m").unwrap();
    let mut heard = channel.listeners.subscribe();
    let mut carrier = channel.carrier.subscribe();
    let frame = |byte: u8| OnAir {
        from: Connection::from(1),
        frame: modem::Frame {
            channel: "2m".into(),
            modulation: 0,
            framing: 0,
            payload: Bytes::from(vec![byte]),
            signal: None,
            timestamp_ns: 0,
        },
    };
    let start = Instant::now();
    ether.deliver_after(channel, frame(1), Duration::from_millis(80));
    ether.deliver_after(channel, frame(2), Duration::from_millis(20));
    carrier.changed().await.unwrap();
    assert!(*carrier.borrow_and_update(), "up while frames wait");
    let mut order = Vec::new();
    for _ in 0..2 {
        order.push(heard.recv().await.unwrap().frame.payload[0]);
    }
    assert_eq!(order, vec![2, 1], "the shorter wait arrives first");
    assert!(
        start.elapsed() >= Duration::from_millis(80),
        "not before its wait"
    );
    carrier.changed().await.unwrap();
    assert!(!*carrier.borrow_and_update(), "down once the air is clear");
    ether.deliver_after(channel, frame(3), Duration::ZERO);
    assert_eq!(
        heard.recv().await.unwrap().frame.payload,
        vec![3],
        "delivered now"
    );
    assert!(
        !*carrier.borrow(),
        "nothing waited, so the carrier stayed down"
    );
}

#[tokio::test]
async fn what_a_station_transmits_is_heard_by_the_others_and_not_by_itself() {
    let names = ["2m".to_owned()];
    let channels = Channels::new(&names, &[], &[], &[], &[], Duration::ZERO).unwrap();
    let ether = Ether::new(channels, 1);
    let on = |connection: u64| {
        let mut request = Request::new(modem::ReceiveRequest {});
        request
            .extensions_mut()
            .insert(Connection::from(connection));
        request
    };
    let mut one = ether.receive_frames(on(1)).await.unwrap().into_inner();
    let mut two = ether.receive_frames(on(2)).await.unwrap().into_inner();

    let mut transmit = Request::new(modem::TransmitRequest {
        channel: "2m".into(),
        modulation: 0,
        framing: 0,
        payload: Bytes::from_static(&[7]),
    });
    transmit.extensions_mut().insert(Connection::from(1));
    ether.transmit(transmit).await.unwrap();

    assert_eq!(
        two.next().await.unwrap().unwrap().payload,
        vec![7],
        "the other station hears it"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), one.next())
            .await
            .is_err(),
        "the one that transmitted does not hear itself"
    );
}
