// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::rose::Address;
use urf::rose::codec::packet::{Cause, InterruptData, PacketBody, ResetCause, RestartCause};
use urf_protocol::seq::{Mod8, Seq};

use super::*;

#[derive(Debug, PartialEq, Eq)]
struct Row {
    ready: Action,
    awaiting_call_accepted: Action,
    deferred_call_acceptance: Action,
    data_transfer: Action,
    awaiting_reset_confirmation: Action,
    awaiting_clear_confirmation: Action,
}

fn row(received: Received) -> Row {
    Row {
        ready: action(State::Ready, received),
        awaiting_call_accepted: action(State::AwaitingCallAccepted, received),
        deferred_call_acceptance: action(State::DeferredCallAcceptance, received),
        data_transfer: action(State::DataTransfer, received),
        awaiting_reset_confirmation: action(State::AwaitingResetConfirmation, received),
        awaiting_clear_confirmation: action(State::AwaitingClearConfirmation, received),
    }
}

fn row_of(body: &PacketBody) -> Row {
    row(Received::from(body))
}

fn clear(diagnostic: u8) -> Action {
    Action::Clear { diagnostic }
}

fn reset(diagnostic: u8) -> Action {
    Action::Reset { diagnostic }
}

#[test]
fn table_c3_call_request() {
    let body = PacketBody::CallRequest {
        dest: "2080931214".parse::<Address>().unwrap(),
        src: "2080123456".parse::<Address>().unwrap(),
        facilities: Bytes::new(),
    };
    assert_eq!(
        row_of(&body),
        Row {
            ready: Action::NewCall,
            awaiting_call_accepted: Action::CallCollision,
            deferred_call_acceptance: clear(21),
            data_transfer: clear(23),
            awaiting_reset_confirmation: clear(23),
            awaiting_clear_confirmation: Action::Discard,
        }
    );
}

#[test]
fn table_c3_call_accepted() {
    assert_eq!(
        row_of(&PacketBody::CallAccepted),
        Row {
            ready: clear(20),
            awaiting_call_accepted: Action::Take,
            deferred_call_acceptance: clear(21),
            data_transfer: clear(23),
            awaiting_reset_confirmation: clear(23),
            awaiting_clear_confirmation: Action::Discard,
        }
    );
}

#[test]
fn table_c3_clear_request() {
    let body = PacketBody::ClearRequest {
        cause: Cause::DteOriginated,
        diagnostic: 0,
        facilities: Bytes::new(),
    };
    assert_eq!(
        row_of(&body),
        Row {
            ready: Action::Take,
            awaiting_call_accepted: Action::Take,
            deferred_call_acceptance: Action::Take,
            data_transfer: Action::Take,
            awaiting_reset_confirmation: Action::Take,
            awaiting_clear_confirmation: Action::Take,
        }
    );
}

#[test]
fn table_c3_clear_confirmation() {
    assert_eq!(
        row_of(&PacketBody::ClearConfirmation),
        Row {
            ready: clear(20),
            awaiting_call_accepted: clear(22),
            deferred_call_acceptance: clear(21),
            data_transfer: clear(23),
            awaiting_reset_confirmation: clear(23),
            awaiting_clear_confirmation: Action::Take,
        }
    );
}

#[test]
fn table_c4_reset_request() {
    let body = PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 };
    assert_eq!(
        row_of(&body),
        Row {
            ready: clear(20),
            awaiting_call_accepted: clear(22),
            deferred_call_acceptance: clear(21),
            data_transfer: Action::Take,
            awaiting_reset_confirmation: Action::Take,
            awaiting_clear_confirmation: Action::Discard,
        }
    );
}

#[test]
fn table_c4_reset_confirmation() {
    assert_eq!(
        row_of(&PacketBody::ResetConfirmation),
        Row {
            ready: clear(20),
            awaiting_call_accepted: clear(22),
            deferred_call_acceptance: clear(21),
            data_transfer: reset(27),
            awaiting_reset_confirmation: Action::Take,
            awaiting_clear_confirmation: Action::Discard,
        }
    );
}

