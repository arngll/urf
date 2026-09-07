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
use super::state::TimerChange;

/// Linux's T0: RESTART REQUEST again after this long unanswered.
pub const T0: Duration = Duration::from_secs(180);

/// Linux's most virtual calls per neighbour.
pub const MAX_VCS: u16 = 50;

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
    restarted: bool,
    /// We answered the neighbour's DTE-originated request: number
    /// channels from the bottom.
    dce: bool,
    t0_running: bool,
    waiting: VecDeque<Packet>,
}

impl Neighbour {
    /// Whether the link has been restarted and takes packets.
    pub fn is_restarted(&self) -> bool {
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
        let range = 1..=MAX_VCS;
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
        let mut a = Neighbour::default();
        let mut b = Neighbour::default();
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
