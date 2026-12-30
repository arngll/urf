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
    let answered = b.on_channel_zero(&restart_request(), Role::Dte);
    assert_eq!(answered.transmit, vec![RESTART_CONFIRMATION]);
    assert!(b.is_restarted());
    let flushed = a.on_channel_zero(&restart_confirmation(), Role::Dte);
    assert!(a.is_restarted());
    assert_eq!(flushed.t0, Some(TimerChange::Stop));
    assert_eq!(flushed.transmit, vec![call_accepted(1), call_accepted(2)]);
    assert_eq!(a.send(call_accepted(3)).transmit, vec![call_accepted(3)]);
}

#[test]
fn the_dte_numbers_channels_from_the_top_and_the_dce_from_the_bottom() {
    assert_eq!(
        Neighbor::default().new_lci(MaxCalls::default(), |_| false),
        Lci::try_from(4095).ok(),
        "the whole LCI field unless told less"
    );
    let mut a = Neighbor::default();
    let mut b = Neighbor::default();
    assert_eq!(a.restart().transmit, vec![RESTART_REQUEST]);
    let _ = b.on_channel_zero(&restart_request(), Role::Dte);
    let limit = MaxCalls::try_from(50).expect("a limit");
    assert_eq!(a.new_lci(limit, |_| false), Lci::try_from(50).ok());
    assert_eq!(b.new_lci(limit, |_| false), Lci::try_from(1).ok());
    let third = Lci::try_from(3).ok();
    assert_eq!(b.new_lci(limit, |lci| lci.value() <= 2), third, "the first free one");
    assert_eq!(a.new_lci(limit, |_| true), None);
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
    let _ = a.on_channel_zero(&restart_confirmation(), Role::Dte);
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
    let first = a.on_channel_zero(&restart_request(), Role::Dte);
    assert_eq!(
        first,
        Effects {
            transmit: vec![RESTART_CONFIRMATION, call_accepted(1)],
            t0: Some(TimerChange::Stop),
            calls_cleared: false,
        },
        "{asked:?}"
    );

    let again = a.on_channel_zero(&restart_request(), Role::Dte);
    assert_eq!(
        again,
        Effects { transmit: vec![RESTART_CONFIRMATION], t0: None, calls_cleared: true }
    );
}

#[test]
fn an_end_is_the_dte_after_its_own_restart_and_the_dce_after_the_neighbors() {
    let mut a = Neighbor::default();
    assert_eq!(a.role(), Role::Dte);
    let _ = a.restart();
    let _ = a.on_channel_zero(&restart_confirmation(), Role::Dte);
    assert_eq!(a.role(), Role::Dte);
    let _ = a.on_channel_zero(&restart_request(), Role::Dte);
    assert_eq!(a.role(), Role::Dce);
}

fn restarted_with_ours_unanswered(when_crossed: Role) -> Neighbor {
    let mut a = Neighbor::default();
    assert_eq!(a.restart().transmit, vec![RESTART_REQUEST]);
    assert_eq!(
        a.on_channel_zero(&restart_request(), when_crossed),
        Effects {
            transmit: vec![RESTART_CONFIRMATION],
            t0: Some(TimerChange::Stop),
            calls_cleared: false,
        }
    );
    a
}

fn restarts_crossed(when_crossed: Role) -> Neighbor {
    let mut a = restarted_with_ours_unanswered(when_crossed);
    assert_eq!(a.on_channel_zero(&restart_confirmation(), when_crossed), Effects::default());
    a
}

fn first_two_channels(neighbor: &Neighbor) -> [u16; 2] {
    let limit = MaxCalls::try_from(50).expect("a limit");
    let first = neighbor.new_lci(limit, |_| false).expect("a channel");
    let second = neighbor.new_lci(limit, |lci| lci == first).expect("a channel");
    [first.value(), second.value()]
}

#[test]
fn an_end_that_is_to_be_the_dte_after_a_crossing_is_and_takes_channels_from_the_top() {
    let a = restarts_crossed(Role::Dte);
    assert_eq!(a.role(), Role::Dte);
    assert_eq!(first_two_channels(&a), [50, 49]);
}

#[test]
fn an_end_that_is_to_be_the_dce_after_a_crossing_is_and_takes_channels_from_the_bottom() {
    let a = restarts_crossed(Role::Dce);
    assert_eq!(a.role(), Role::Dce);
    assert_eq!(first_two_channels(&a), [1, 2]);
}

