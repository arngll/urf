// SPDX-License-Identifier: ISC

use aprs_api as pb;

use super::{CourseSpeed, Station, Symbol};
use crate::types::geo::Position;

impl From<&Station> for pb::StationRecord {
    fn from(st: &Station) -> Self {
        Self {
            id: st.id.clone(),
            position: st.pos.as_ref().map(to_wire),
            symbol: st
                .symbol
                .map(|s| pb::Symbol { table: u32::from(s.table), code: u32::from(s.code) }),
            course_speed: st
                .course_speed
                .as_ref()
                .map(|cs| pb::CourseSpeed { course: u32::from(cs.course), speed: cs.speed }),
            altitude: st.altitude,
            last_comment: st.last_comment.clone(),
            status: st.status.clone(),
            last_heard: st.last_heard,
            packet_count: st.packet_count,
            last_port: st.last_port.clone(),
            history: st
                .position_history
                .iter()
                .map(|(at, p)| pb::Fix { at: *at, position: Some(to_wire(p)) })
                .collect(),
        }
    }
}

fn to_wire(p: &Position) -> pb::Position {
    pb::Position { lat: p.lat, lon: p.lon, ambiguity: u32::from(p.ambiguity) }
}

fn from_wire(p: pb::Position) -> Position {
    Position { lat: p.lat, lon: p.lon, ambiguity: u8::try_from(p.ambiguity).unwrap_or(u8::MAX) }
}

impl From<pb::StationRecord> for Station {
    fn from(r: pb::StationRecord) -> Self {
        Self {
            id: r.id,
            pos: r.position.map(from_wire),
            symbol: r.symbol.map(|s| Symbol {
                table: u8::try_from(s.table).unwrap_or(b'/'),
                code: u8::try_from(s.code).unwrap_or(b'/'),
            }),
            course_speed: r.course_speed.map(|cs| CourseSpeed {
                course: u16::try_from(cs.course).unwrap_or(0),
                speed: cs.speed,
            }),
            altitude: r.altitude,
            last_comment: r.last_comment,
            status: r.status,
            last_heard: r.last_heard,
            packet_count: r.packet_count,
            last_port: r.last_port,
            position_history: r
                .history
                .into_iter()
                .filter_map(|fix| fix.position.map(|p| (fix.at, from_wire(p))))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::aprs::{Fault, Unreadable};

    #[test]
    fn a_station_is_the_record_the_daemon_serves() {
        let st = Station {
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
        };
        assert_eq!(
            aprs_api::StationRecord::from(&st),
            aprs_api::StationRecord {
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
                history: vec![aprs_api::Fix {
                    at: 1_799_999_000,
                    position: Some(aprs_api::Position { lat: 41.0, lon: -71.0, ambiguity: 0 }),
                }],
            }
        );
    }

    fn record() -> aprs_api::StationRecord {
        aprs_api::StationRecord {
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
        }
    }

    fn station() -> Station {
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
    }

    #[test]
    fn a_station_record_from_the_wire_is_a_station() {
        assert_eq!(Station::try_from(record()), Ok(station()));
    }

    fn unreadable(fault: Fault) -> Result<Station, Unreadable> {
        Err(Unreadable { id: "W1AW-9".into(), fault })
    }

    #[test]
    fn a_record_whose_symbol_table_is_not_a_byte_does_not_parse() {
        let r = aprs_api::StationRecord {
            symbol: Some(aprs_api::Symbol { table: 256, code: u32::from(b'#') }),
            ..record()
        };
        assert_eq!(Station::try_from(r), unreadable(Fault::SymbolTable(256)));
    }

    #[test]
    fn a_record_whose_symbol_code_is_not_a_byte_does_not_parse() {
        let r = aprs_api::StationRecord {
            symbol: Some(aprs_api::Symbol { table: u32::from(b'/'), code: 300 }),
            ..record()
        };
        assert_eq!(Station::try_from(r), unreadable(Fault::SymbolCode(300)));
    }

    #[test]
    fn a_record_whose_course_does_not_fit_does_not_parse() {
        let r = aprs_api::StationRecord {
            course_speed: Some(aprs_api::CourseSpeed { course: 65_536, speed: 12.5 }),
            ..record()
        };
        assert_eq!(Station::try_from(r), unreadable(Fault::Course(65_536)));
    }

    #[test]
    fn a_record_whose_ambiguity_does_not_fit_does_not_parse() {
        let r = aprs_api::StationRecord {
            position: Some(aprs_api::Position { lat: 42.0, lon: -72.0, ambiguity: 256 }),
            ..record()
        };
        assert_eq!(Station::try_from(r), unreadable(Fault::Ambiguity(256)));
    }

    #[test]
    fn a_record_whose_history_has_an_ambiguity_that_does_not_fit_does_not_parse() {
        let r = aprs_api::StationRecord {
            history: vec![aprs_api::Fix {
                at: 1_799_999_000,
                position: Some(aprs_api::Position { lat: 41.0, lon: -71.0, ambiguity: 300 }),
            }],
            ..record()
        };
        assert_eq!(Station::try_from(r), unreadable(Fault::Ambiguity(300)));
    }

    #[test]
    fn an_unreadable_record_names_the_station_and_the_field() {
        let e = Unreadable { id: "W1AW-9".into(), fault: Fault::SymbolTable(256) };
        assert_eq!(e.to_string(), "station W1AW-9: symbol table 256 is not a byte");
        let e = Unreadable { id: "W1AW-9".into(), fault: Fault::SymbolCode(300) };
        assert_eq!(e.to_string(), "station W1AW-9: symbol code 300 is not a byte");
        let e = Unreadable { id: "W1AW-9".into(), fault: Fault::Course(65_536) };
        assert_eq!(e.to_string(), "station W1AW-9: course 65536 is over 65535");
        let e = Unreadable { id: "W1AW-9".into(), fault: Fault::Ambiguity(256) };
        assert_eq!(e.to_string(), "station W1AW-9: position ambiguity 256 is over 255");
    }
}
