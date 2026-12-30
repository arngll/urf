// SPDX-License-Identifier: ISC

use packet_api::v1::{self, arngll, ax25, netrom, rose};
use prost::{Message, Name};

const DESCRIPTOR: &[u8] = &[1, 2, 3];

#[test]
fn a_descriptor_is_a_message_of_its_kind_and_protocol() {
    let named = [
        ax25::Endpoint::full_name(),
        ax25::Dialed::full_name(),
        ax25::Ringing::full_name(),
        ax25::Circuit::full_name(),
        netrom::Circuit::full_name(),
        rose::Circuit::full_name(),
        arngll::Endpoint::full_name(),
    ];
    assert_eq!(
        named,
        [
            "packet.v1.ax25.Endpoint",
            "packet.v1.ax25.Dialed",
            "packet.v1.ax25.Ringing",
            "packet.v1.ax25.Circuit",
            "packet.v1.netrom.Circuit",
            "packet.v1.rose.Circuit",
            "packet.v1.arngll.Endpoint",
        ]
    );
    assert_eq!(rose::Ringing { descriptor: DESCRIPTOR.into() }.encode_to_vec(), [0x0a, 3, 1, 2, 3]);
}

#[test]
fn each_protocol_has_a_service_of_its_own_for_its_streams() {
    assert_eq!(ax25::ax25_server::SERVICE_NAME, "packet.v1.ax25.Ax25");
    assert_eq!(netrom::netrom_server::SERVICE_NAME, "packet.v1.netrom.Netrom");
    assert_eq!(rose::rose_server::SERVICE_NAME, "packet.v1.rose.Rose");
    assert_eq!(arngll::arngll_server::SERVICE_NAME, "packet.v1.arngll.Arngll");
    assert_eq!(v1::packet_server::SERVICE_NAME, "packet.v1.Packet");
    assert_eq!(v1::station_server::SERVICE_NAME, "packet.v1.Station");
    assert_eq!(v1::control_server::SERVICE_NAME, "packet.v1.Control");
}

#[test]
fn a_netrom_node_has_its_id_its_alias_and_the_stations_further_addresses() {
    let kz2x = |ssid| ax25::Address { callsign: "KZ2X".into(), ssid };
    let node = netrom::Node {
        id: Some(kz2x(3)),
        alias: Some(netrom::Alias { alias: "KZNODE".into() }),
        addresses: vec![kz2x(5), kz2x(6)],
    };
    assert_eq!(
        node.encode_to_vec(),
        b"\x0a\x08\x0a\x04KZ2X\x10\x03\x12\x08\x0a\x06KZNODE\
          \x1a\x08\x0a\x04KZ2X\x10\x05\x1a\x08\x0a\x04KZ2X\x10\x06"
    );
}

#[test]
fn the_replies_of_the_two_steps_say_whether_each_was_taken_before() {
    assert_eq!(v1::ServeClientsReply { already_served: true }.encode_to_vec(), [0x08, 1]);
    assert_eq!(v1::StartPortsReply { already_started: true }.encode_to_vec(), [0x08, 1]);
    let info = v1::InfoReply { serves_clients: true, ports_started: true, ..Default::default() };
    assert_eq!(info.encode_to_vec(), [0x50, 1, 0x58, 1]);
}

#[test]
fn a_quiesce_says_how_many_links_it_left_and_info_how_long_it_takes_at_most() {
    assert_eq!(v1::QuiesceReply { links_left: 3 }.encode_to_vec(), [0x08, 3]);
    let half_a_minute = prost_types::Duration { seconds: 30, nanos: 0 };
    let info = v1::InfoReply { disconnect_within: Some(half_a_minute), ..Default::default() };
    assert_eq!(info.encode_to_vec(), [0x62, 2, 0x08, 30]);
}

#[test]
fn info_says_whether_flexnet_is_offered() {
    let info = v1::InfoReply { flexnet: true, ..Default::default() };
    assert_eq!(info.encode_to_vec(), [0x68, 1]);
}

