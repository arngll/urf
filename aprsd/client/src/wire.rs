// SPDX-License-Identifier: ISC

use aprs_api as pb;

use super::{Course, CourseSpeed, Fault, Station, Symbol, Unreadable};
use urf::geo::{Ambiguity, Position};

impl From<&Station> for pb::StationRecord {
    fn from(st: &Station) -> Self {
        Self {
            id: st.id.clone(),
            position: st.pos.as_ref().map(to_wire),
            symbol: st
                .symbol
                .map(|s| pb::Symbol { table: u32::from(s.table()), code: u32::from(s.code()) }),
            course_speed: st.course_speed.as_ref().map(|cs| pb::CourseSpeed {
                course: u32::from(cs.course.degrees()),
                speed: cs.speed,
            }),
            altitude: st.altitude,
            last_comment: st.last_comment.to_vec(),
            status: st.status.to_vec(),
            last_heard: st.last_heard,
            packet_count: st.packet_count,
            last_port: st.last_port.as_ref().map(ToString::to_string).unwrap_or_default(),
            history: st
                .position_history
                .iter()
                .map(|(at, p)| pb::Fix { at: *at, position: Some(to_wire(p)) })
                .collect(),
        }
    }
}

fn port(name: &str) -> Result<Option<urf::port::Name>, Fault> {
    if name.is_empty() {
        return Ok(None);
    }
    name.parse::<urf::port::Name>().map(Some).map_err(|_| Fault::Port)
}

fn to_wire(p: &Position) -> pb::Position {
    pb::Position { lat: p.lat, lon: p.lon, ambiguity: u32::from(p.ambiguity.digits()) }
}

fn from_wire(p: pb::Position) -> Result<Position, Fault> {
    let ambiguity = Ambiguity::try_from(p.ambiguity)?;
    Ok(Position { lat: p.lat, lon: p.lon, ambiguity })
}

fn symbol_from_wire(s: pb::Symbol) -> Result<Symbol, Fault> {
    let table = u8::try_from(s.table).map_err(|_| Fault::SymbolTable(s.table))?;
    let code = u8::try_from(s.code).map_err(|_| Fault::SymbolCode(s.code))?;
    Symbol::try_from([table, code])
}

fn course_speed_from_wire(cs: pb::CourseSpeed) -> Result<CourseSpeed, Fault> {
    Ok(CourseSpeed { course: Course::try_from(cs.course)?, speed: cs.speed })
}

fn fix_from_wire(fix: pb::Fix) -> Option<Result<(u64, Position), Fault>> {
    fix.position.map(|p| from_wire(p).map(|p| (fix.at, p)))
}

impl TryFrom<pb::StationRecord> for Station {
    type Error = Unreadable;

