// SPDX-License-Identifier: ISC

//! Every interleaving of senders waiting on, and giving up on, one
//! acknowledgment.

use protocol::arngll::relay::Ack;
use urf::types::arngll::HamAddr;

use super::Awaited;
use crate::port;

/// A sender that gave up is forgotten while another starts waiting on
/// the same acknowledgment: the one still waiting hears it.
#[test]
fn forgetting_one_sender_never_loses_another() {
    loom::model(|| {
        let ack = Ack {
            acs: 0xBEEF,
            from: HamAddr::try_from_callsign("N7LEM").expect("a callsign"),
        };
        let awaited = loom::sync::Arc::new(Awaited::default());
        let gave_up = awaited.expect(port::Id::num(1), ack);
        drop(gave_up);
        let forgetting = {
            let awaited = loom::sync::Arc::clone(&awaited);
            loom::thread::spawn(move || awaited.forget(port::Id::num(1), ack))
        };
        let mut waiting = awaited.expect(port::Id::num(1), ack);
        forgetting.join().expect("the forgetting thread");
        assert!(awaited.heard(port::Id::num(1), ack));
        assert_eq!(waiting.try_recv(), Ok(()));
    });
}
