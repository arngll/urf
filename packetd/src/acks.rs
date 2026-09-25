// SPDX-License-Identifier: MIT

//! The MAC-level acknowledgments ARNGLL senders are waiting for.
//!
//! A unicast Data frame sent with its ack bit set is answered by an
//! Ack frame naming the checksum of the frame as it went on the air
//! (ARNGLL, acknowledgment frames).  The sender registers the
//! checksum here before transmitting and waits on the receiver it
//! gets; the switch, hearing an Ack on that port, hands it over.  A
//! sender that stops waiting takes its entry with it.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md)

use std::collections::HashMap;

use protocol::hamaddr::HamAddr;
use tokio::sync::oneshot;

use crate::port;
use crate::sync::{Mutex, MutexGuard};

/// The senders waiting, by port and the checksum they await.
type Waiting = HashMap<(port::Id, u16), Vec<oneshot::Sender<HamAddr>>>;

/// Who is waiting for which acknowledgment on which port.  Two
/// senders waiting on one checksum are both told.
#[derive(Default)]
pub(crate) struct Awaited {
    waiting: Mutex<Waiting>,
}

impl Awaited {
    /// Wait for the Ack naming `crc` on `port`: the receiver yields
    /// who sent it.
    pub(crate) fn expect(&self, port: port::Id, crc: u16) -> oneshot::Receiver<HamAddr> {
        let (tx, rx) = oneshot::channel();
        self.lock().entry((port, crc)).or_default().push(tx);
        rx
    }

    /// An Ack naming `crc` was heard on `port`, sent by `from`.
    /// Whether anyone was waiting for it.
    pub(crate) fn heard(&self, port: port::Id, crc: u16, from: HamAddr) -> bool {
        let Some(waiters) = self.lock().remove(&(port, crc)) else {
            return false;
        };
        let mut told = false;
        for waiter in waiters {
            told |= waiter.send(from).is_ok();
        }
        told
    }

    /// Nobody waits for `crc` on `port` any more: what was given up
    /// on is forgotten, so the table does not grow with the unacked.
    pub(crate) fn forget(&self, port: port::Id, crc: u16) {
        let mut waiting = self.lock();
        if let Some(waiters) = waiting.get_mut(&(port, crc)) {
            waiters.retain(|w| !w.is_closed());
            if waiters.is_empty() {
                waiting.remove(&(port, crc));
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(all(test, ukza_loom))]
mod loom_models;

#[cfg(test)]
mod tests {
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
}