#[test]
fn a_rose_reject_carries_its_descriptor_and_cause_in_one_arm() {
    let reject = v1::RejectRequest {
        protocol: Some(v1::reject_request::Protocol::Rose(rose::Reject {
            call: Some(rose::reject::Call::Ringing(rose::Ringing {
                descriptor: DESCRIPTOR.into(),
            })),
            clear: Some(rose::Clear { cause: 1, diagnostic: 2 }),
        })),
    };
    assert_eq!(
        reject.encode_to_vec(),
        [0x1a, 13, 0x0a, 5, 0x0a, 3, 1, 2, 3, 0x1a, 4, 0x08, 1, 0x10, 2]
    );
}

#[test]
fn a_closed_event_has_the_protocols_own_reason() {
    let closed = ax25::AttachEvent::decode([0x2a, 4, 0x12, 2, 0x08, 1].as_slice());
    assert_eq!(
        closed,
        Ok(ax25::AttachEvent {
            event: Some(ax25::attach_event::Event::Closed(ax25::Closed {
                cause: Some(ax25::closed::Cause::Ax25(ax25::Ended {
                    reason: ax25::ended::Reason::Disconnected.into(),
                })),
            })),
        })
    );
}

#[test]
fn a_dm_with_all_we_sent_acknowledged_has_a_reason_of_its_own() {
    let ended = ax25::Ended { reason: ax25::ended::Reason::DmAllAcknowledged.into() };
    assert_eq!(ended.encode_to_vec(), [0x08, 7]);
    assert_eq!(ax25::Ended::decode([0x08, 7].as_slice()), Ok(ended));
    assert_eq!(ax25::ended::Reason::DmAllAcknowledged.as_str_name(), "REASON_DM_ALL_ACKNOWLEDGED");
}

#[test]
fn an_option_is_named_by_its_own_field_number() {
    let paclen = ax25::Option { value: Some(ax25::option::Value::Paclen(128)) };
    assert_eq!(paclen.encode_to_vec(), [0x08, 0x80, 1]);
    assert_eq!(ax25::OptionName::Paclen as i32, 1);
    assert_eq!(ax25::OptionName::Compression as i32, 11);
    assert_eq!(ax25::OptionName::EveryPid as i32, 12);
    assert_eq!(ax25::OptionName::Stream as i32, 13);
    assert_eq!(netrom::OptionName::Paclen as i32, 6);
    assert_eq!(netrom::OptionName::Stream as i32, 7);
    assert_eq!(rose::OptionName::T3 as i32, 3);
    assert_eq!(rose::OptionName::HoldBack as i32, 6);
    assert_eq!(rose::OptionName::Stream as i32, 7);
}

#[test]
fn an_ax25_packet_may_name_its_pid_and_a_netrom_or_rose_packet_is_its_bytes() {
    let packet = |pid| ax25::Data { data: b"x"[..].into(), pid };
    let written = |pid| ax25::AttachRequest {
        message: Some(ax25::attach_request::Message::Data(packet(pid))),
    };
    assert_eq!(written(None).encode_to_vec(), [0x12, 3, 0x0A, 1, b'x']);
    assert_eq!(written(Some(0xCC)).encode_to_vec(), [0x12, 6, 0x0A, 1, b'x', 0x10, 0xCC, 0x01]);
    let read =
        ax25::AttachEvent { event: Some(ax25::attach_event::Event::Data(packet(Some(0xCC)))) };
    assert_eq!(read.encode_to_vec(), [0x0A, 6, 0x0A, 1, b'x', 0x10, 0xCC, 0x01]);
    let netrom = netrom::AttachRequest {
        message: Some(netrom::attach_request::Message::Data(b"x"[..].into())),
    };
    assert_eq!(netrom.encode_to_vec(), [0x12, 1, b'x']);
    let rose =
        rose::AttachRequest { message: Some(rose::attach_request::Message::Data(b"x"[..].into())) };
    assert_eq!(rose.encode_to_vec(), [0x12, 1, b'x']);
}