    fn try_from(r: pb::StationRecord) -> Result<Self, Unreadable> {
        let unreadable = |fault| Unreadable { id: r.id.clone(), fault };
        let pos = r.position.map(from_wire).transpose().map_err(unreadable)?;
        let symbol = r.symbol.map(symbol_from_wire).transpose().map_err(unreadable)?;
        let course_speed =
            r.course_speed.map(course_speed_from_wire).transpose().map_err(unreadable)?;
        let position_history = r
            .history
            .into_iter()
            .filter_map(fix_from_wire)
            .collect::<Result<_, _>>()
            .map_err(unreadable)?;
        let last_port = port(&r.last_port).map_err(unreadable)?;
        Ok(Self {
            id: r.id,
            pos,
            symbol,
            course_speed,
            altitude: r.altitude,
            last_comment: r.last_comment.into(),
            status: r.status.into(),
            last_heard: r.last_heard,
            packet_count: r.packet_count,
            last_port,
            position_history,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::geo::TooAmbiguous;

    #[test]
    fn a_station_is_the_record_the_daemon_serves() {
        let st = Station {
            id: "W1AW-9".into(),
            pos: Some(Position {
                lat: 42.0,
                lon: -72.0,
                ambiguity: Ambiguity::try_from(1).unwrap(),
            }),
            symbol: Some(Symbol::try_from(*b"/#").unwrap()),
            course_speed: Some(CourseSpeed { course: Course::try_from(90).unwrap(), speed: 12.5 }),
            altitude: Some(120.0),
            last_comment: b"caf\xE9 ".into(),
            status: b"Tr\xE8s bien".into(),
            last_heard: 1_800_000_000,
            packet_count: 3,
            last_port: Some(vhf0()),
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
                last_comment: b"caf\xE9 ".into(),
                status: b"Tr\xE8s bien".into(),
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
            last_comment: b"caf\xE9 ".into(),
            status: b"Tr\xE8s bien".into(),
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
            pos: Some(Position {
                lat: 42.0,
                lon: -72.0,
                ambiguity: Ambiguity::try_from(1).unwrap(),
            }),
            symbol: Some(Symbol::try_from(*b"/#").unwrap()),
            course_speed: Some(CourseSpeed { course: Course::try_from(90).unwrap(), speed: 12.5 }),
            altitude: Some(120.0),
            last_comment: b"caf\xE9 ".into(),
            status: b"Tr\xE8s bien".into(),
            last_heard: 1_800_000_000,
            packet_count: 3,
            last_port: Some(vhf0()),
            position_history: [(1_799_999_000, Position::new(41.0, -71.0))].into(),
        }
    }

    fn vhf0() -> urf::port::Name {
        "vhf0".parse().unwrap()
    }

    #[test]
    fn a_station_record_from_the_wire_is_a_station() {
        assert_eq!(Station::try_from(record()), Ok(station()));
    }

    #[test]
    fn a_station_heard_over_aprs_is_has_no_port_on_the_wire_or_off_it() {
        let over_is = aprs_api::StationRecord { last_port: String::new(), ..record() };
        assert_eq!(
            Station::try_from(over_is.clone()),
            Ok(Station { last_port: None, ..station() })
        );
        let sent = aprs_api::StationRecord::from(&Station { last_port: None, ..station() });
        assert_eq!(sent.last_port, "");
    }

    #[test]
    fn a_record_whose_port_is_no_port_name_does_not_parse() {
        let r = aprs_api::StationRecord { last_port: "v f".into(), ..record() };
        assert_eq!(Station::try_from(r), unreadable(Fault::Port));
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
    fn a_record_whose_symbol_table_is_not_a_table_or_overlay_does_not_parse() {
        let r = aprs_api::StationRecord {
            symbol: Some(aprs_api::Symbol { table: u32::from(b'a'), code: u32::from(b'#') }),
            ..record()
        };
        assert_eq!(Station::try_from(r), unreadable(Fault::SymbolTable(97)));
    }

    #[test]
    fn a_record_whose_symbol_code_is_not_printable_does_not_parse() {
        let r = aprs_api::StationRecord {
            symbol: Some(aprs_api::Symbol { table: u32::from(b'/'), code: u32::from(b' ') }),
            ..record()
        };
        assert_eq!(Station::try_from(r), unreadable(Fault::SymbolCode(32)));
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
    fn a_record_whose_course_is_over_360_does_not_parse() {
        let r = aprs_api::StationRecord {
            course_speed: Some(aprs_api::CourseSpeed { course: 361, speed: 12.5 }),
            ..record()
        };
        assert_eq!(Station::try_from(r), unreadable(Fault::Course(361)));
    }

    #[test]
    fn a_record_whose_ambiguity_is_over_4_does_not_parse() {
        let r = aprs_api::StationRecord {
            position: Some(aprs_api::Position { lat: 42.0, lon: -72.0, ambiguity: 5 }),
            ..record()
        };
        assert_eq!(Station::try_from(r), unreadable(Fault::Ambiguity(TooAmbiguous(5))));
    }

    #[test]
    fn a_record_whose_history_has_an_ambiguity_over_4_does_not_parse() {
        let r = aprs_api::StationRecord {
            history: vec![aprs_api::Fix {
                at: 1_799_999_000,
                position: Some(aprs_api::Position { lat: 41.0, lon: -71.0, ambiguity: 5 }),
            }],
            ..record()
        };
        assert_eq!(Station::try_from(r), unreadable(Fault::Ambiguity(TooAmbiguous(5))));
    }

    #[test]
    fn an_unreadable_record_names_the_station_and_the_field() {
        let e = Unreadable { id: "W1AW-9".into(), fault: Fault::SymbolTable(256) };
        assert_eq!(e.to_string(), "station W1AW-9: symbol table 256 is not /, \\, 0-9 or A-Z");
        let e = Unreadable { id: "W1AW-9".into(), fault: Fault::SymbolCode(300) };
        assert_eq!(e.to_string(), "station W1AW-9: symbol code 300 is not printable ASCII");
        let e = Unreadable { id: "W1AW-9".into(), fault: Fault::Course(361) };
        assert_eq!(e.to_string(), "station W1AW-9: course 361 is over 360");
        let e = Unreadable { id: "W1AW-9".into(), fault: Fault::Ambiguity(TooAmbiguous(5)) };
        assert_eq!(e.to_string(), "station W1AW-9: position ambiguity 5 is over 4");
    }
}
