// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use proptest::prelude::*;
use proptest::sample::select;
use user_api::v1;

use super::{Error, Number, Opening, Placed, Session, Terminal};
use urf::station;
use urf::transport::{Address, Protocol};
use urf::types::port;

const NOW: Timestamp = Timestamp::constant(1_760_000_000, 0);

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn session() -> Session {
    Session {
        number: Number::new(3).unwrap(),
        caller: id("KZ2X-7"),
        protocol: Protocol::Ax25,
        service: "node".into(),
        pid: Some(4242),
        since: NOW,
        remote: Some(Address::Station(id("KZ2X-7"))),
        port: Some(port::Name::parse("vhf0").unwrap()),
        doing: Some("call".into()),
        placed: Some(Placed {
            protocol: Protocol::Netrom,
            called: Address::Station(id("N7LEM")),
            port: None,
        }),
    }
}

fn malformed<T: std::fmt::Debug>(read: Result<T, Error>) -> String {
    match read {
        Err(e @ Error::Malformed(_)) => e.to_string(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_session_is_written_as_text_and_numbers() {
    let expected = v1::Session {
        number: 3,
        caller: "KZ2X-7".into(),
        protocol: v1::Protocol::Ax25.into(),
        service: "node".into(),
        pid: Some(4242),
        since: Some(prost_types::Timestamp { seconds: 1_760_000_000, nanos: 0 }),
        remote: "KZ2X-7".into(),
        port: "vhf0".into(),
        doing: "call".into(),
        placed: Some(v1::Placed {
            protocol: v1::Protocol::Netrom.into(),
            called: "N7LEM".into(),
            port: String::new(),
        }),
    };
    assert_eq!(v1::Session::from(&session()), expected);
}

#[test]
fn a_request_with_a_field_that_does_not_parse_is_refused_and_the_field_is_named() {
    let good = v1::OpenRequest {
        caller: "KZ2X".into(),
        protocol: v1::Protocol::Telnet.into(),
        since: Some(prost_types::Timestamp { seconds: 1, nanos: 0 }),
        terminal: v1::Terminal::Absent.into(),
        ..v1::OpenRequest::default()
    };
    assert!(Opening::try_from(good.clone()).is_ok());
    let refusals = [
        (v1::OpenRequest { caller: String::new(), ..good.clone() }, "a malformed caller"),
        (v1::OpenRequest { protocol: 0, ..good.clone() }, "a malformed protocol"),
        (v1::OpenRequest { since: None, ..good.clone() }, "a malformed session start"),
        (v1::OpenRequest { terminal: 0, ..good.clone() }, "a malformed terminal"),
        (v1::OpenRequest { number: Some(0), ..good.clone() }, "a malformed session number"),
        (v1::OpenRequest { remote: "not one".into(), ..good }, "a malformed remote address"),
    ];
    for (request, why) in refusals {
        assert_eq!(malformed(Opening::try_from(request)), why);
    }
}

#[test]
fn a_session_number_reads_back_from_the_environment_and_zero_is_not_one() {
    let number = Number::new(17).unwrap();
    assert_eq!(number.to_string(), "17");
    assert_eq!("17".parse(), Ok(number));
    assert!("0".parse::<Number>().is_err());
    assert_eq!(Number::new(0), None);
}

#[test]
fn a_session_says_how_its_caller_arrived() {
    let direct = session();
    assert_eq!(direct.arrival(), "KZ2X-7 (AX.25 port vhf0)");
    let through = Session { remote: Some(Address::Station(id("N7LEM"))), port: None, ..session() };
    assert_eq!(through.arrival(), "KZ2X-7 (AX.25 N7LEM)");
}

const PROTOCOLS: [Protocol; 7] = [
    Protocol::Ax25,
    Protocol::Netrom,
    Protocol::Rose,
    Protocol::Telnet,
    Protocol::Ssh,
    Protocol::Sftp,
    Protocol::Http,
];

const TERMINALS: [Terminal; 3] = [Terminal::Absent, Terminal::Holder, Terminal::Program];

fn address() -> impl Strategy<Value = Address> {
    prop_oneof![
        "[A-Z]{1,2}[0-9][A-Z]{1,3}".prop_map(|call| Address::Station(id(&call))),
        any::<std::net::SocketAddrV4>().prop_map(|at| Address::Socket(at.into())),
        Just("2080110001".parse().unwrap()),
    ]
}

fn port() -> impl Strategy<Value = Option<port::Name>> {
    proptest::option::of("[a-z][a-z0-9]{0,7}".prop_map(|name| port::Name::parse(&name).unwrap()))
}

fn since() -> impl Strategy<Value = Timestamp> {
    (0i64..4_000_000_000, 0i32..1_000_000_000)
        .prop_map(|(seconds, nanos)| Timestamp::new(seconds, nanos).unwrap())
}

prop_compose! {
    fn openings()(
        number in proptest::option::of(1u64..),
        caller in any::<station::Id>(),
        protocol in select(PROTOCOLS.to_vec()),
        service in "[a-z]{0,8}",
        pid in any::<Option<u32>>(),
        since in since(),
        remote in proptest::option::of(address()),
        port in port(),
        terminal in select(TERMINALS.to_vec()),
    ) -> Opening {
        let number = number.and_then(Number::new);
        Opening { number, caller, protocol, service, pid, since, remote, port, terminal }
    }
}

prop_compose! {
    fn sessions()(
        opening in openings(),
        number in 1u64..,
        doing in proptest::option::of("[ -~]{1,20}"),
        placed in proptest::option::of((select(PROTOCOLS.to_vec()), address(), port())),
    ) -> Session {
        Session {
            number: Number::new(number).unwrap(),
            caller: opening.caller,
            protocol: opening.protocol,
            service: opening.service,
            pid: opening.pid,
            since: opening.since,
            remote: opening.remote,
            port: opening.port,
            doing,
            placed: placed.map(|(protocol, called, port)| Placed { protocol, called, port }),
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_session_comes_back(session in sessions()) {
        prop_assert_eq!(Session::try_from(v1::Session::from(&session)).ok(), Some(session));
    }

    #[test]
    fn an_opening_comes_back(opening in openings()) {
        prop_assert_eq!(Opening::try_from(v1::OpenRequest::from(&opening)).ok(), Some(opening));
    }

    #[test]
    fn any_opening_is_read_or_refused(
        (caller, remote, port) in any::<(String, String, String)>(),
        (protocol, terminal) in (-1i32..16, -1i32..8),
        (number, pid) in any::<(Option<u64>, Option<u32>)>(),
        since in proptest::option::of(any::<(i64, i32)>()),
    ) {
        let since = since.map(|(seconds, nanos)| prost_types::Timestamp { seconds, nanos });
        let request = v1::OpenRequest {
            caller, protocol, service: String::new(), since, remote, port, terminal, number, pid,
        };
        if let Ok(opening) = Opening::try_from(request) {
            prop_assert_eq!(Opening::try_from(v1::OpenRequest::from(&opening)).ok(), Some(opening));
        }
    }
}