fn is_the_dce_while_ours_is_unanswered(when_crossed: Role) {
    let a = restarted_with_ours_unanswered(when_crossed);
    assert!(a.is_restarted());
    assert_eq!(a.role(), Role::Dce);
    assert_eq!(first_two_channels(&a), [1, 2]);
}

#[test]
fn an_end_whose_own_request_is_not_confirmed_is_the_dce_though_a_crossing_would_make_it_the_dte() {
    is_the_dce_while_ours_is_unanswered(Role::Dte);
}

#[test]
fn an_end_whose_own_request_is_not_confirmed_is_the_dce_as_a_crossing_would_make_it() {
    is_the_dce_while_ours_is_unanswered(Role::Dce);
}

#[test]
fn an_end_whose_own_request_is_not_confirmed_asks_for_no_other_restart() {
    let mut a = restarted_with_ours_unanswered(Role::Dte);
    assert_eq!(a.restart(), Effects::default());
    assert_eq!(
        a.send(call_accepted(1)),
        Effects { transmit: vec![call_accepted(1)], ..Effects::default() }
    );
    assert_eq!(a.role(), Role::Dce);
}

fn is_the_dce_after_answering(when_crossed: Role) {
    let mut a = Neighbor::default();
    let _ = a.on_channel_zero(&restart_request(), when_crossed);
    assert_eq!(a.role(), Role::Dce);
    assert_eq!(first_two_channels(&a), [1, 2]);
}

#[test]
fn an_end_that_only_answers_is_the_dce_though_it_would_be_the_dte_after_a_crossing() {
    is_the_dce_after_answering(Role::Dte);
}

#[test]
fn an_end_that_only_answers_is_the_dce_as_it_would_be_after_a_crossing() {
    is_the_dce_after_answering(Role::Dce);
}

fn is_the_dte_once_confirmed(when_crossed: Role) {
    let mut a = Neighbor::default();
    let _ = a.restart();
    let _ = a.on_channel_zero(&restart_confirmation(), when_crossed);
    assert_eq!(a.role(), Role::Dte);
    assert_eq!(first_two_channels(&a), [50, 49]);
}

#[test]
fn an_end_whose_request_is_confirmed_is_the_dte_though_it_would_be_the_dce_after_a_crossing() {
    is_the_dte_once_confirmed(Role::Dce);
}

#[test]
fn an_end_whose_request_is_confirmed_is_the_dte_as_it_would_be_after_a_crossing() {
    is_the_dte_once_confirmed(Role::Dte);
}

#[test]
fn a_request_that_is_not_dte_originated_leaves_this_end_the_dte_even_when_it_crosses_ours() {
    let cause = RestartCause::NetworkOperational;
    let request =
        Packet { lci: Lci::ZERO, body: PacketBody::RestartRequest { cause, diagnostic: 0 } };
    let mut a = Neighbor::default();
    let _ = a.restart();
    assert_eq!(
        a.on_channel_zero(&request, Role::Dce),
        Effects {
            transmit: vec![RESTART_CONFIRMATION],
            t0: Some(TimerChange::Stop),
            calls_cleared: false,
        }
    );
    assert_eq!(a.role(), Role::Dte);
    let _ = a.on_channel_zero(&restart_confirmation(), Role::Dce);
    assert_eq!(a.role(), Role::Dte);
}

#[test]
fn an_end_that_was_the_dce_is_the_dte_once_it_asks_again_after_its_link_is_lost() {
    let mut a = Neighbor::default();
    let _ = a.on_channel_zero(&restart_request(), Role::Dce);
    a.link_lost();
    let _ = a.restart();
    let _ = a.on_channel_zero(&restart_confirmation(), Role::Dce);
    assert_eq!(a.role(), Role::Dte);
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
    let _ = answered.on_channel_zero(&restart_request(), Role::Dte);
    assert_eq!(answered.restart(), Effects::default(), "restarted already");
    assert!(answered.is_restarted());
}

#[test]
fn a_packet_on_channel_zero_that_is_no_restart_does_nothing() {
    let mut a = Neighbor::default();
    let _ = a.send(call_accepted(1));
    let explanation = bytes::Bytes::from_static(&[0x10]);
    let packet =
        Packet { lci: Lci::ZERO, body: PacketBody::Diagnostic { code: 0x26, explanation } };
    assert_eq!(a.on_channel_zero(&packet, Role::Dte), Effects::default());
    assert!(!a.is_restarted());
}
