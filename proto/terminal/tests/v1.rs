// SPDX-License-Identifier: ISC

use prost::Message;
use terminal::v1;

#[test]
fn each_descriptor_is_a_message_of_its_own() {
    let encoded = [0x0a, 0x03, 1, 2, 3];
    assert_eq!(v1::Listener { descriptor: vec![1, 2, 3] }.encode_to_vec(), encoded);
    assert_eq!(v1::Session { descriptor: vec![1, 2, 3] }.encode_to_vec(), encoded);
}

#[test]
fn a_socket_address_is_its_ip_bytes_and_port() {
    let address = v1::SocketAddress { ip: vec![127, 0, 0, 1], port: 8010 };
    assert_eq!(address.encode_to_vec(), [0x0a, 4, 127, 0, 0, 1, 0x10, 0xca, 0x3e]);
}

#[test]
fn a_telnet_listen_names_its_address_tls_and_srp() {
    let listen = v1::ListenRequest {
        protocol: Some(v1::listen_request::Protocol::Telnet(v1::TelnetListen {
            address: Some(v1::SocketAddress { ip: vec![0, 0, 0, 0], port: 23 }),
            tls: Some(v1::Tls {
                certificate: Some(v1::tls::Certificate::SelfSigned(v1::SelfSigned {})),
            }),
            srp: true,
        })),
        backlog: Some(4),
        service: "telnet".to_owned(),
    };
    assert_eq!(
        listen.encode_to_vec(),
        [
            0x0a, 16, 0x0a, 8, 0x0a, 4, 0, 0, 0, 0, 0x10, 23, 0x12, 2, 0x12, 0, 0x18, 1, 0x18, 4,
            0x22, 6, b't', b'e', b'l', b'n', b'e', b't',
        ]
    );
}

#[test]
fn an_offer_says_who_logged_in_and_how() {
    let offered = v1::Offered {
        session: Some(v1::Session { descriptor: vec![9] }),
        number: 2,
        remote: None,
        local: None,
        user: "N7LEM".to_owned(),
        protocol: Some(v1::offered::Protocol::Ssh(v1::SshCaller {
            channel: v1::ssh_caller::Channel::Sftp as i32,
        })),
    };
    assert_eq!(
        offered.encode_to_vec(),
        [0x0a, 3, 0x0a, 1, 9, 0x10, 2, 0x2a, 5, b'N', b'7', b'L', b'E', b'M', 0x3a, 2, 0x08, 2]
    );
}

#[test]
fn a_session_ends_with_a_typed_close() {
    let closed = v1::SessionEvent {
        event: Some(v1::session_event::Event::Closed(v1::Closed {
            reason: v1::closed::Reason::Broken as i32,
        })),
    };
    assert_eq!(closed.encode_to_vec(), [0x22, 2, 0x08, 2]);
}

#[test]
fn the_reasons_are_named_as_error_info_names_them() {
    assert_eq!(v1::ErrorReason::UnknownDescriptor.as_str_name(), "ERROR_REASON_UNKNOWN_DESCRIPTOR");
    assert_eq!(v1::ErrorReason::NotWaiting.as_str_name(), "ERROR_REASON_NOT_WAITING");
}