fn is_the_row_of_data_interrupt_and_flow_control(body: &PacketBody) {
    assert_eq!(
        row_of(body),
        Row {
            ready: clear(20),
            awaiting_call_accepted: clear(22),
            deferred_call_acceptance: clear(21),
            data_transfer: Action::Take,
            awaiting_reset_confirmation: Action::Discard,
            awaiting_clear_confirmation: Action::Discard,
        }
    );
}

#[test]
fn table_c4_data() {
    let zero = Seq::zero(Mod8);
    is_the_row_of_data_interrupt_and_flow_control(&PacketBody::Data {
        ns: zero,
        nr: zero,
        q: false,
        more: false,
        data: Bytes::from_static(b"73"),
    });
}

#[test]
fn table_c4_rr() {
    is_the_row_of_data_interrupt_and_flow_control(&PacketBody::Rr { nr: Seq::zero(Mod8) });
}

#[test]
fn table_c4_rnr() {
    is_the_row_of_data_interrupt_and_flow_control(&PacketBody::Rnr { nr: Seq::zero(Mod8) });
}

#[test]
fn table_c4_rej() {
    is_the_row_of_data_interrupt_and_flow_control(&PacketBody::Rej { nr: Seq::zero(Mod8) });
}

#[test]
fn table_c4_interrupt() {
    let data = InterruptData::new(Bytes::from_static(b"\x03")).unwrap();
    is_the_row_of_data_interrupt_and_flow_control(&PacketBody::Interrupt { data });
}

#[test]
fn table_c4_interrupt_confirmation() {
    is_the_row_of_data_interrupt_and_flow_control(&PacketBody::InterruptConfirmation);
}

fn is_the_row_of_a_restart_packet(body: &PacketBody) {
    assert_eq!(
        row_of(body),
        Row {
            ready: clear(41),
            awaiting_call_accepted: clear(41),
            deferred_call_acceptance: clear(41),
            data_transfer: reset(41),
            awaiting_reset_confirmation: Action::Discard,
            awaiting_clear_confirmation: Action::Discard,
        }
    );
}

#[test]
fn tables_c3_and_c4_restart_request_on_a_channel_other_than_0() {
    is_the_row_of_a_restart_packet(&PacketBody::RestartRequest {
        cause: RestartCause::DteOriginated,
        diagnostic: 0,
    });
}

#[test]
fn tables_c3_and_c4_restart_confirmation_on_a_channel_other_than_0() {
    is_the_row_of_a_restart_packet(&PacketBody::RestartConfirmation);
}

#[test]
fn tables_c3_and_c4_packet_too_short_to_have_a_type() {
    assert_eq!(
        row(Received::NoType),
        Row {
            ready: clear(38),
            awaiting_call_accepted: clear(38),
            deferred_call_acceptance: clear(38),
            data_transfer: reset(38),
            awaiting_reset_confirmation: Action::Discard,
            awaiting_clear_confirmation: Action::Discard,
        }
    );
}

fn is_the_row_of_a_type_not_known(received: Received) {
    assert_eq!(
        row(received),
        Row {
            ready: clear(33),
            awaiting_call_accepted: clear(33),
            deferred_call_acceptance: clear(33),
            data_transfer: reset(33),
            awaiting_reset_confirmation: Action::Discard,
            awaiting_clear_confirmation: Action::Discard,
        }
    );
}

#[test]
fn tables_c3_and_c4_packet_of_a_type_not_known() {
    is_the_row_of_a_type_not_known(Received::UnknownType);
}

#[test]
fn tables_c3_and_c4_diagnostic_on_a_channel_other_than_0() {
    let body = PacketBody::Diagnostic { code: 38, explanation: Bytes::new() };
    is_the_row_of_a_type_not_known(Received::from(&body));
}
