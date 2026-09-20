// SPDX-License-Identifier: MIT

//! The link to a ROSE neighbour: restarted before it is used, and the
//! logical channels on it.
//!
//! Nothing goes to a neighbour until the link is restarted: RESTART
//! REQUEST on channel 0, answered by RESTART CONFIRMATION, or the
//! neighbour's own request, which is confirmed (Linux
//! `net/rose/rose_link.c`).  Packets for calls wait meanwhile and go
//! when it is.  T0 sends the request again.  The side that asked is
//! the DTE and numbers its channels from the top; the side that
//! answered a DTE-originated request is the DCE and numbers from the
//! bottom, so the two do not pick the same channel at once.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use std::collections::VecDeque;
use std::time::Duration;

use super::packet::{Cause, Lci, Packet, PacketBody};
use crate::timers::TimerChange;

/// Linux's T0: RESTART REQUEST again after this long unanswered.
pub const T0: Duration = Duration::from_secs(180);

/// How many virtual calls a neighbour link may hold at once: its
/// channels are numbered 1 to this.  The LCI field allows 4095, the
/// default; Linux allowed 50 (`ROSE_DEFAULT_MAXVC`), which `LINUX`
/// names for a node that wants its behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaxCalls(u16);

/// A channel limit outside 1 to 4095.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadMaxCalls(pub u16);

impl std::fmt::Display for BadMaxCalls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a channel limit is 1 to 4095, not {}", self.0)
    }
}

impl std::error::Error for BadMaxCalls {}

impl MaxCalls {
    /// The most the 12-bit LCI field allows.
    pub const MAX: MaxCalls = MaxCalls(4095);
    /// Linux's default, `ROSE_DEFAULT_MAXVC`.
    pub const LINUX: MaxCalls = MaxCalls(50);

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
        if (1..=Self::MAX.0).contains(&n) {
            Ok(Self(n))
        } else {
            Err(BadMaxCalls(n))
        }
    }
}

/// What the link does: packets to send, T0 to set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[must_use = "ignoring effects loses packets and timer changes"]
pub struct Effects {
    pub transmit: Vec<Packet>,
    pub t0: Option<TimerChange>,
}

/// The link to one neighbour.
#[derive(Debug, Default)]
pub struct Neighbour {
    max_calls: MaxCalls,
    restarted: bool,
    /// We answered the neighbour's DTE-originated request: number
    /// channels from the bottom.
    dce: bool,
    t0_running: bool,
    waiting: VecDeque<Packet>,
}

impl Neighbour {
    /// A link that holds up to `max_calls` calls.
    pub fn new(max_calls: MaxCalls) -> Self {
        Self {
            max_calls,
            ..Self::default()
        }
    }

    /// How many packets wait for the link to be restarted.
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// Whether the link has been restarted and takes packets.
    #[cfg(test)]
    pub(crate) fn is_restarted(&self) -> bool {
        self.restarted
    }

    /// The link came up, or is used for the first time: ask for a
    /// restart unless one is already asked for.
    pub fn restart(&mut self) -> Effects {
        let mut out = Effects::default();
        self.restarted = false;
        self.dce = false;
        self.ask(&mut out);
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
    pub fn send(&mut self, packet: Packet) -> Effects {
        let mut out = Effects::default();
        if self.restarted {
            out.transmit.push(packet);
        } else {
            self.waiting.push_back(packet);
            if !self.t0_running {
                self.ask(&mut out);
            }
        }
        out
    }

    /// A packet on channel 0: the neighbour's restart, or its answer
    /// to ours.  What waited goes once the link is restarted.
    pub fn on_channel_zero(&mut self, packet: &Packet) -> Effects {
        let mut out = Effects::default();
        match &packet.body {
            PacketBody::RestartRequest { cause, .. } => {
                self.restarted = true;
                self.dce = *cause == Cause::DteOriginated;
                self.stop_t0(&mut out);
                out.transmit.push(Packet {
                    lci: Lci::ZERO,
                    body: PacketBody::RestartConfirmation,
                });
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
        let range = 1..=self.max_calls.get();
        let mut candidates: Box<dyn Iterator<Item = u16>> = if self.dce {
            Box::new(range)
        } else {
            Box::new(range.rev())
        };
        candidates.find_map(|n| Lci::try_from(n).ok().filter(|lci| !in_use(*lci)))
    }

    fn ask(&mut self, out: &mut Effects) {
        out.transmit.push(Packet {
            lci: Lci::ZERO,
            body: PacketBody::RestartRequest {
                cause: Cause::DteOriginated,
                diagnostic: 0,
            },
        });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn call_accepted(n: u16) -> Packet {
        Packet {
            lci: Lci::try_from(n).unwrap(),
            body: PacketBody::CallAccepted,
        }
    }

    #[test]
    fn nothing_goes_until_the_link_is_restarted_and_then_what_waited_goes() {
        let mut a = Neighbour::default();
        let mut b = Neighbour::default();
        let asked = a.send(call_accepted(1));
        assert!(matches!(
            asked.transmit[0].body,
            PacketBody::RestartRequest { .. }
        ));
        assert_eq!(asked.t0, Some(TimerChange::Start(T0)));
        assert!(asked.transmit.len() == 1, "the packet waits");
        let again = a.send(call_accepted(2));
        assert!(again.transmit.is_empty(), "one request at a time");

        // B answers; A's queue goes.
        let answered = b.on_channel_zero(&asked.transmit[0]);
        assert_eq!(answered.transmit[0].body, PacketBody::RestartConfirmation);
        assert!(b.is_restarted());
        let flushed = a.on_channel_zero(&answered.transmit[0]);
        assert!(a.is_restarted());
        assert_eq!(flushed.t0, Some(TimerChange::Stop));
        assert_eq!(flushed.transmit, vec![call_accepted(1), call_accepted(2)]);
        assert_eq!(a.send(call_accepted(3)).transmit, vec![call_accepted(3)]);
    }

    #[test]
    fn the_dte_numbers_channels_from_the_top_and_the_dce_from_the_bottom() {
        assert_eq!(
            Neighbour::default().new_lci(|_| false),
            Lci::try_from(4095).ok(),
            "the whole LCI field unless told less"
        );
        assert_eq!(MaxCalls::try_from(0), Err(BadMaxCalls(0)));
        assert_eq!(MaxCalls::try_from(4096), Err(BadMaxCalls(4096)));
        let mut a = Neighbour::new(MaxCalls::LINUX);
        let mut b = Neighbour::new(MaxCalls::LINUX);
        let asked = a.restart();
        let _ = b.on_channel_zero(&asked.transmit[0]);
        assert_eq!(a.new_lci(|_| false), Lci::try_from(50).ok());
        assert_eq!(b.new_lci(|_| false), Lci::try_from(1).ok());
        assert_eq!(
            b.new_lci(|lci| lci.value() <= 2),
            Lci::try_from(3).ok(),
            "the first free one"
        );
        assert_eq!(a.new_lci(|_| true), None);
    }

    #[test]
    fn t0_asks_again_and_a_lost_link_forgets_what_waited() {
        let mut a = Neighbour::default();
        let _ = a.send(call_accepted(1));
        let again = a.t0_expired();
        assert!(matches!(
            again.transmit[0].body,
            PacketBody::RestartRequest { .. }
        ));
        assert_eq!(again.t0, Some(TimerChange::Start(T0)));
        a.link_lost();
        assert!(!a.is_restarted());
        let asked = a.send(call_accepted(4));
        assert_eq!(asked.transmit.len(), 1, "the request, not the packet");
    }
}
