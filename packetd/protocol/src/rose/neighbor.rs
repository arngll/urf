// SPDX-License-Identifier: ISC

//! The link to a ROSE neighbor: restarted before it is used, and the
//! logical channels on it.
//!
//! Nothing goes to a neighbor until the link is restarted: RESTART
//! REQUEST on channel 0, answered by RESTART CONFIRMATION, or the
//! neighbor's own request, which is confirmed (Linux
//! `net/rose/rose_link.c`).  Packets for calls wait meanwhile and go
//! when it is.  T0 sends the request again.  The side that asked is
//! the DTE and numbers its channels from the top; the side that
//! answered a DTE-originated request is the DCE and numbers from the
//! bottom, so the two do not pick the same channel at once.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::collections::VecDeque;
use std::time::Duration;

use bytes::Bytes;

use crate::timers::TimerChange;
use urf::codec::rose::packet::{Lci, Packet, PacketBody, RestartCause};

/// Linux's T0: RESTART REQUEST again after this long unanswered.
pub const T0: Duration = Duration::from_secs(180);

/// How many virtual calls a neighbor link may hold at once: its
/// channels are numbered 1 to this.  The LCI field allows 4095, the
/// default; Linux allowed 50 (`ROSE_DEFAULT_MAXVC`), which `LINUX`
/// names for a node that wants its behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaxCalls(u16);

/// A channel limit outside 1 to 4095.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a channel limit is 1 to 4095, not {0}")]
pub struct BadMaxCalls(pub u16);

impl MaxCalls {
    /// The most the 12-bit LCI field allows.
    pub const MAX: MaxCalls = MaxCalls(4095);
    /// Linux's default, `ROSE_DEFAULT_MAXVC`.
    pub const LINUX: MaxCalls = MaxCalls(50);

    /// The limit as a number.
    pub fn get(self) -> u16 {
        self.0
    }
}

impl Default for MaxCalls {
    fn default() -> Self {
        Self::MAX
    }
}

impl TryFrom<u16> for MaxCalls {
    type Error = BadMaxCalls;

    fn try_from(n: u16) -> Result<Self, Self::Error> {
        if (1..=Self::MAX.0).contains(&n) { Ok(Self(n)) } else { Err(BadMaxCalls(n)) }
    }
}

/// What the link does: packets to send, T0 to set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[must_use = "ignoring effects loses packets and timer changes"]
pub struct Effects {
    /// The packets to send.
    pub transmit: Vec<Bytes>,
    /// What becomes of T0.
    pub t0: Option<TimerChange>,
    /// The neighbor restarted an interface already restarted: every
    /// call on it is cleared, as X.25 has a restart clear them.
    pub calls_cleared: bool,
}

/// The link to one neighbor.
#[derive(Debug, Default)]
pub struct Neighbor {
    max_calls: MaxCalls,
    restarted: bool,
    /// We answered the neighbor's DTE-originated request: number
    /// channels from the bottom.
    dce: bool,
    t0_running: bool,
    waiting: VecDeque<Bytes>,
}

impl Neighbor {
    /// A link that holds up to `max_calls` calls.
    pub fn new(max_calls: MaxCalls) -> Self {
        Self { max_calls, ..Self::default() }
    }

    /// Whether the link has been restarted and takes packets.
    pub fn is_restarted(&self) -> bool {
        self.restarted
    }

    pub fn is_dce(&self) -> bool {
        self.dce
    }

    /// How many packets wait for the link to be restarted.
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// The link came up, or is used for the first time: ask for a
    /// restart unless one is already asked for or had.
    pub fn restart(&mut self) -> Effects {
        let mut out = Effects::default();
        self.ask_unless_asked(&mut out);
        out
    }

    /// The link went down: nothing goes until it is restarted again.
    pub fn link_lost(&mut self) {
        self.restarted = false;
        self.t0_running = false;
        self.waiting.clear();
    }

    /// A packet for a call: sent when the link is restarted, else kept
    /// and a restart asked for.
    pub fn send(&mut self, packet: Bytes) -> Effects {
        let mut out = Effects::default();
        if self.restarted {
            out.transmit.push(packet);
        } else {
            self.waiting.push_back(packet);
            self.ask_unless_asked(&mut out);
        }
        out
    }

    /// A packet on channel 0: the neighbor's restart, or its answer
    /// to ours.  What waited goes once the link is restarted.  A
    /// restart of an interface already restarted clears its calls;
    /// one that answers or crosses ours comes before any could be up.
    pub fn on_channel_zero(&mut self, packet: &Packet) -> Effects {
        let mut out = Effects::default();
        match &packet.body {
            PacketBody::RestartRequest { cause, .. } => {
                out.calls_cleared = self.restarted;
                self.restarted = true;
                self.dce = *cause == RestartCause::DteOriginated;
                self.stop_t0(&mut out);
                out.transmit.push(on_channel_zero(PacketBody::RestartConfirmation));
            }
            PacketBody::RestartConfirmation => {
                self.restarted = true;
                self.stop_t0(&mut out);
            }
            _ => {}
        }
        if self.restarted {
            out.transmit.extend(self.waiting.drain(..));
        }
        out
    }

    /// T0 ran out: RESTART REQUEST again.
    pub fn t0_expired(&mut self) -> Effects {
        let mut out = Effects::default();
        self.t0_running = false;
        self.dce = false;
        self.ask(&mut out);
        out
    }

    /// A free channel for a new call, given which are in use: from
    /// the bottom as the DCE, from the top as the DTE.
    pub fn new_lci(&self, in_use: impl Fn(Lci) -> bool) -> Option<Lci> {
        self.candidates().find_map(|n| Lci::try_from(n).ok().filter(|lci| !in_use(*lci)))
    }

    fn candidates(&self) -> Box<dyn Iterator<Item = u16>> {
        let range = 1..=self.max_calls.get();
        if self.dce { Box::new(range) } else { Box::new(range.rev()) }
    }

    /// Ask for a restart, unless the link is restarted or a request
    /// is out.
    fn ask_unless_asked(&mut self, out: &mut Effects) {
        if !self.restarted && !self.t0_running {
            self.ask(out);
        }
    }

    fn ask(&mut self, out: &mut Effects) {
        let cause = RestartCause::DteOriginated;
        out.transmit.push(on_channel_zero(PacketBody::RestartRequest { cause, diagnostic: 0 }));
        self.t0_running = true;
        out.t0 = Some(TimerChange::Start(T0));
    }

    fn stop_t0(&mut self, out: &mut Effects) {
        if self.t0_running {
            self.t0_running = false;
            out.t0 = Some(TimerChange::Stop);
        }
    }
}

fn on_channel_zero(body: PacketBody) -> Bytes {
    Bytes::from(Packet { lci: Lci::ZERO, body }.encode())
}

#[cfg(test)]
mod tests;
