// SPDX-License-Identifier: ISC

use prost::Message;
use user_api::v1;

fn round_trip<M: Message + Default + PartialEq + std::fmt::Debug>(message: &M) {
    let decoded = M::decode(message.encode_to_vec().as_slice()).unwrap();
    assert_eq!(&decoded, message);
}

const SINCE: prost_types::Timestamp = prost_types::Timestamp { seconds: 1_760_000_000, nanos: 0 };

#[test]
fn an_opened_session_names_its_caller_and_how_the_caller_arrived() {
    round_trip(&v1::OpenRequest {
        caller: "KZ2X-7".into(),
        protocol: v1::Protocol::Ax25.into(),
        service: "node".into(),
        since: Some(SINCE),
        remote: "KZ2X-7".into(),
        port: "vhf0".into(),
        terminal: v1::Terminal::Holder.into(),
        number: Some(3),
        pid: Some(4242),
    });
    let opened = v1::SessionEvent {
        event: Some(v1::session_event::Event::Opened(v1::Opened { number: 3 })),
    };
    assert_eq!(opened.encode_to_vec(), [0x0a, 2, 0x08, 3]);
    round_trip(&opened);
    round_trip(&v1::SessionEvent {
        event: Some(v1::session_event::Event::Told(v1::Told { text: "hello\n".into() })),
    });
}

#[test]
fn a_listed_session_has_what_it_is_doing_and_the_call_it_placed() {
    let session = v1::Session {
        number: 1,
        caller: "KZ2X-7".into(),
        protocol: v1::Protocol::Ax25.into(),
        service: "node".into(),
        pid: Some(4242),
        since: Some(SINCE),
        remote: "KZ2X-7".into(),
        port: "vhf0".into(),
        doing: "call".into(),
        placed: Some(v1::Placed {
            protocol: v1::Protocol::Netrom.into(),
            called: "N7LEM".into(),
            port: String::new(),
        }),
    };
    round_trip(&v1::ListReply { sessions: vec![session.clone(), session] });
}

#[test]
fn every_other_request_names_the_session_by_number() {
    assert_eq!(v1::HangUpRequest { number: 5 }.encode_to_vec(), [0x08, 5]);
    assert_eq!(v1::StartedRequest { number: 5, pid: 9 }.encode_to_vec(), [0x08, 5, 0x10, 9]);
    assert_eq!(
        v1::DoingRequest { number: 5, doing: "BBS".into() }.encode_to_vec(),
        [0x08, 5, 0x12, 3, b'B', b'B', b'S']
    );
    assert_eq!(
        v1::TellRequest { number: 5, text: "hi".into() }.encode_to_vec(),
        [0x08, 5, 0x12, 2, b'h', b'i']
    );
    assert_eq!(v1::HearRequest { number: 5 }.encode_to_vec(), [0x08, 5]);
    round_trip(&v1::CallPlacedRequest { number: 5, placed: Some(v1::Placed::default()) });
    assert_eq!(v1::CallEndedRequest { number: 5, call: 2 }.encode_to_vec(), [0x08, 5, 0x10, 2]);
}

#[test]
fn the_service_is_named_in_its_package() {
    assert_eq!(v1::sessions_server::SERVICE_NAME, "user.v1.Sessions");
}
