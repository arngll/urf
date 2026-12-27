// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use proptest::sample::select;
use station_api::v1;

use super::heard::{self, Entry};
use super::lookup::Service;
use super::{packetd_client, started};
use crate::station::wire::Client;
use crate::{port, station};

fn mode() -> impl Strategy<Value = heard::Mode> {
    select(vec![
        heard::Mode::Connected,
        heard::Mode::Heard,
        heard::Mode::Packet,
        heard::Mode::Monitor,
    ])
}

fn entry() -> impl Strategy<Value = Entry> {
    let port = "[A-Za-z0-9_-]{1,32}".prop_map(|name| name.parse::<port::Name>().unwrap());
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
    fn the_packetd_client_of_the_station_comes_back(
        descriptor in proptest::option::of(proptest::collection::vec(any::<u8>(), 1..=64)),
    ) {
        let client = descriptor.map(|descriptor| Client::new(descriptor.into()).unwrap());
        let reply = packetd_client::reply(client.clone());
        prop_assert_eq!(packetd_client::read(reply).ok(), Some(client));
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
}
