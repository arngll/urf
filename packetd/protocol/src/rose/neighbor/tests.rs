// SPDX-License-Identifier: ISC

use super::*;

impl Neighbor {
    /// Whether the link has been restarted and takes packets.
    pub(crate) fn is_restarted(&self) -> bool {
        self.restarted
    }
}

fn call_accepted(n: u16) -> Packet {
    Packet {
        lci: Lci::try_from(n).unwrap(),
        body: PacketBody::CallAccepted,
    }
}

#[test]
fn nothing_goes_until_the_link_is_restarted_and_then_what_waited_goes() {
    let mut a = Neighbor::default();
    let mut b = Neighbor::default();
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
        Neighbor::default().new_lci(|_| false),
        Lci::try_from(4095).ok(),
        "the whole LCI field unless told less"
    );
    assert_eq!(MaxCalls::try_from(0), Err(BadMaxCalls(0)));
    assert_eq!(MaxCalls::try_from(4096), Err(BadMaxCalls(4096)));
    let mut a = Neighbor::new(MaxCalls::LINUX);
    let mut b = Neighbor::new(MaxCalls::LINUX);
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
    let mut a = Neighbor::default();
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

/// What waits for the restart is counted until it goes, and forgotten
/// when the link is lost.
#[test]
fn what_waits_for_the_restart_is_counted() {
    let mut a = Neighbor::default();
    assert_eq!(a.waiting(), 0);
    let _ = a.send(call_accepted(1));
    let _ = a.send(call_accepted(2));
    assert_eq!(a.waiting(), 2);
    let _ = a.on_channel_zero(&Packet {
        lci: Lci::ZERO,
        body: PacketBody::RestartConfirmation,
    });
    assert_eq!(a.waiting(), 0);
    a.link_lost();
    let _ = a.send(call_accepted(3));
    assert_eq!(a.waiting(), 1);
    a.link_lost();
    assert_eq!(a.waiting(), 0);
}

/// The neighbor's RESTART REQUEST on an interface already restarted
/// clears every call on it, as X.25 has it; one that answers or
/// crosses our own request, before any call could be up, clears none.
#[test]
fn a_restart_of_a_live_interface_clears_its_calls() {
    let restart = Packet {
        lci: Lci::ZERO,
        body: PacketBody::RestartRequest {
            cause: Cause::DteOriginated,
            diagnostic: 0,
        },
    };
    let mut a = Neighbor::default();
    let asked = a.send(call_accepted(1));
    let first = a.on_channel_zero(&restart);
    assert_eq!(
        first,
        Effects {
            transmit: vec![
                Packet {
                    lci: Lci::ZERO,
                    body: PacketBody::RestartConfirmation
                },
                call_accepted(1)
            ],
            t0: Some(TimerChange::Stop),
            calls_cleared: false,
        },
        "{asked:?}"
    );

    let again = a.on_channel_zero(&restart);
    assert_eq!(
        again,
        Effects {
            transmit: vec![Packet {
                lci: Lci::ZERO,
                body: PacketBody::RestartConfirmation
            }],
            t0: None,
            calls_cleared: true,
        }
    );
}

/// The link coming up asks for a restart only when none is asked for
/// and none has been had: a second request would, on a live
/// interface, clear the calls the first let through.
#[test]
fn the_link_coming_up_asks_for_a_restart_only_once() {
    let mut asked = Neighbor::default();
    let _ = asked.send(call_accepted(1));
    assert_eq!(asked.restart(), Effects::default(), "one is out already");

    let mut answered = Neighbor::default();
    let _ = answered.on_channel_zero(&Packet {
        lci: Lci::ZERO,
        body: PacketBody::RestartRequest {
            cause: Cause::DteOriginated,
            diagnostic: 0,
        },
    });
    assert_eq!(answered.restart(), Effects::default(), "restarted already");
    assert!(answered.is_restarted());
}

#[test]
fn a_limit_of_one_to_4095_calls_is_one() {
    assert_eq!(MaxCalls::try_from(1).map(MaxCalls::get), Ok(1));
    assert_eq!(MaxCalls::try_from(4095), Ok(MaxCalls::MAX));
}

#[test]
fn a_packet_on_channel_zero_that_is_no_restart_does_nothing() {
    let mut a = Neighbor::default();
    let _ = a.send(call_accepted(1));
    let packet = Packet {
        lci: Lci::ZERO,
        body: PacketBody::Diagnostic { code: 0x26 },
    };
    assert_eq!(a.on_channel_zero(&packet), Effects::default());
    assert!(!a.is_restarted());
}
