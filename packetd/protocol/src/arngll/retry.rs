// SPDX-License-Identifier: ISC

//! ARNGLL's MAC-level automatic retry: a unicast frame that asks for
//! an acknowledgment is sent, awaited for the policy's acknowledgment
//! timeout, and sent again while none comes, the policy's `retries`
//! times, before the sender gives up.  Each try is a state: a
//! [`Transmit`] is a try to put on the air, an [`Awaiting`] one on the
//! air and unanswered.  Time and the Acks heard are the caller's to
//! report; nothing here keeps a clock.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::num::NonZeroU32;
use std::time::Duration;

/// How a sender awaits an acknowledgment: how long for each try, and
/// how many times it sends again unanswered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// How long each try awaits its acknowledgment.
    pub ack_timeout: Duration,
    /// How many times a frame goes again unacknowledged.
    pub retries: u8,
}

impl Policy {
    #[must_use]
    pub fn through_relay(self) -> Self {
        let relays_tries = u32::from(self.retries) + 1;
        Self { ack_timeout: self.ack_timeout * (relays_tries + 2), ..self }
    }
}

/// A try to put on the air.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transmit {
    policy: Policy,
    tries: NonZeroU32,
}

/// A try on the air, awaiting its acknowledgment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Awaiting {
    policy: Policy,
    tries: NonZeroU32,
}

/// What follows a try that went unanswered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expired {
    /// The frame goes again.
    Again(Transmit),
    /// The last try went unanswered: the send has failed.
    GaveUp {
        /// How many tries were made.
        tries: NonZeroU32,
    },
}

impl Transmit {
    /// The first try of a send under `policy`.
    #[must_use]
    pub fn first(policy: Policy) -> Self {
        Self { policy, tries: NonZeroU32::MIN }
    }

    /// Which try this is, counting from one.
    #[must_use]
    pub fn tries(&self) -> NonZeroU32 {
        self.tries
    }

    /// The try is on the air.
    #[must_use]
    pub fn sent(self) -> Awaiting {
        Awaiting { policy: self.policy, tries: self.tries }
    }
}

impl Awaiting {
    /// How long this try awaits its acknowledgment.
    #[must_use]
    pub fn ack_timeout(&self) -> Duration {
        self.policy.ack_timeout
    }

    /// The acknowledgment came: the send succeeded on this try, whose
    /// number is returned.
    #[must_use]
    pub fn acknowledged(self) -> NonZeroU32 {
        self.tries
    }

    /// The acknowledgment timeout passed with no acknowledgment.
    #[must_use]
    pub fn expired(self) -> Expired {
        if self.tries.get() > u32::from(self.policy.retries) {
            return Expired::GaveUp { tries: self.tries };
        }
        Expired::Again(Transmit { policy: self.policy, tries: self.tries.saturating_add(1) })
    }
}

#[cfg(test)]
mod tests;
