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
use urf::rose::MaxCalls;
use urf::rose::codec::packet::{Lci, Packet, PacketBody, RestartCause};

/// Linux's T0: RESTART REQUEST again after this long unanswered.
pub const T0: Duration = Duration::from_secs(180);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Role {
    #[default]
    Dte,
    Dce,
}

/// The link to one neighbor.
#[derive(Debug, Default)]
pub struct Neighbor {
    restarted: bool,
    role: Role,
    t0_running: bool,
    waiting: VecDeque<Bytes>,
}

impl Neighbor {
    /// Whether the link has been restarted and takes packets.
    pub fn is_restarted(&self) -> bool {
        self.restarted
    }

    pub fn role(&self) -> Role {
        self.role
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
    pub fn on_channel_zero(&mut self, packet: &Packet, when_crossed: Role) -> Effects {
        let mut out = Effects::default();
        match &packet.body {
            PacketBody::RestartRequest { cause, .. } => {
                out.calls_cleared = self.restarted;
                self.restarted = true;
                if *cause == RestartCause::DteOriginated {
                    self.role = Role::Dce;
                } else {
                    self.role = Role::Dte;
                    self.stop_t0(&mut out);
                }
                out.transmit.push(on_channel_zero(PacketBody::RestartConfirmation));
            }
            PacketBody::RestartConfirmation => {
                if self.restarted && self.t0_running {
                    self.role = when_crossed;
                }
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

    /// T0 ran out: RESTART REQUEST again, unless the link is restarted.
    pub fn t0_expired(&mut self) -> Effects {
        let mut out = Effects::default();
        self.t0_running = false;
        self.ask_unless_asked(&mut out);
        out
    }

    /// A free channel for a new call, given which are in use: from
    /// the bottom as the DCE, from the top as the DTE.
    pub fn new_lci(&self, max_calls: MaxCalls, in_use: impl Fn(Lci) -> bool) -> Option<Lci> {
        self.candidates(max_calls).find_map(|n| Lci::try_from(n).ok().filter(|lci| !in_use(*lci)))
    }

    fn candidates(&self, max_calls: MaxCalls) -> Box<dyn Iterator<Item = u16>> {
        let range = 1..=max_calls.get();
        match self.role {
            Role::Dte => Box::new(range.rev()),
            Role::Dce => Box::new(range),
        }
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
        self.role = Role::Dte;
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
