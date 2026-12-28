// SPDX-License-Identifier: ISC

//! Every interleaving of senders waiting on, and giving up on, one
//! acknowledgment.

use protocol::arngll::FrameInfo;
use protocol::arngll::relay::{Ack, Awaiting};
use urf::arngll::HamAddr;

use super::Awaited;
use crate::port;

/// A sender that gave up is forgotten while another starts waiting on
/// the same acknowledgment: the one still waiting hears it.
#[test]
fn forgetting_one_sender_never_loses_another() {
    loom::model(|| {
        let ham = |call| HamAddr::try_from_callsign(call).expect("a callsign");
        let frame = FrameInfo::data(ham("N7LEM"), ham("KZ2X"), None).with_ack_requested(true);
        let raw = frame.to_vec(b"hello");
        let awaiting = Awaiting::of(&frame, b"hello", &raw).expect("it asks for an ack");
        let awaited = loom::sync::Arc::new(Awaited::default());
        let gave_up = awaited.expect(port::num(1), awaiting.clone());
        drop(gave_up);
        let forgetting = {
            let awaited = loom::sync::Arc::clone(&awaited);
            loom::thread::spawn(move || awaited.forget_closed())
        };
        let mut waiting = awaited.expect(port::num(1), awaiting);
        forgetting.join().expect("the forgetting thread");
        let ack = Ack::asked_by(&frame, &raw).expect("an ack");
        awaited.heard(port::num(1), &ack.frame(), &[], &ack.frame().to_vec(&[]));
        assert_eq!(waiting.try_recv(), Ok(ack));
    });
}
