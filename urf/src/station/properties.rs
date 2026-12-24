// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use proptest::sample::select;
use station_api::v1;

use super::conference::{Conference, Kind};
use super::lookup::Service;
use super::tty::{Delivered, Terminal, Written};
use crate::transport::Protocol;
use urf_term::{Charset, EchoPolicy, LineEnding, Mode};

const PROTOCOLS: [Protocol; 7] = [
    Protocol::Ax25,
    Protocol::Netrom,
    Protocol::Rose,
    Protocol::Telnet,
    Protocol::Ssh,
    Protocol::Sftp,
    Protocol::Http,
];

fn terminal() -> impl Strategy<Value = Terminal> {
    (
        select(vec![Mode::Cooked, Mode::Raw]),
        select(vec![None, Some(EchoPolicy::Character), Some(EchoPolicy::Line)]),
        select(vec![LineEnding::Cr, LineEnding::Lf, LineEnding::CrLf]),
        select(vec![Charset::Ascii, Charset::Utf8]),
        any::<u64>(),
        any::<u64>(),
    )
        .prop_map(|(mode, echo, line_ending, charset, delivered, written)| Terminal {
            mode,
            echo,
            line_ending,
            charset,
            delivered: Delivered(delivered),
            written: Written(written),
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_protocol_a_conference_and_a_kind_come_back(
        protocol in select(PROTOCOLS.to_vec()),
        conference in select(vec![Conference::Chat, Conference::Convers]),
        kind in select(vec![Kind::Line, Kind::Action, Kind::Notice]),
    ) {
        prop_assert_eq!(Protocol::try_from(v1::Protocol::from(protocol)).ok(), Some(protocol));
        prop_assert_eq!(
            Conference::try_from(v1::Conference::from(conference)).ok(),
            Some(conference)
        );
        prop_assert_eq!(Kind::try_from(v1::Kind::from(kind)).ok(), Some(kind));
    }

    #[test]
    fn only_an_unspecified_protocol_conference_or_kind_is_refused(number in -1i32..16) {
        if let Ok(wire) = v1::Protocol::try_from(number) {
            let named = (wire != v1::Protocol::Unspecified).then_some(wire);
            prop_assert_eq!(Protocol::try_from(wire).ok().map(v1::Protocol::from), named);
        }
        if let Ok(wire) = v1::Conference::try_from(number) {
            let named = (wire != v1::Conference::Unspecified).then_some(wire);
            prop_assert_eq!(Conference::try_from(wire).ok().map(v1::Conference::from), named);
        }
        if let Ok(wire) = v1::Kind::try_from(number) {
            let named = (wire != v1::Kind::Unspecified).then_some(wire);
            prop_assert_eq!(Kind::try_from(wire).ok().map(v1::Kind::from), named);
        }
    }

    #[test]
    fn a_service_comes_back(
        service in select(vec![
            Service::Userd,
            Service::Messagesd,
            Service::Chatd,
            Service::Packetd,
        ]),
    ) {
        prop_assert_eq!(Service::try_from(v1::Service::from(service)).ok(), Some(service));
    }

    #[test]
    fn only_an_unspecified_service_is_refused(number in -1i32..16) {
        if let Ok(wire) = v1::Service::try_from(number) {
            let named = (wire != v1::Service::Unspecified).then_some(wire);
            prop_assert_eq!(Service::try_from(wire).ok().map(v1::Service::from), named);
        }
    }

    #[test]
    fn a_terminal_comes_back(terminal in terminal()) {
        prop_assert_eq!(Terminal::try_from(v1::Terminal::from(terminal)).ok(), Some(terminal));
    }

    #[test]
    fn any_terminal_parses_or_is_refused(
        (mode, echo, line_ending, charset) in (-1i32..6, -1i32..6, -1i32..6, -1i32..6),
        (input, output) in any::<(u64, u64)>(),
    ) {
        let wire = v1::Terminal { mode, echo, line_ending, charset, input, output };
        let named = (1..=2).contains(&mode)
            && (1..=3).contains(&echo)
            && (1..=3).contains(&line_ending)
            && (1..=2).contains(&charset);
        let back = Terminal::try_from(wire).ok().map(v1::Terminal::from);
        prop_assert_eq!(back, named.then_some(wire));
    }
}
