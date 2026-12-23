// SPDX-License-Identifier: ISC

use std::time::Duration;

use crate::timers::TimerChange;
use urf::codec::rose::packet::PacketBody;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldFor {
    Clearing,
    Crossed,
    Unanswered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    Confirmation,
    CrossingClear,
    Clear,
    Call,
    Other,
}

impl HeldFor {
    pub fn timer(self, t3: Duration) -> TimerChange {
        match self {
            Self::Clearing | Self::Crossed => TimerChange::Start(t3),
            Self::Unanswered => TimerChange::Stop,
        }
    }

    /// A packet on a channel held for the confirmation of this node's
    /// clear: the confirmation frees it, a clear crossing ours is
    /// confirmed once, after which a call request frees it too, and the
    /// rest is dropped, as X.25 has a DCE awaiting a clear confirmation
    /// drop it.
    pub fn on_packet(self, body: &PacketBody) -> Heard {
        match (self, body) {
            (_, PacketBody::ClearConfirmation) => Heard::Confirmation,
            (Self::Clearing, PacketBody::ClearRequest { .. }) => Heard::CrossingClear,
            (Self::Unanswered, PacketBody::ClearRequest { .. }) => Heard::Clear,
            (Self::Crossed | Self::Unanswered, PacketBody::CallRequest { .. }) => Heard::Call,
            _ => Heard::Other,
        }
    }
}

#[cfg(test)]
mod tests;
