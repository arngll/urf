// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use urf::types::station;
use urf_protocol::ax25::Pid;

use super::*;
use crate::listener::{Address, Calls, Kind, Ports};

fn id(call: &str) -> station::Id {
    station::Id::try_from(call).expect("a callsign")
}

/// Wait for the next thing a session is told, off the runtime:
/// `None` once it has been told everything it will be.
fn told(reader: &mut session::Reader) -> Option<Received> {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime to wait on")
        .block_on(async { tokio::time::timeout(Duration::from_secs(5), reader.recv()).await })
        .expect("the loopback said nothing")
}

/// A switch with no ports at all: a loopback needs none.
fn switchboard() -> switch::Handle {
    let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
    switch::Handle::new(Arc::new(BTreeMap::new()), id("NJ7P"), mgmt_tx)
}

/// A switch that answers at NJ7P-1, and the calls offered there.
fn answering_at_nj7p_1() -> (switch::Handle, Calls) {
    let switch = switchboard();
    let (_listener, calls) = switch.listeners().register(
        Kind::Ax25,
        Address::Station(id("NJ7P-1")),
        Ports::Every,
        std::num::NonZeroUsize::new(4).unwrap(),
    );
    (switch, calls)
}

/// The end of the call offered to `calls`.
fn callee(calls: &Calls) -> (session::Reader, session::Writer) {
    let Incoming::Link { session, .. } = calls.try_take().expect("the call is offered") else {
        panic!("a loopback call is a Link");
    };
    session.split()
}

/// The two ends of a call from NJ7P to NJ7P-1, each told it is
/// connected: the caller's, then the callee's.
type Ends = (
    (session::Reader, session::Writer),
    (session::Reader, session::Writer),
);

fn connected() -> Ends {
    let (switch, calls) = answering_at_nj7p_1();
    let mut caller = serve(&switch, (id("NJ7P"), id("NJ7P-1"))).split();
    let mut callee = callee(&calls);
    assert_eq!(told(&mut caller.0), Some(Received::Connected));
    assert_eq!(told(&mut callee.0), Some(Received::Connected));
    (caller, callee)
}

#[test]
fn what_each_end_writes_reaches_the_other() {
    let ((mut caller, to_callee), (mut callee, to_caller)) = connected();

    to_callee
        .send(Pid::NoLayer3, Bytes::from_static(b"hello"))
        .unwrap();
    assert_eq!(
        told(&mut callee),
        Some(Received::Data {
            pid: Pid::NoLayer3,
            data: Bytes::from_static(b"hello")
        })
    );

    to_caller
        .send(Pid::NoLayer3, Bytes::from_static(b"hello yourself"))
        .unwrap();
    assert_eq!(
        told(&mut caller),
        Some(Received::Data {
            pid: Pid::NoLayer3,
            data: Bytes::from_static(b"hello yourself")
        })
    );
}

#[test]
fn one_end_hanging_up_takes_the_other_down() {
    let ((_caller, to_callee), (mut callee, _to_caller)) = connected();

    to_callee.disconnect().unwrap();
    assert_eq!(told(&mut callee), Some(Received::Closed(Closed::Normal)));
}

#[test]
fn an_end_that_goes_without_hanging_up_takes_the_other_down() {
    let ((mut caller, _to_callee), callee) = connected();

    drop(callee);
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::Normal)));
}

#[test]
fn an_end_that_stops_reading_ends_the_call_when_written_to() {
    let ((mut caller, to_callee), (callee, _to_caller)) = connected();

    drop(callee);
    to_callee
        .send(Pid::NoLayer3, Bytes::from_static(b"hello"))
        .unwrap();
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::Normal)));
}

#[test]
fn a_caller_gone_before_the_call_is_joined_leaves_the_callee_told_nothing() {
    let (switch, calls) = answering_at_nj7p_1();
    let (ours, caller) = session::attach();
    drop(caller);
    hand_over(&switch, ours, id("NJ7P-1"), |session| Incoming::Link {
        key: (id("NJ7P"), id("NJ7P-1")),
        port: port::LOCAL,
        session,
    });

    let (mut callee, _to_caller) = callee(&calls);
    assert_eq!(told(&mut callee), None);
}

#[test]
fn a_call_nobody_answers_is_refused_rather_than_left_connected() {
    let switch = switchboard();
    let (mut caller, _to_callee) = serve(&switch, (id("NJ7P"), id("NJ7P-9"))).split();
    assert_eq!(told(&mut caller), Some(Received::Closed(Closed::NoRoute)));
}
