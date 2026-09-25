// SPDX-License-Identifier: MIT

//! The MAC-level acknowledgments ARNGLL senders are waiting for.
//!
//! A unicast Data frame sent with its ack bit set is answered by an
//! Ack frame naming the checksum of the frame as it went on the air
//! (ARNGLL, acknowledgment frames).  The sender registers the
//! checksum here before transmitting and waits on the receiver it
//! gets; the switch, hearing an Ack on that port, hands it over.  A
//! sender that stops waiting takes its entry with it.
//! How long it waits is measured by a [`Timer`].
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md)

use std::collections::HashMap;
use std::time::Duration;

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

/// What measures a sender's acknowledgment timeout: Tokio's clock, or,
/// under test, the test.
pub(crate) enum Timer {
    /// Tokio's clock.
    Tokio,
    /// Each timeout started goes to the test, with its length and the
    /// trigger that ends it, fired or dropped.
    #[cfg(test)]
    Manual(tokio::sync::mpsc::UnboundedSender<(Duration, oneshot::Sender<()>)>),
}

impl Timer {
    /// Returns once `after` has passed.
    pub(crate) async fn elapse(&self, after: Duration) {
        match self {
            Self::Tokio => tokio::time::sleep(after).await,
            #[cfg(test)]
            Self::Manual(started) => {
                let (trigger, fired) = oneshot::channel();
                started.send((after, trigger)).ok();
                fired.await.ok();
            }
        }
    }
}

#[cfg(all(test, ukza_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
