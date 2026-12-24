// SPDX-License-Identifier: ISC

use prost::Message;
use station_api::v1;

fn round_trip<M: Message + Default + PartialEq + std::fmt::Debug>(message: &M) {
    let decoded = M::decode(message.encode_to_vec().as_slice()).unwrap();
    assert_eq!(&decoded, message);
}

#[test]
fn a_set_names_the_output_offset_and_is_answered_with_the_input_offset() {
    let set = v1::SetModeRequest { mode: v1::Mode::Raw.into(), output: 300 };
    assert_eq!(set.encode_to_vec(), [0x08, 2, 0x10, 0xac, 0x02]);
    assert_eq!(v1::Applied { input: 5 }.encode_to_vec(), [0x08, 5]);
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
fn the_services_are_named_in_their_package() {
    assert_eq!(v1::station_server::SERVICE_NAME, "station.v1.Station");
    assert_eq!(v1::lookup_server::SERVICE_NAME, "station.v1.Lookup");
    assert_eq!(v1::tty_server::SERVICE_NAME, "station.v1.Tty");
}
