// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use proptest::sample::select;
use station_api::v1;

use super::heard::{self, Entry};
use super::lookup::Service;
use super::started;
use super::tty::{self, Delivered, Terminal, Written};
use crate::{port, station};
use urf_term::{Applied, Charset, EchoPolicy, LineEnding, Mode};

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

fn mode() -> impl Strategy<Value = heard::Mode> {
    select(vec![
        heard::Mode::Connected,
        heard::Mode::Heard,
        heard::Mode::Packet,
        heard::Mode::Monitor,
    ])
}

fn entry() -> impl Strategy<Value = Entry> {
    let port = "[A-Za-z0-9_-]{1,32}".prop_map(|name| port::Name::parse(&name).unwrap());
    let last_heard = (0i64..253_402_207_200, 0i32..1_000_000_000)
        .prop_map(|(seconds, nanos)| jiff::Timestamp::new(seconds, nanos).unwrap());
    (
        any::<station::Id>(),
        proptest::option::of(port),
        any::<u32>(),
        last_heard,
        mode(),
        proptest::collection::vec(any::<station::Id>(), 0..4),
        any::<Option<String>>(),
        any::<Option<String>>(),
    )
        .prop_map(|(id, port, count, last_heard, mode, digis, frequency, locator)| Entry {
            id,
            port,
            count,
            last_heard,
            mode,
            digis,
            frequency,
            locator,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_service_comes_back(
        service in select(vec![
            Service::Userd,
            Service::Messagesd,
            Service::Chatd,
            Service::Packetd,
            Service::Webd,
            Service::TtyLink,
            Service::Heard,
        ]),
    ) {
        prop_assert_eq!(Service::try_from(v1::Service::from(service)).ok(), Some(service));
    }

    #[test]
    fn the_answer_to_a_change_comes_back(read in any::<u64>(), partial_line in any::<u64>()) {
        let applied = Applied { read, partial_line };
        prop_assert_eq!(tty::read_applied(tty::applied(applied)), applied);
    }

    #[test]
    fn only_an_unspecified_service_is_refused(number in -1i32..16) {
        if let Ok(wire) = v1::Service::try_from(number) {
            let named = (wire != v1::Service::Unspecified).then_some(wire);
            prop_assert_eq!(Service::try_from(wire).ok().map(v1::Service::from), named);
        }
    }

    #[test]
    fn the_time_the_station_started_comes_back(
        seconds in 0i64..253_402_207_200,
        nanos in 0i32..1_000_000_000,
    ) {
        let at = jiff::Timestamp::new(seconds, nanos).unwrap();
        prop_assert_eq!(started::read(&started::reply(at)).ok(), Some(at));
    }

    #[test]
    fn a_mode_of_hearing_comes_back(mode in mode()) {
        prop_assert_eq!(heard::Mode::try_from(v1::HeardMode::from(mode)).ok(), Some(mode));
    }

    #[test]
    fn only_an_unspecified_mode_of_hearing_is_refused(number in -1i32..8) {
        if let Ok(wire) = v1::HeardMode::try_from(number) {
            let named = (wire != v1::HeardMode::Unspecified).then_some(wire);
            prop_assert_eq!(heard::Mode::try_from(wire).ok().map(v1::HeardMode::from), named);
        }
    }

    #[test]
    fn a_station_heard_comes_back(entry in entry()) {
        let wire = v1::HeardStation::from(entry.clone());
        prop_assert_eq!(Entry::try_from(wire).ok(), Some(entry));
    }

    #[test]
    fn any_station_heard_parses_or_is_refused(
        (id, port) in any::<(String, Option<String>)>(),
        time in proptest::option::of(any::<(i64, i32)>()),
        mode in -1i32..6,
        digis in any::<Vec<String>>(),
    ) {
        let last_heard =
            time.map(|(seconds, nanos)| prost_types::Timestamp { seconds, nanos });
        let station = v1::HeardStation {
            id,
            port,
            last_heard,
            mode,
            digis,
            ..v1::HeardStation::default()
        };
        if let Ok(entry) = Entry::try_from(station) {
            prop_assert_eq!(v1::HeardMode::from(entry.mode) as i32, mode);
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
