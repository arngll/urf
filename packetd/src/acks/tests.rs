// SPDX-License-Identifier: MIT

use super::*;

fn addr(s: &str) -> HamAddr {
    HamAddr::try_from_callsign(s).unwrap()
}

#[test]
fn an_ack_heard_reaches_whoever_awaited_its_checksum_on_that_port() {
    let awaited = Awaited::default();
    let mut one = awaited.expect(port::num(1), 0xBEEF);
    let mut other_port = awaited.expect(port::num(2), 0xBEEF);
    assert!(
        !awaited.heard(port::num(1), 0xCAFE, addr("N7LEM")),
        "nobody waits for that"
    );
    assert!(awaited.heard(port::num(1), 0xBEEF, addr("N7LEM")));
    assert_eq!(one.try_recv(), Ok(addr("N7LEM")));
    assert!(other_port.try_recv().is_err(), "port 2 heard nothing");
    assert!(
        !awaited.heard(port::num(1), 0xBEEF, addr("N7LEM")),
        "told once"
    );
}

#[test]
fn a_sender_that_gave_up_is_forgotten() {
    let awaited = Awaited::default();
    let gone = awaited.expect(port::num(1), 0x0001);
    drop(gone);
    awaited.forget(port::num(1), 0x0001);
    assert!(awaited.lock().is_empty());
    assert!(!awaited.heard(port::num(1), 0x0001, addr("N7LEM")));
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
