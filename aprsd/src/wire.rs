// SPDX-License-Identifier: ISC

//! A station record as the daemon serves it and as noded reads it.

use crate::pb;
use crate::station::Station;
use crate::types::{CourseSpeed, Position, Symbol};

impl From<&Station> for pb::StationRecord {
    fn from(st: &Station) -> Self {
        Self {
            id: st.id.clone(),
            position: st.pos.map(|p| pb::Position {
                lat: p.lat,
                lon: p.lon,
                ambiguity: u32::from(p.ambiguity),
            }),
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
                .map(|(at, p)| pb::Fix {
                    at: *at,
                    position: Some(pb::Position {
                        lat: p.lat,
                        lon: p.lon,
                        ambiguity: u32::from(p.ambiguity),
                    }),
                })
                .collect(),
        }
    }
}

fn position(p: pb::Position) -> Position {
    Position { lat: p.lat, lon: p.lon, ambiguity: u8::try_from(p.ambiguity).unwrap_or(u8::MAX) }
}

impl From<pb::StationRecord> for Station {
    fn from(r: pb::StationRecord) -> Self {
        Self {
            id: r.id,
            pos: r.position.map(position),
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
                .filter_map(|fix| fix.position.map(|p| (fix.at, position(p))))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
