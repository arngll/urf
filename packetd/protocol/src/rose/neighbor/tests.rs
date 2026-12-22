// SPDX-License-Identifier: ISC

use super::*;

fn call_accepted(n: u8) -> Bytes {
    Bytes::copy_from_slice(&[0x10, n, 0x0F, 0x00, 0x00])
}

fn restart_request() -> Packet {
    let cause = RestartCause::DteOriginated;
    Packet { lci: Lci::ZERO, body: PacketBody::RestartRequest { cause, diagnostic: 0 } }
}

fn restart_confirmation() -> Packet {
    Packet { lci: Lci::ZERO, body: PacketBody::RestartConfirmation }
}

const RESTART_REQUEST: Bytes = Bytes::from_static(&[0x10, 0x00, 0xFB, 0x00, 0x00]);
const RESTART_CONFIRMATION: Bytes = Bytes::from_static(&[0x10, 0x00, 0xFF]);

#[test]
fn nothing_goes_until_the_link_is_restarted_and_then_what_waited_goes() {
    let mut a = Neighbor::default();
    let mut b = Neighbor::default();
    let asked = a.send(call_accepted(1));
    assert_eq!(asked.transmit, vec![RESTART_REQUEST], "the packet waits");
    assert_eq!(asked.t0, Some(TimerChange::Start(T0)));
    let again = a.send(call_accepted(2));
    assert!(again.transmit.is_empty(), "one request at a time");

    // B answers; A's queue goes.
    let answered = b.on_channel_zero(&restart_request());
    assert_eq!(answered.transmit, vec![RESTART_CONFIRMATION]);
    assert!(b.is_restarted());
    let flushed = a.on_channel_zero(&restart_confirmation());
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
    assert_eq!(a.restart().transmit, vec![RESTART_REQUEST]);
    let _ = b.on_channel_zero(&restart_request());
    assert_eq!(a.new_lci(|_| false), Lci::try_from(50).ok());
    assert_eq!(b.new_lci(|_| false), Lci::try_from(1).ok());
    assert_eq!(b.new_lci(|lci| lci.value() <= 2), Lci::try_from(3).ok(), "the first free one");
    assert_eq!(a.new_lci(|_| true), None);
}

#[test]
fn t0_asks_again_and_a_lost_link_forgets_what_waited() {
    let mut a = Neighbor::default();
    let _ = a.send(call_accepted(1));
    let again = a.t0_expired();
    assert_eq!(again.transmit, vec![RESTART_REQUEST]);
    assert_eq!(again.t0, Some(TimerChange::Start(T0)));
    a.link_lost();
    assert!(!a.is_restarted());
    let asked = a.send(call_accepted(4));
    assert_eq!(asked.transmit, vec![RESTART_REQUEST], "the request, not the packet");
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
    let _ = a.on_channel_zero(&restart_confirmation());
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
    let mut a = Neighbor::default();
    let asked = a.send(call_accepted(1));
    let first = a.on_channel_zero(&restart_request());
    assert_eq!(
        first,
        Effects {
            transmit: vec![RESTART_CONFIRMATION, call_accepted(1)],
            t0: Some(TimerChange::Stop),
            calls_cleared: false,
        },
        "{asked:?}"
    );

    let again = a.on_channel_zero(&restart_request());
    assert_eq!(
        again,
        Effects { transmit: vec![RESTART_CONFIRMATION], t0: None, calls_cleared: true }
    );
}

#[test]
fn the_end_that_answers_a_dtes_restart_is_the_dce_until_it_asks_for_one_itself() {
    let mut a = Neighbor::default();
    assert!(!a.is_dce());
    let _ = a.restart();
    let _ = a.on_channel_zero(&restart_confirmation());
    assert!(!a.is_dce());
    let _ = a.on_channel_zero(&restart_request());
    assert!(a.is_dce());
    let _ = a.t0_expired();
    assert!(!a.is_dce());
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
    let _ = answered.on_channel_zero(&restart_request());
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
    let explanation = bytes::Bytes::from_static(&[0x10]);
    let packet =
        Packet { lci: Lci::ZERO, body: PacketBody::Diagnostic { code: 0x26, explanation } };
    assert_eq!(a.on_channel_zero(&packet), Effects::default());
    assert!(!a.is_restarted());
}
