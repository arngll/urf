// SPDX-License-Identifier: ISC

use urf::types::geo::Position;

use super::{CourseSpeed, Station, Symbol};

#[test]
fn a_station_record_from_the_wire_is_a_station() {
    let record = aprs_api::StationRecord {
        id: "W1AW-9".into(),
        position: Some(aprs_api::Position { lat: 42.0, lon: -72.0, ambiguity: 1 }),
        symbol: Some(aprs_api::Symbol { table: u32::from(b'/'), code: u32::from(b'#') }),
        course_speed: Some(aprs_api::CourseSpeed { course: 90, speed: 12.5 }),
        altitude: Some(120.0),
        last_comment: "hi".into(),
        status: "ok".into(),
        last_heard: 1_800_000_000,
        packet_count: 3,
        last_port: "vhf0".into(),
        history: vec![
            aprs_api::Fix {
                at: 1_799_999_000,
                position: Some(aprs_api::Position { lat: 41.0, lon: -71.0, ambiguity: 0 }),
            },
            aprs_api::Fix { at: 1_799_999_500, position: None },
        ],
    };
    assert_eq!(
        Station::from(record),
        Station {
            id: "W1AW-9".into(),
            pos: Some(Position { lat: 42.0, lon: -72.0, ambiguity: 1 }),
            symbol: Some(Symbol::new(b'/', b'#')),
            course_speed: Some(CourseSpeed { course: 90, speed: 12.5 }),
            altitude: Some(120.0),
            last_comment: "hi".into(),
            status: "ok".into(),
            last_heard: 1_800_000_000,
            packet_count: 3,
            last_port: "vhf0".into(),
            position_history: [(1_799_999_000, Position::new(41.0, -71.0))].into(),
        }
    );
}
