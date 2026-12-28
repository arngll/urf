// SPDX-License-Identifier: ISC

use super::*;
use urf::arngll::testing::ham;

impl Awaited {
    pub(crate) fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }
}

fn from(call: &str) -> Ack {
    Ack { acs: 0x10C9, from: ham(call) }
}

#[test]
fn an_ack_heard_reaches_whoever_awaited_it_on_that_port_once() {
    let awaited = Awaited::default();
    let ack = from("N7LEM");
    let mut one = awaited.expect(port::num(1), ack);
    let mut another = awaited.expect(port::num(1), ack);
    let mut other_port = awaited.expect(port::num(2), ack);
    awaited.heard(port::num(1), ack);
    assert_eq!(one.try_recv(), Ok(ack));
    assert_eq!(another.try_recv(), Ok(ack));
    assert!(other_port.try_recv().is_err(), "port 2 heard nothing");
    awaited.heard(port::num(1), ack);
    assert!(one.try_recv().is_err(), "told once");
}

#[test]
fn an_ack_in_another_stations_name_reaches_nobody() {
    let awaited = Awaited::default();
    let mut waiting = awaited.expect(port::num(1), from("N7LEM"));
    awaited.heard(port::num(1), from("W1AW"));
    assert!(waiting.try_recv().is_err(), "W1AW's ack is not N7LEM's");
    awaited.heard(port::num(1), Ack { acs: 0xBEEF, ..from("N7LEM") });
    assert!(waiting.try_recv().is_err(), "an ack of another frame");
    awaited.heard(port::num(1), from("N7LEM"));
    assert!(waiting.try_recv().is_ok());
}

#[test]
fn a_sender_that_gave_up_is_forgotten_and_no_other_is() {
    let awaited = Awaited::default();
    let gone = awaited.expect(port::num(1), from("N7LEM"));
    let waiting = awaited.expect(port::num(1), from("N7LEM"));
    drop(gone);
    awaited.forget_closed();
    assert_eq!(awaited.lock().len(), 1);
    drop(waiting);
    awaited.forget_closed();
    assert!(awaited.is_empty());
}

#[tokio::test]
async fn a_timeout_of_no_length_on_tokios_clock_ends_at_once() {
    let ended = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        Tokio.elapse(std::time::Duration::ZERO),
    )
    .await;
    assert_eq!(ended, Ok(()));
}
