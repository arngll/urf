// SPDX-License-Identifier: ISC

use super::*;

fn id(call: &str) -> station::Id {
    station::Id::try_from(call).unwrap()
}

fn ui(port: port::Id) -> Datagram {
    Datagram {
        port,
        addressing: Addressing::Ax25 {
            src: id("N7LEM"),
            dst: id("APRS"),
            via: vec![id("WIDE1-1")],
            pid: Pid::NoLayer3,
        },
        payload: Bytes::from_static(b"hi"),
        at_unix_ms: 0,
    }
}

#[test]
fn a_subscriber_hears_what_its_filter_admits_and_nothing_else() {
    let subscribers = Subscribers::default();
    let mut everything = subscribers.subscribe(Filter {
        protocols: BTreeSet::new(),
        ports: Ports::Every,
    });
    let mut arngll_only = subscribers.subscribe(Filter {
        protocols: [Protocol::Arngll].into_iter().collect(),
        ports: Ports::Every,
    });
    let mut port_two = subscribers.subscribe(Filter {
        protocols: BTreeSet::new(),
        ports: Ports::named([port::Id::num(2)]),
    });
    subscribers.publish(&ui(port::Id::num(1)), "test");
    assert_eq!(everything.try_recv().ok(), Some(ui(port::Id::num(1))));
    assert!(arngll_only.try_recv().is_err(), "a UI frame is not ARNGLL");
    assert!(port_two.try_recv().is_err(), "port 1 is not port 2");
}

#[test]
fn a_subscriber_that_went_away_is_forgotten() {
    let subscribers = Subscribers::default();
    let gone = subscribers.subscribe(Filter {
        protocols: BTreeSet::new(),
        ports: Ports::Every,
    });
    drop(gone);
    subscribers.publish(&ui(port::Id::num(1)), "test");
    assert!(!subscribers.any());
}
