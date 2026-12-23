// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::codec::rose::packet::Cause;
use urf::types::rose::Address;

use super::*;

fn clear_request() -> PacketBody {
    PacketBody::ClearRequest {
        cause: Cause::DteOriginated,
        diagnostic: 0,
        facilities: Bytes::new(),
    }
}

fn call_request() -> PacketBody {
    PacketBody::CallRequest {
        dest: Address::parse_str("2080931214").unwrap(),
        src: Address::parse_str("2080123456").unwrap(),
        facilities: Bytes::new(),
    }
}

#[test]
fn a_channel_held_for_our_clear_takes_a_confirmation_or_a_crossing_clear() {
    let held = HeldFor::Clearing;
    assert_eq!(held.on_packet(&PacketBody::ClearConfirmation), Heard::Confirmation);
    assert_eq!(held.on_packet(&clear_request()), Heard::CrossingClear);
    assert_eq!(held.on_packet(&call_request()), Heard::Other);
    assert_eq!(held.on_packet(&PacketBody::CallAccepted), Heard::Other);
}

#[test]
fn a_channel_whose_clears_crossed_takes_a_confirmation_or_a_call() {
    let held = HeldFor::Crossed;
    assert_eq!(held.on_packet(&PacketBody::ClearConfirmation), Heard::Confirmation);
    assert_eq!(held.on_packet(&clear_request()), Heard::Other);
    assert_eq!(held.on_packet(&call_request()), Heard::Call);
    assert_eq!(held.on_packet(&PacketBody::CallAccepted), Heard::Other);
}

#[test]
fn a_channel_whose_call_was_not_answered_takes_a_confirmation_a_clear_or_a_call() {
    let held = HeldFor::Unanswered;
    assert_eq!(held.on_packet(&PacketBody::ClearConfirmation), Heard::Confirmation);
    assert_eq!(held.on_packet(&clear_request()), Heard::Clear);
    assert_eq!(held.on_packet(&call_request()), Heard::Call);
    assert_eq!(held.on_packet(&PacketBody::CallAccepted), Heard::Other);
}
