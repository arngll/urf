// SPDX-License-Identifier: ISC

//! The database of APRS stations that have been heard.  A station that has
//! not been heard for some time is removed, and when the database is full
//! the station heard least recently is evicted.

use std::collections::HashMap;

use aprsd_client::Station;
use urf::geo::Position;

use crate::types::{Extension, Located, Payload};
use urf::port;

/// Station aging timeout in seconds (12 hours).
pub const STATION_AGE_SECS: u64 = 12 * 3600;

/// Maximum position history entries per station.
const MAX_POSITION_HISTORY: usize = 50;

/// Station database.
pub struct StationDb {
    stations: HashMap<String, Station>,
    max_stations: usize,
    age_secs: u64,
}

impl StationDb {
    pub fn with_limits(max_stations: usize, age_secs: u64) -> Self {
        Self { stations: HashMap::new(), max_stations, age_secs }
    }

    /// Process a received APRS packet, updating or creating the station entry.
    ///
    /// `port` is `None` for a packet from APRS-IS.  If the station was
    /// previously heard on RF, such a packet leaves its RF port and timestamp
    /// unchanged, so that gating decisions remain correct.
    pub fn process_packet(
        &mut self,
        call: &str,
        payload: &Payload,
        port: Option<&port::Name>,
        now: u64,
    ) {
        let station =
            self.stations.entry(call.to_string()).or_insert_with(|| Station::new(call, now));

        if port.is_none() && station.last_port.is_some() {
            station.packet_count += 1;
            // The payload data (position, etc.) is still updated below.
        } else {
            station.last_heard = now;
            station.packet_count += 1;
            station.last_port = port.cloned();
        }

        let record_pos = |st: &mut Station, p: &Position, ts: u64| {
            st.position_history.push_back((ts, *p));
            if st.position_history.len() > MAX_POSITION_HISTORY {
                st.position_history.pop_front();
            }
        };

        match payload {
            Payload::Position(Located {
                pos, symbol, course_speed, extension, comment, ..
            }) => {
                record_pos(station, pos, now);
                station.pos = Some(*pos);
                station.symbol = Some(*symbol);
                station.course_speed = course_speed.clone();
                if let Some(Extension::Altitude(altitude)) = extension {
                    station.altitude = Some(*altitude);
                }
                station.last_comment = comment.clone();
            }
            Payload::Status { text } => {
                station.status = text.clone();
            }
            Payload::Object(_)
            | Payload::Item(_)
            | Payload::Message { .. }
            | Payload::MessageAck { .. }
            | Payload::MessageRej { .. }
            | Payload::Weather { .. }
            | Payload::Telemetry { .. }
            | Payload::Query { .. }
            | Payload::ThirdParty { .. }
            | Payload::UserDefined { .. } => {}
        }

        if self.stations.len() > self.max_stations {
            self.evict_oldest();
        }
    }

    /// Remove stations older than the age threshold.
    pub fn age_stations(&mut self, now: u64) {
        self.stations.retain(|_, st| now.saturating_sub(st.last_heard) < self.age_secs);
    }

    /// Get a station by callsign.
    pub fn get(&self, call: &str) -> Option<&Station> {
        self.stations.get(call)
    }

    /// Number of tracked stations.
    pub fn count(&self) -> usize {
        self.stations.len()
    }

    /// Iterate over all stations.
    pub fn iter(&self) -> impl Iterator<Item = &Station> {
        self.stations.values()
    }

    pub fn heard_on_rf(&self, now: u64, within: u64) -> impl Iterator<Item = &Station> {
        self.stations.values().filter(move |station| {
            station.last_port.is_some() && now.saturating_sub(station.last_heard) < within
        })
    }

    /// Return all stations sorted by last_heard (newest first).
    pub fn all_stations(&self) -> Vec<&Station> {
        let mut stations: Vec<_> = self.stations.values().collect();
        stations.sort_by_key(|s| std::cmp::Reverse(s.last_heard));
        stations
    }

