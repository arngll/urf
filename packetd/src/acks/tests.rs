// SPDX-License-Identifier: ISC

use super::*;
use protocol::arngll::relay::acknowledgment;
use urf::arngll::testing::ham;

impl Awaited {
    pub(crate) fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }
}

fn to_n7lem() -> (FrameInfo, Awaiting) {
    let frame = FrameInfo::data(ham("N7LEM"), ham("KZ2X"), None).with_ack_requested(true);
    let awaiting = Awaiting::of(&frame, b"hello", &frame.to_vec(b"hello")).unwrap();
    (frame, awaiting)
}

fn ack_of(frame: &FrameInfo, from: &str) -> Ack {
    Ack { acs: acknowledgment(&frame.to_vec(b"hello")), from: ham(from) }
}

fn hears(awaited: &Awaited, port: u16, ack: Ack) {
    let frame = ack.frame();
    awaited.heard(port::num(port), &frame, &[], &frame.to_vec(&[]));
}

#[test]
fn an_ack_heard_reaches_whoever_awaited_it_on_that_port_once() {
    let awaited = Awaited::default();
    let (frame, awaiting) = to_n7lem();
    let mut one = awaited.expect(port::num(1), awaiting.clone());
    let mut another = awaited.expect(port::num(1), awaiting.clone());
    let mut other_port = awaited.expect(port::num(2), awaiting);
    let ack = ack_of(&frame, "N7LEM");
    hears(&awaited, 1, ack);
    assert_eq!(one.try_recv(), Ok(ack));
    assert_eq!(another.try_recv(), Ok(ack));
    assert!(other_port.try_recv().is_err(), "port 2 heard nothing");
    hears(&awaited, 1, ack);
    assert!(one.try_recv().is_err(), "told once");
}

#[test]
fn an_ack_in_another_stations_name_reaches_nobody() {
    let awaited = Awaited::default();
    let (frame, awaiting) = to_n7lem();
    let mut waiting = awaited.expect(port::num(1), awaiting);
    hears(&awaited, 1, ack_of(&frame, "W1AW"));
    assert!(waiting.try_recv().is_err(), "W1AW's ack is not N7LEM's");
    hears(&awaited, 1, ack_of(&frame, "N7LEM"));
    assert!(waiting.try_recv().is_ok());
}

#[test]
fn a_sender_that_gave_up_is_forgotten_and_no_other_is() {
    let awaited = Awaited::default();
    let gone = awaited.expect(port::num(1), to_n7lem().1);
    let waiting = awaited.expect(port::num(1), to_n7lem().1);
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
