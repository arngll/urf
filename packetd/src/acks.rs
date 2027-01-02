// SPDX-License-Identifier: ISC

//! The MAC-level acknowledgments ARNGLL senders are waiting for.
//!
//! A unicast Data frame sent with its ack bit set is answered by an
//! Ack frame naming the checksum of the frame as it went on the air,
//! in the name of the station the frame was for (ARNGLL,
//! acknowledgment frames).  The sender registers what it awaits here
//! before transmitting and waits on the receiver it gets; the switch
//! hands every ARNGLL Ack heard on that port here, and it goes to
//! whoever has awaited that Ack longest, and to nobody when it names
//! another station.
//! A sender that stops waiting takes its entry with it.  How long it
//! waits is measured by a [`Timer`].
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::pin::Pin;
use std::time::Duration;

use protocol::arngll::relay::Ack;
use tokio::sync::{Semaphore, SemaphorePermit, mpsc};

use crate::port;
use crate::sync::{Mutex, MutexGuard};

const MOST_WAITING: usize = 64;

struct Waiting {
    port: port::Num,
    ack: Ack,
    heard: mpsc::UnboundedSender<Ack>,
}

/// Who is waiting for which acknowledgment on which port.  Of two
/// senders waiting on one Ack the first is told.
pub(crate) struct Awaited {
    waiting: Mutex<Vec<Waiting>>,
    room: Semaphore,
}

impl Default for Awaited {
    fn default() -> Self {
        Self { waiting: Mutex::default(), room: Semaphore::new(MOST_WAITING) }
    }
}

impl Awaited {
    pub(crate) fn hold(&self) -> Option<SemaphorePermit<'_>> {
        self.room.try_acquire().ok()
    }

    pub(crate) fn expect(&self, port: port::Num, ack: Ack) -> mpsc::UnboundedReceiver<Ack> {
        let (heard, hears) = mpsc::unbounded_channel();
        self.lock().push(Waiting { port, ack, heard });
        hears
    }

    pub(crate) fn heard(&self, port: port::Num, ack: Ack) {
        let mut waiting = self.lock();
        while let Some(longest) = waiting.iter().position(|w| (w.port, w.ack) == (port, ack)) {
            if waiting.remove(longest).heard.send(ack).is_ok() {
                return;
            }
        }
    }

    /// What was given up on is forgotten, so the table does not grow
    /// with the unacked.
    pub(crate) fn forget_closed(&self) {
        self.lock().retain(|waiting| !waiting.heard.is_closed());
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Waiting>> {
        self.waiting.lock()
    }
}

pub(crate) type Elapsing = Pin<Box<dyn Future<Output = ()> + Send>>;

/// What measures a sender's acknowledgment timeout.
pub(crate) trait Timer: Send + Sync {
    /// Returns once `after` has passed.
    fn elapse(&self, after: Duration) -> Elapsing;
}

/// Tokio's clock.
pub(crate) struct Tokio;

impl Timer for Tokio {
    fn elapse(&self, after: Duration) -> Elapsing {
        Box::pin(tokio::time::sleep(after))
    }
}

#[cfg(all(test, packetd_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
