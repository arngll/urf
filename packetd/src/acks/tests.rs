// SPDX-License-Identifier: MIT

use protocol::hamaddr::HamAddr;

use super::*;

fn addr(s: &str) -> HamAddr {
    HamAddr::try_from_callsign(s).unwrap()
}

fn ack(acs: u16, from: &str) -> Ack {
    Ack {
        acs,
        from: addr(from),
    }
}

#[test]
fn an_ack_heard_reaches_whoever_awaited_it_on_that_port() {
    let awaited = Awaited::default();
    let mut one = awaited.expect(port::Id::num(1), ack(0xBEEF, "N7LEM"));
    let mut other_port = awaited.expect(port::Id::num(2), ack(0xBEEF, "N7LEM"));
    assert!(
        !awaited.heard(port::Id::num(1), ack(0xCAFE, "N7LEM")),
        "nobody waits for that"
    );
    assert!(awaited.heard(port::Id::num(1), ack(0xBEEF, "N7LEM")));
    assert_eq!(one.try_recv(), Ok(()));
    assert!(other_port.try_recv().is_err(), "port 2 heard nothing");
    assert!(
        !awaited.heard(port::Id::num(1), ack(0xBEEF, "N7LEM")),
        "told once"
    );
}

#[test]
fn an_ack_in_another_stations_name_reaches_nobody() {
    let awaited = Awaited::default();
    let mut waiting = awaited.expect(port::Id::num(1), ack(0xBEEF, "N7LEM"));
    assert!(!awaited.heard(port::Id::num(1), ack(0xBEEF, "W1AW")));
    assert!(waiting.try_recv().is_err(), "W1AW's ack is not N7LEM's");
    assert!(awaited.heard(port::Id::num(1), ack(0xBEEF, "N7LEM")));
    assert_eq!(waiting.try_recv(), Ok(()));
}

#[test]
fn a_sender_that_gave_up_is_forgotten() {
    let awaited = Awaited::default();
    let gone = awaited.expect(port::Id::num(1), ack(0x0001, "N7LEM"));
    drop(gone);
    awaited.forget(port::Id::num(1), ack(0x0001, "N7LEM"));
    assert!(awaited.lock().is_empty());
    assert!(!awaited.heard(port::Id::num(1), ack(0x0001, "N7LEM")));
}

#[tokio::test]
async fn a_timeout_of_no_length_on_tokios_clock_ends_at_once() {
    let ended = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        Timer::Tokio.elapse(std::time::Duration::ZERO),
    )
    .await;
    assert_eq!(ended, Ok(()));
}