#[test]
fn a_flush_is_a_message_of_its_own_on_every_protocols_circuit() {
    let ax25 =
        ax25::AttachRequest { message: Some(ax25::attach_request::Message::Flush(ax25::Flush {})) };
    let netrom = netrom::AttachRequest {
        message: Some(netrom::attach_request::Message::Flush(netrom::Flush {})),
    };
    let rose =
        rose::AttachRequest { message: Some(rose::attach_request::Message::Flush(rose::Flush {})) };
    assert_eq!(ax25.encode_to_vec(), [0x2A, 0]);
    assert_eq!(netrom.encode_to_vec(), [0x2A, 0]);
    assert_eq!(rose.encode_to_vec(), [0x2A, 0]);
}

#[test]
fn only_rose_data_has_a_q_bit() {
    let qualified = rose::AttachRequest {
        message: Some(rose::attach_request::Message::Qualified(b"x"[..].into())),
    };
    assert_eq!(qualified.encode_to_vec(), [0x22, 1, b'x']);
    assert_eq!(
        ax25::AttachRequest::decode([0x22, 1, b'x'].as_slice()),
        Ok(ax25::AttachRequest { message: None })
    );
}

#[test]
fn only_rose_carries_interrupts() {
    let interrupt =
        rose::Control { request: Some(rose::control::Request::Interrupt(b"\x07"[..].into())) };
    assert_eq!(interrupt.encode_to_vec(), [0x22, 1, 0x07]);
    assert_eq!(
        ax25::Control::decode([0x22, 1, 0x07].as_slice()),
        Ok(ax25::Control { request: None })
    );
    let heard =
        rose::AttachEvent { event: Some(rose::attach_event::Event::Interrupt(b"\x07"[..].into())) };
    assert_eq!(heard.encode_to_vec(), [0x3A, 1, 0x07]);
    let refused =
        rose::InterruptRefused { reason: rose::interrupt_refused::Reason::NoInterrupts.into() };
    let answer = rose::ControlResponse {
        response: Some(rose::control_response::Response::InterruptRefused(refused)),
    };
    assert_eq!(answer.encode_to_vec(), [0x2A, 2, 0x08, 1]);
}

#[test]
fn a_circuit_of_any_protocol_may_ask_for_a_reset_and_only_roses_has_a_cause() {
    let asked = rose::ResetRequest { cause: Some(0), diagnostic: Some(9) };
    let control = rose::Control { request: Some(rose::control::Request::Reset(asked)) };
    assert_eq!(control.encode_to_vec(), [0x2A, 4, 0x08, 0, 0x10, 9]);
    let control =
        ax25::Control { request: Some(ax25::control::Request::Reset(ax25::ResetRequest {})) };
    assert_eq!(control.encode_to_vec(), [0x2A, 0]);
    let resetting = netrom::control_response::Response::Resetting(v1::Resetting {});
    let answer = netrom::ControlResponse { response: Some(resetting) };
    assert_eq!(answer.encode_to_vec(), [0x32, 0]);
    let refused = v1::ResetRefused { reason: v1::reset_refused::Reason::NoReset.into() };
    let answer = netrom::ControlResponse {
        response: Some(netrom::control_response::Response::ResetRefused(refused)),
    };
    assert_eq!(answer.encode_to_vec(), [0x3A, 2, 0x08, 1]);
}

#[test]
fn only_a_netrom_circuit_says_that_the_link_beneath_it_changed() {
    let through = ax25::NeighborLinked::default();
    let told = netrom::AttachEvent { event: Some(netrom::attach_event::Event::Through(through)) };
    assert_eq!(told.encode_to_vec(), [0x42, 0]);
    assert_eq!(
        rose::AttachEvent::decode([0x42, 0].as_slice()),
        Ok(rose::AttachEvent { event: None })
    );
}

#[test]
fn an_error_reason_is_named_as_error_info_names_it() {
    assert_eq!(v1::ErrorReason::StaleInstance.as_str_name(), "ERROR_REASON_STALE_INSTANCE");
    assert_eq!(v1::ErrorReason::NeighborInUse.as_str_name(), "ERROR_REASON_NEIGHBOR_IN_USE");
    assert_eq!(v1::ErrorReason::TooLong.as_str_name(), "ERROR_REASON_TOO_LONG");
    assert_eq!(v1::ErrorReason::TooLong as i32, 24);
}
