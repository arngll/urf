// SPDX-License-Identifier: MIT

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use protocol::ax25::Pid;
use protocol::station;

use super::*;
use crate::listener::{Address, Kind, Ports};

fn id(call: &str) -> station::Id {
    station::Id::try_from(call).expect("a callsign")
}

/// Wait for the next thing a session is told, off the runtime.
fn next(session: &mut session::Session) -> Received {
    testkit::polled(Duration::from_secs(5), || session.try_recv())
        .expect("the loopback said nothing")
}

/// A switch with no ports at all: a loopback needs none.
fn switchboard() -> switch::Handle {
    let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
    switch::Handle::new(Arc::new(BTreeMap::new()), id("NJ7P"), mgmt_tx)
}

#[test]
fn what_each_end_writes_reaches_the_other() {
    let switch = switchboard();
    let (_listener, calls) = switch.listeners().register(
        Kind::Ax25,
        Address::Station(id("NJ7P-1")),
        Ports::Every,
        std::num::NonZeroUsize::new(4).unwrap(),
    );

    let mut caller = serve(&switch, (id("NJ7P"), id("NJ7P-1")));
    let Incoming::Link {
        session: mut callee,
        ..
    } = calls.try_take().expect("the call is offered")
    else {
        panic!("a loopback call is a Link");
    };

    assert_eq!(next(&mut caller), Received::Connected);
    assert_eq!(next(&mut callee), Received::Connected);

    caller
        .send(Pid::NoLayer3, Bytes::from_static(b"hello"))
        .unwrap();
    assert_eq!(
        next(&mut callee),
        Received::Data {
            pid: Pid::NoLayer3,
            data: Bytes::from_static(b"hello")
        }
    );

    callee
        .send(Pid::NoLayer3, Bytes::from_static(b"hello yourself"))
        .unwrap();
    assert_eq!(
        next(&mut caller),
        Received::Data {
            pid: Pid::NoLayer3,
            data: Bytes::from_static(b"hello yourself")
        }
    );
}

#[test]
fn one_end_hanging_up_takes_the_other_down() {
    let switch = switchboard();
    let (_listener, calls) = switch.listeners().register(
        Kind::Ax25,
        Address::Station(id("NJ7P-1")),
        Ports::Every,
        std::num::NonZeroUsize::new(4).unwrap(),
    );

    let mut caller = serve(&switch, (id("NJ7P"), id("NJ7P-1")));
    let Incoming::Link {
        session: mut callee,
        ..
    } = calls.try_take().expect("the call is offered")
    else {
        panic!("a loopback call is a Link");
    };
    assert_eq!(next(&mut caller), Received::Connected);
    assert_eq!(next(&mut callee), Received::Connected);

    caller.disconnect().unwrap();
    assert_eq!(next(&mut callee), Received::Closed(Closed::Normal));
}

#[test]
fn a_call_nobody_answers_is_refused_rather_than_left_connected() {
    let switch = switchboard();
    let mut caller = serve(&switch, (id("NJ7P"), id("NJ7P-9")));
    assert_eq!(next(&mut caller), Received::Closed(Closed::NoRoute));
}
