// SPDX-License-Identifier: ISC

use super::*;

const HELD: Bytes = Bytes::from_static(b"held");
const AFTER: Bytes = Bytes::from_static(b"after");

fn one_packet_at_a_time() -> Params {
    Params { window: Window::new(1).unwrap(), ..Params::default() }
}

fn piece(data: Bytes, more: bool) -> Piece {
    Piece { data, qualified: false, more }
}

fn reset_confirmation() -> Packet {
    on_channel_1(PacketBody::ResetConfirmation)
}

fn reset_request(cause: ResetCause, diagnostic: u8) -> Packet {
    on_channel_1(PacketBody::ResetRequest { cause, diagnostic })
}

fn there() -> Failed {
    Failed { call: id("VK2DOT"), address: "2080931214".parse::<Address>().unwrap() }
}

fn busy_there() -> ClearRequest {
    ClearRequest { cause: Cause::NumberBusy, diagnostic: 7, failed: Some(there()) }
}

fn cleared_as_busy_there() -> Packet {
    on_channel_1(PacketBody::ClearRequest {
        cause: Cause::NumberBusy,
        diagnostic: 7,
        facilities: there().encode().into(),
    })
}

#[test]
fn an_interrupt_passed_on_goes_out_on_a_call_with_nointerrupts() {
    let (mut a, _b) =
        connected_with(Params { workarounds: Workarounds::NO_INTERRUPTS, ..Params::default() });
    let sent = a.pass_interrupt(interrupt_of(b"\x01"));
    assert_eq!(sent, Effects { transmit: vec![interrupt_packet(b"\x01")], ..Effects::default() });
}

#[test]
fn an_interrupt_passed_on_during_a_reset_of_ours_goes_before_the_data_once_it_is_confirmed() {
    let mut a = awaiting_reset_confirmation();
    assert_eq!(a.send_piece(piece(AFTER, false)), Effects::default());
    assert_eq!(a.pass_interrupt(interrupt_of(b"\x01")), Effects::default());
    let done = a.on_packet(&reset_confirmation());
    assert_eq!(done.transmit, vec![interrupt_packet(b"\x01"), data_of_bytes(0, false, b"after")]);
}

#[test]
fn an_interrupt_passed_on_to_a_call_being_cleared_is_dropped() {
    let (mut a, _b) = connected();
    let _ = a.clear(Cause::DteOriginated, 0);
    assert_eq!(a.pass_interrupt(interrupt_of(b"\x01")), Effects::default());
}

#[test]
fn a_call_reset_with_its_partner_discards_what_it_holds_and_sends_the_partners_cause() {
    let (mut a, _b) = connected_with(one_packet_at_a_time());
    let _ = a.send_piece(piece(Bytes::from_static(b"out"), true));
    let _ = a.send_piece(piece(HELD, false));
    let _ = a.pass_interrupt(interrupt_of(b"\x01"));
    let _ = a.pass_interrupt(interrupt_of(b"\x02"));

    let reset = a.reset_with_partner(ResetCause::NetworkCongestion, 9);
    assert_eq!(reset.transmit, vec![reset_request(ResetCause::NetworkCongestion, 9)]);
    assert_eq!(reset.indications, vec![]);
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
    assert_eq!(a.on_packet(&reset_confirmation()).transmit, vec![]);
    assert_eq!((a.queued(), a.outstanding()), (0, 0));
}

#[test]
fn what_is_passed_on_while_a_call_resets_with_its_partner_goes_once_the_reset_is_confirmed() {
    let (mut a, _b) = connected();
    let _ = a.reset_with_partner(ResetCause::DteOriginated, 0);
    assert_eq!(a.send_piece(piece(AFTER, false)), Effects::default());
    let done = a.on_packet(&reset_confirmation());
    assert_eq!(done.transmit, vec![data_of_bytes(0, false, b"after")]);
}

#[test]
fn a_partner_reset_again_during_a_reset_of_ours_discards_what_is_held_and_sends_nothing() {
    let (mut a, _b) = connected();
    let _ = a.reset_with_partner(ResetCause::DteOriginated, 0);
    let _ = a.send_piece(piece(HELD, false));
    let _ = a.pass_interrupt(interrupt_of(b"\x01"));
    assert_eq!(a.reset_with_partner(ResetCause::DteOriginated, 5), Effects::default());
    assert_eq!(a.on_packet(&reset_confirmation()).transmit, vec![]);
}

#[test]
fn a_call_may_be_reset_while_it_carries_data_or_is_resetting_and_not_once_it_is_being_cleared() {
    let (mut a, _b) = connected();
    assert!(a.may_be_reset());
    let _ = a.reset_with_partner(ResetCause::DteOriginated, 0);
    assert!(a.may_be_reset());
    let _ = a.on_packet(&reset_confirmation());
    let _ = a.send_piece(piece(HELD, false));
    let _ = a.goodbye(Cause::DteOriginated, 0);
    assert_eq!(a.state(), State::DataTransfer);
    assert!(!a.may_be_reset());
    let _ = a.clear(Cause::DteOriginated, 0);
    assert!(!a.may_be_reset());
}

#[test]
fn a_call_whose_unsent_data_is_discarded_sends_none_of_it_when_the_far_end_resets() {
    let (mut a, _b) = connected_with(one_packet_at_a_time());
    let _ = a.send_piece(piece(Bytes::from_static(b"out"), false));
    let _ = a.send_piece(piece(HELD, false));
    a.discard_unsent();
    let reset = a.on_packet(&far_end_reset(ResetCause::DteOriginated, 0));
    assert_eq!(reset.transmit, vec![reset_confirmation()]);
}

#[test]
fn with_resend_after_reset_a_call_reset_with_its_partner_keeps_what_it_holds() {
    let params = Params { workarounds: Workarounds::RESEND_AFTER_RESET, ..one_packet_at_a_time() };
    let (mut a, _b) = connected_with(params);
    let _ = a.send_piece(piece(HELD, false));
    let _ = a.reset_with_partner(ResetCause::DteOriginated, 0);
    let done = a.on_packet(&reset_confirmation());
    assert_eq!(done.transmit, vec![data_of_bytes(0, false, b"held")]);
}

#[test]
fn a_goodbye_that_says_where_the_call_failed_says_so_after_what_the_call_holds() {
    let (mut a, _b) = connected();
    let _ = a.send_piece(piece(HELD, false));
    assert_eq!(a.goodbye_with(busy_there()), waiting());
    let last = a.on_packet(&on_channel_1(PacketBody::Rr { nr: seq(1) }));
    assert_eq!(last.transmit, vec![cleared_as_busy_there()]);
}

#[test]
fn a_clear_that_says_where_the_call_failed_goes_at_once_and_drops_what_the_call_holds() {
    let (mut a, _b) = connected_with(one_packet_at_a_time());
    let _ = a.send_piece(piece(Bytes::from_static(b"out"), false));
    let _ = a.send_piece(piece(HELD, false));
    assert_eq!(a.clear_with(busy_there()).transmit, vec![cleared_as_busy_there()]);
    assert_eq!(a.queued(), 0);
}

#[test]
fn a_call_request_passed_on_is_the_octets_that_came() {
    let raw = Bytes::from_static(b"\x02\x01\x02user data");
    let (called, calling) = (facilities().called.address, facilities().calling.address);
    let request = CallRequest::passed_on(called, calling, raw.clone());
    assert_eq!((request.called(), request.calling()), (called, calling));
    assert_eq!(
        PacketBody::from(request),
        PacketBody::CallRequest { dest: called, src: calling, facilities: raw }
    );
}
