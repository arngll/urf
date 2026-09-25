// SPDX-License-Identifier: MIT

//! Every interleaving of senders waiting on, and giving up on, one
//! checksum.

use protocol::hamaddr::HamAddr;

use super::Awaited;
use crate::port;

/// A sender that gave up is forgotten while another starts waiting on
/// the same checksum: the one still waiting hears the ack.
#[test]
fn forgetting_one_sender_never_loses_another() {
    loom::model(|| {
        let awaited = loom::sync::Arc::new(Awaited::default());
        let gave_up = awaited.expect(port::num(1), 0xBEEF);
        drop(gave_up);
        let forgetting = {
            let awaited = loom::sync::Arc::clone(&awaited);
            loom::thread::spawn(move || awaited.forget(port::num(1), 0xBEEF))
        };
        let mut waiting = awaited.expect(port::num(1), 0xBEEF);
        forgetting.join().expect("the forgetting thread");
        let from = HamAddr::try_from_callsign("N7LEM").expect("a callsign");
        assert!(awaited.heard(port::num(1), 0xBEEF, from));
        assert_eq!(waiting.try_recv(), Ok(from));
    });
}