    /// Evict the station heard least recently.
    fn evict_oldest(&mut self) {
        if let Some(oldest) =
            self.stations.iter().min_by_key(|(_, st)| st.last_heard).map(|(k, _)| k.clone())
        {
            self.stations.remove(&oldest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> StationDb {
        StationDb::with_limits(5000, STATION_AGE_SECS)
    }
    use aprsd_client::{Course, CourseSpeed, Symbol};
    use urf::geo::Position;

    fn pos_payload(lat: f64, lon: f64) -> Payload {
        Payload::Position(Located {
            pos: Position::new(lat, lon),
            symbol: Symbol::try_from(*b"/k").unwrap(),
            course_speed: None,
            extension: None,
            comment: "test".into(),
            messaging: false,
        })
    }

    fn vhf0() -> urf::port::Name {
        "vhf0".parse().unwrap()
    }

    #[test]
    fn a_station_heard_on_rf_keeps_its_port_and_time_when_heard_over_aprs_is() {
        let mut db = db();
        db.process_packet("W1AW", &pos_payload(41.71, -72.73), Some(&vhf0()), 1000);
        db.process_packet("W1AW", &pos_payload(41.72, -72.74), None, 2000);
        let st = db.get("W1AW").unwrap();
        assert_eq!((st.last_port.clone(), st.last_heard, st.packet_count), (Some(vhf0()), 1000, 2));
        db.process_packet("W2XX", &pos_payload(41.71, -72.73), None, 3000);
        assert_eq!(db.get("W2XX").unwrap().last_port, None);
    }

    #[test]
    fn test_add_station() {
        let mut db = db();
        db.process_packet("W1AW", &pos_payload(41.71, -72.73), Some(&vhf0()), 1000);
        assert_eq!(db.count(), 1);
        let st = db.get("W1AW").unwrap();
        assert_eq!(st.packet_count, 1);
        assert!(st.pos.is_some());
    }

    #[test]
    fn an_object_or_item_leaves_the_position_of_its_sender_alone() {
        let mut db = db();
        db.process_packet("W1AW", &pos_payload(41.71, -72.73), Some(&vhf0()), 1000);
        let object = crate::types::Object {
            name: crate::types::ObjectName::parse("LEMFEST").unwrap(),
            state: crate::types::ObjState::Live,
            pos: Position::new(47.6, -122.3),
            symbol: Symbol::try_from(*b"/E").unwrap(),
            comment: "Hamfest".into(),
        };
        db.process_packet("W1AW", &Payload::Object(object.clone()), Some(&vhf0()), 1001);
        db.process_packet("W1AW", &Payload::Item(object), Some(&vhf0()), 1002);
        let mut expected = Station::new("W1AW", 1002);
        expected.pos = Some(Position::new(41.71, -72.73));
        expected.symbol = Some(Symbol::try_from(*b"/k").unwrap());
        expected.last_comment = "test".into();
        expected.packet_count = 3;
        expected.last_port = Some(vhf0());
        expected.position_history.push_back((1000, Position::new(41.71, -72.73)));
        assert_eq!(db.get("W1AW"), Some(&expected));
    }

    #[test]
    fn test_update_station() {
        let mut db = db();
        db.process_packet("W1AW", &pos_payload(41.71, -72.73), Some(&vhf0()), 1000);
        db.process_packet("W1AW", &pos_payload(41.72, -72.74), Some(&vhf0()), 2000);
        assert_eq!(db.count(), 1);
        let st = db.get("W1AW").unwrap();
        assert_eq!(st.packet_count, 2);
        assert_eq!(st.last_heard, 2000);
        assert!((st.pos.as_ref().unwrap().lat - 41.72).abs() < 0.001);
    }

    #[test]
    fn test_eviction() {
        let mut db = StationDb::with_limits(3, STATION_AGE_SECS);
        db.process_packet("A", &pos_payload(1.0, 1.0), Some(&vhf0()), 100);
        db.process_packet("B", &pos_payload(2.0, 2.0), Some(&vhf0()), 200);
        db.process_packet("C", &pos_payload(3.0, 3.0), Some(&vhf0()), 300);
        db.process_packet("D", &pos_payload(4.0, 4.0), Some(&vhf0()), 400);
        // Over limit, oldest (A at t=100) should be evicted
        assert_eq!(db.count(), 3);
        assert!(db.get("A").is_none());
        assert!(db.get("D").is_some());
    }

    #[test]
    fn test_aging() {
        let mut db = StationDb::with_limits(100, 60);
        db.process_packet("OLD", &pos_payload(1.0, 1.0), Some(&vhf0()), 100);
        db.process_packet("NEW", &pos_payload(2.0, 2.0), Some(&vhf0()), 200);
        db.age_stations(161); // OLD is 61s old (> 60s), NEW is not
        assert_eq!(db.count(), 1);
        assert!(db.get("OLD").is_none());
        assert!(db.get("NEW").is_some());
    }

    #[test]
    fn test_status_update() {
        let mut db = db();
        let status = Payload::Status { text: "Online".into() };
        db.process_packet("W1AW", &status, Some(&vhf0()), 1000);
        let st = db.get("W1AW").unwrap();
        assert_eq!(st.status, "Online");
    }

    #[test]
    fn a_stations_status_and_comment_are_the_octets_that_were_sent() {
        let mut db = db();
        for info in [&b">caf\xE9 "[..], b"!4903.50N/07201.75W-Tr\xE8s bien"] {
            let payload = crate::parse::parse_aprs_payload(b"APRS", info).unwrap();
            db.process_packet("W1AW", &payload, Some(&vhf0()), 1000);
        }
        let st = db.get("W1AW").unwrap();
        assert_eq!(
            (&st.status[..], &st.last_comment[..]),
            (&b"caf\xE9 "[..], &b"Tr\xE8s bien"[..])
        );
    }

    #[test]
    fn test_mic_e_update() {
        let mut db = db();
        let mic_e = Payload::Position(Located {
            pos: Position::new(42.0, -72.0),
            symbol: Symbol::try_from(*b"/>").unwrap(),
            course_speed: Some(CourseSpeed { course: Course::try_from(180).unwrap(), speed: 45.0 }),
            extension: None,
            comment: "En Route".into(),
            messaging: false,
        });
        db.process_packet("W1AW", &mic_e, Some(&vhf0()), 1000);
        let st = db.get("W1AW").unwrap();
        assert!(st.course_speed.is_some());
        assert_eq!(st.last_comment, "En Route");
    }

    #[test]
    fn test_iter() {
        let mut db = db();
        db.process_packet("A", &pos_payload(1.0, 1.0), Some(&vhf0()), 100);
        db.process_packet("B", &pos_payload(2.0, 2.0), Some(&vhf0()), 200);
        let calls: Vec<&str> = db.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(calls.len(), 2);
    }

    #[test]
    fn test_position_history() {
        let mut db = db();
        db.process_packet("W1AW", &pos_payload(41.71, -72.73), Some(&vhf0()), 1000);
        db.process_packet("W1AW", &pos_payload(41.72, -72.74), Some(&vhf0()), 2000);
        db.process_packet("W1AW", &pos_payload(41.73, -72.75), Some(&vhf0()), 3000);
        let st = db.get("W1AW").unwrap();
        assert_eq!(st.position_history.len(), 3);
        // Oldest first
        assert_eq!(st.position_history[0].0, 1000);
        assert_eq!(st.position_history[2].0, 3000);
    }

    #[test]
    fn test_position_history_max() {
        let mut db = StationDb::with_limits(100, STATION_AGE_SECS);
        for i in 0..60 {
            db.process_packet(
                "W1AW",
                &pos_payload(41.0 + i as f64 * 0.01, -72.0),
                Some(&vhf0()),
                1000 + i,
            );
        }
        let st = db.get("W1AW").unwrap();
        assert_eq!(st.position_history.len(), MAX_POSITION_HISTORY);
        // Should have dropped the oldest entries
        assert_eq!(st.position_history[0].0, 1010);
    }

    #[test]
    fn test_all_stations_sorted() {
        let mut db = db();
        db.process_packet("OLD", &pos_payload(1.0, 1.0), Some(&vhf0()), 100);
        db.process_packet("MID", &pos_payload(2.0, 2.0), Some(&vhf0()), 200);
        db.process_packet("NEW", &pos_payload(3.0, 3.0), Some(&vhf0()), 300);
        let all = db.all_stations();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].id, "NEW");
        assert_eq!(all[1].id, "MID");
        assert_eq!(all[2].id, "OLD");
    }
}
