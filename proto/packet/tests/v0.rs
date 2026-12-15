// SPDX-License-Identifier: ISC

use packet::v0::{self as v1, arngll, ax25, netrom, rose};
use prost::Message;

#[test]
fn each_descriptor_is_a_message_of_its_own() {
    let bytes = vec![1, 2, 3];
    let encoded = [0x0a, 0x03, 1, 2, 3];
    assert_eq!(v1::Client { descriptor: bytes.clone() }.encode_to_vec(), encoded);
    assert_eq!(v1::Circuit { descriptor: bytes.clone() }.encode_to_vec(), encoded);
    assert_eq!(v1::Listener { descriptor: bytes.clone() }.encode_to_vec(), encoded);
    assert_eq!(v1::Bind { descriptor: bytes }.encode_to_vec(), encoded);
}

#[test]
fn each_protocol_has_an_address_of_its_own() {
    let n7lem_7 = ax25::Address { callsign: "N7LEM".into(), ssid: 7 };
    assert_eq!(n7lem_7.encode_to_vec(), [0x0a, 5, b'N', b'7', b'L', b'E', b'M', 0x10, 7]);

    let node = ax25::Address { callsign: "N7LEM".into(), ssid: 0 };
    assert_eq!(
        netrom::Address { node: Some(node), user: None }.encode_to_vec(),
        [0x0a, 7, 0x0a, 5, b'N', b'7', b'L', b'E', b'M']
    );

    assert_eq!(
        rose::Address { dnic: "3100".into(), number: "555123".into() }.encode_to_vec(),
        [0x0a, 4, b'3', b'1', b'0', b'0', 0x12, 6, b'5', b'5', b'5', b'1', b'2', b'3']
    );

    assert_eq!(
        arngll::Address { address: "N7LEM".into() }.encode_to_vec(),
        [0x0a, 5, b'N', b'7', b'L', b'E', b'M']
    );
}

#[test]
fn a_connect_names_its_protocol_by_the_arm_it_takes() {
    let request = v1::ConnectRequest {
        r#type: v1::SocketType::Stream.into(),
        protocol: Some(v1::connect_request::Protocol::Ax25(ax25::Connect {
            destination: Some(ax25::Address { callsign: "W1AW".into(), ssid: 0 }),
            source: None,
            via: Vec::new(),
            port: None,
            options: None,
        })),
    };
    assert_eq!(
        request.encode_to_vec(),
        [0x08, 0x01, 0x12, 0x08, 0x0a, 0x06, 0x0a, 0x04, b'W', b'1', b'A', b'W']
    );
}

#[test]
fn a_close_says_what_the_protocol_said() {
    let event = v1::CircuitEvent::decode([0x4a, 4, 0x12, 2, 0x08, 1].as_slice()).unwrap();
    assert_eq!(
        event.event,
        Some(v1::circuit_event::Event::Closed(v1::Closed {
            cause: Some(v1::closed::Cause::Ax25(ax25::Closed {
                reason: ax25::closed::Reason::Disconnected.into(),
            })),
        }))
    );
}

#[test]
fn an_error_reason_is_named_as_error_info_names_it() {
    assert_eq!(v1::ErrorReason::InUse.as_str_name(), "ERROR_REASON_IN_USE");
    assert_eq!(v1::ErrorReason::StaleInstance.as_str_name(), "ERROR_REASON_STALE_INSTANCE");
}

#[test]
fn the_packet_and_station_services_are_named_in_their_package() {
    assert_eq!(v1::packet_server::SERVICE_NAME, "packet.v1.Packet");
    assert_eq!(v1::station_server::SERVICE_NAME, "packet.v1.Station");
}

pub fn clients(
    channel: tonic::transport::Channel,
) -> (
    v1::packet_client::PacketClient<tonic::transport::Channel>,
    v1::station_client::StationClient<tonic::transport::Channel>,
) {
    (
        v1::packet_client::PacketClient::new(channel.clone()),
        v1::station_client::StationClient::new(channel),
    )
}
