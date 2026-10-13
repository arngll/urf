// SPDX-License-Identifier: ISC

//! The MAC-level acknowledgments ARNGLL senders are waiting for.
//!
//! A unicast Data frame sent with its ack bit set is answered by an
//! Ack frame naming the checksum of the frame as it went on the air,
//! in the name of the station the frame was for (ARNGLL,
//! acknowledgment frames).  The sender registers that Ack here before
//! transmitting and waits on the receiver it gets; the switch, hearing
//! an Ack on that port, hands it to whoever awaits that Ack, and to
//! nobody when it names another station.  A sender that stops waiting
//! takes its entry with it.  How long it waits is measured by a
//! [`Timer`].
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::collections::HashMap;
use std::pin::Pin;
use std::time::Duration;

use protocol::arngll::relay::Ack;
use tokio::sync::oneshot;

use crate::port;
use crate::sync::{Mutex, MutexGuard};

/// The senders waiting, by port and the Ack they await.
type Waiting = HashMap<(port::Id, Ack), Vec<oneshot::Sender<()>>>;

/// Who is waiting for which acknowledgment on which port.  Two
/// senders waiting on one Ack are both told.
#[derive(Default)]
pub(crate) struct Awaited {
    waiting: Mutex<Waiting>,
}

impl Awaited {
    /// Wait for `ack` on `port`: the receiver yields when it is heard.
    pub(crate) fn expect(&self, port: port::Id, ack: Ack) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        self.lock().entry((port, ack)).or_default().push(tx);
        rx
    }

    /// `ack` was heard on `port`.  Whether anyone was waiting for it.
    pub(crate) fn heard(&self, port: port::Id, ack: Ack) -> bool {
        let Some(waiters) = self.lock().remove(&(port, ack)) else {
            return false;
        };
        let mut told = false;
        for waiter in waiters {
            told |= waiter.send(()).is_ok();
        }
        told
    }

    /// Nobody waits for `ack` on `port` any more: what was given up
    /// on is forgotten, so the table does not grow with the unacked.
    pub(crate) fn forget(&self, port: port::Id, ack: Ack) {
        let mut waiting = self.lock();
        if let Some(waiters) = waiting.get_mut(&(port, ack)) {
            waiters.retain(|w| !w.is_closed());
            if waiters.is_empty() {
                waiting.remove(&(port, ack));
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// What measures a sender's acknowledgment timeout.
pub(crate) trait Timer: Send + Sync {
    /// Returns once `after` has passed.
    fn elapse(&self, after: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

/// Tokio's clock.
pub(crate) struct Tokio;

impl Timer for Tokio {
    fn elapse(&self, after: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(tokio::time::sleep(after))
    }
}

#[cfg(all(test, packetd_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
