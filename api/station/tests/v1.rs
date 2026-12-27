// SPDX-License-Identifier: ISC

use prost::Message;
use station_api::v1;

fn round_trip<M: Message + Default + PartialEq + std::fmt::Debug>(message: &M) {
    let decoded = M::decode(message.encode_to_vec().as_slice()).unwrap();
    assert_eq!(&decoded, message);
}

#[test]
fn a_set_names_the_output_offset_and_is_answered_with_the_input_offset_and_the_partial_line() {
    let set = v1::SetModeRequest { mode: v1::Mode::Raw.into(), output: 300 };
    assert_eq!(set.encode_to_vec(), [0x08, 2, 0x10, 0xac, 0x02]);
    let applied = v1::Applied { input: 5, partial_line: 3 };
    assert_eq!(applied.encode_to_vec(), [0x08, 5, 0x10, 3]);
    round_trip(&applied);
    round_trip(&set);
    round_trip(&v1::SetEchoRequest { echo: v1::Echo::None.into(), output: 1 });
    round_trip(&v1::SetCharsetRequest { charset: v1::Charset::Utf8.into(), output: 2 });
    round_trip(&v1::DrainRequest { output: 9 });
    round_trip(&v1::DrainReply {});
    round_trip(&v1::GetRequest {});
    round_trip(&v1::Terminal {
        mode: v1::Mode::Cooked.into(),
        echo: v1::Echo::Character.into(),
        line_ending: v1::LineEnding::Crlf.into(),
        charset: v1::Charset::Ascii.into(),
        input: 12,
        output: 34,
    });
}

#[test]
fn a_lookup_names_a_service_and_is_answered_with_its_address() {
    let find = v1::FindRequest { service: v1::Service::Chatd.into() };
    assert_eq!(find.encode_to_vec(), [0x08, 3]);
    round_trip(&find);
    round_trip(&v1::FindReply { address: "unix:/run/urf/chatd.sock".into() });
}

#[test]
fn the_station_says_when_it_started() {
    round_trip(&v1::StartedRequest {});
    let at = prost_types::Timestamp { seconds: 1_760_000_000, nanos: 0 };
    let started = v1::StartedReply { at: Some(at) };
    assert_eq!(started.encode_to_vec(), [0x0a, 6, 0x08, 0x80, 0xf0, 0x9d, 0xc7, 0x06]);
    round_trip(&started);
}

#[test]
fn the_station_says_which_packetd_client_it_has_or_that_it_has_none() {
    round_trip(&v1::PacketdClientRequest {});
    let registered = v1::PacketdClientReply { descriptor: Some(vec![0x0a, 0xb1]) };
    assert_eq!(registered.encode_to_vec(), [0x0a, 2, 0x0a, 0xb1]);
    round_trip(&registered);
    let none = v1::PacketdClientReply { descriptor: None };
    assert_eq!(none.encode_to_vec(), Vec::<u8>::new());
    round_trip(&none);
}

#[test]
fn a_request_for_the_heard_list_names_a_port_or_asks_for_every_port() {
    let on_vhf0 = v1::ListHeardRequest { port: Some("vhf0".into()) };
    assert_eq!(on_vhf0.encode_to_vec(), [0x0a, 4, b'v', b'h', b'f', b'0']);
    round_trip(&on_vhf0);
    let everywhere = v1::ListHeardRequest { port: None };
    assert_eq!(everywhere.encode_to_vec(), Vec::<u8>::new());
    round_trip(&everywhere);
    round_trip(&v1::ListHeardReply {
        stations: vec![v1::HeardStation {
            id: "W1AW".into(),
            port: Some("vhf0".into()),
            count: 3,
            last_heard: Some(prost_types::Timestamp { seconds: 1_700_000_000, nanos: 5 }),
            mode: v1::HeardMode::Packet.into(),
            digis: vec!["RELAY".into(), "WIDE2-1".into()],
            frequency: Some("14.076500".into()),
            locator: Some("FN20".into()),
        }],
    });
}

#[test]
fn a_party_attached_to_ttylink_says_who_it_is_before_what_it_types() {
    use v1::attach_request::Said;
    let caller = v1::Caller { id: "W1AW".into(), protocol: "ssh".into(), local_echo: true };
    let party = v1::Party { party: Some(v1::party::Party::Caller(caller)) };
    round_trip(&v1::AttachRequest { said: Some(Said::Party(party)) });
    let operator = v1::Operator { callsign: "KZ2X".into() };
    let party = v1::Party { party: Some(v1::party::Party::Operator(operator)) };
    round_trip(&v1::AttachRequest { said: Some(Said::Party(party)) });
    let data = v1::AttachRequest { said: Some(Said::Data(b"73\r".to_vec())) };
    assert_eq!(data.encode_to_vec(), [0x12, 3, b'7', b'3', b'\r']);
    round_trip(&data);
    round_trip(&v1::AttachRequest { said: Some(Said::LocalEcho(false)) });
    round_trip(&v1::AttachReply { data: b"73\r\n".to_vec() });
}

#[test]
fn the_services_are_named_in_their_package() {
    assert_eq!(v1::station_server::SERVICE_NAME, "station.v1.Station");
    assert_eq!(v1::lookup_server::SERVICE_NAME, "station.v1.Lookup");
    assert_eq!(v1::tty_server::SERVICE_NAME, "station.v1.Tty");
    assert_eq!(v1::heard_server::SERVICE_NAME, "station.v1.Heard");
    assert_eq!(v1::tty_link_server::SERVICE_NAME, "station.v1.TtyLink");
}
