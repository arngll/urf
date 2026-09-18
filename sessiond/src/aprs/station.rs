// SPDX-License-Identifier: MIT

//! APRS station database with LRU eviction and aging.

use std::collections::{HashMap, VecDeque};

use crate::aprs::types::{CourseSpeed, Payload, Position, Symbol};

/// Maximum number of stations tracked.
const MAX_STATIONS: usize = 5000;

/// Station aging timeout in seconds (12 hours).
const STATION_AGE_SECS: u64 = 12 * 3600;

/// Maximum position history entries per station.
const MAX_POSITION_HISTORY: usize = 50;

/// A tracked APRS station.
#[derive(Debug, Clone)]
pub struct Station {
    pub call: String,
    pub pos: Option<Position>,
    pub symbol: Option<Symbol>,
    pub course_speed: Option<CourseSpeed>,
    pub altitude: Option<f64>,
    pub last_comment: String,
    pub status: String,
    pub last_heard: u64,
    pub packet_count: u32,
    pub last_port: String,
    /// Position history: (timestamp, position) pairs, newest last.
    pub position_history: VecDeque<(u64, Position)>,
}

impl Station {
    fn new(call: &str, now: u64) -> Self {
        Self {
            call: call.to_string(),
            pos: None,
            symbol: None,
            course_speed: None,
            altitude: None,
            last_comment: String::new(),
            status: String::new(),
            last_heard: now,
            packet_count: 0,
            last_port: String::new(),
            position_history: VecDeque::new(),
        }
    }
}

/// Station database with LRU eviction.
pub struct StationDb {
    stations: HashMap<String, Station>,
    max_stations: usize,
    age_secs: u64,
}

impl StationDb {
    pub fn new() -> Self {
        Self { stations: HashMap::new(), max_stations: MAX_STATIONS, age_secs: STATION_AGE_SECS }
    }

    pub fn with_limits(max_stations: usize, age_secs: u64) -> Self {
        Self { stations: HashMap::new(), max_stations, age_secs }
    }

    /// Process a received APRS packet, updating or creating the station entry.
    ///
    /// When port is 0 (IS) and the station was previously heard on RF
    /// (last_port > 0), the RF port and timestamp are preserved so that
    /// gating decisions remain correct.
    pub fn process_packet(&mut self, call: &str, payload: &Payload, port: &str, now: u64) {
        let station =
            self.stations.entry(call.to_string()).or_insert_with(|| Station::new(call, now));

        // Don't overwrite RF heard data with IS data
        if port.is_empty() && !station.last_port.is_empty() {
            station.packet_count += 1;
            // Still update payload data (position, etc.) but preserve port and timestamp
        } else {
            station.last_heard = now;
            station.packet_count += 1;
            station.last_port = port.to_owned();
        }

        // Helper to record position in history
        let record_pos = |st: &mut Station, p: &Position, ts: u64| {
            st.position_history.push_back((ts, p.clone()));
            if st.position_history.len() > MAX_POSITION_HISTORY {
                st.position_history.pop_front();
            }
        };

        match payload {
            Payload::Position { pos, symbol, course_speed, comment, .. } => {
                record_pos(station, pos, now);
                station.pos = Some(pos.clone());
                station.symbol = Some(*symbol);
                station.course_speed = course_speed.clone();
                station.last_comment = comment.clone();
            }
            Payload::CompressedPosition {
                pos, symbol, course_speed, altitude, comment, ..
            } => {
                record_pos(station, pos, now);
                station.pos = Some(pos.clone());
                station.symbol = Some(*symbol);
                station.course_speed = course_speed.clone();
                station.altitude = *altitude;
                station.last_comment = comment.clone();
            }
            Payload::MicE { pos, symbol, course_speed, status } => {
                record_pos(station, pos, now);
                station.pos = Some(pos.clone());
                station.symbol = Some(*symbol);
                station.course_speed = Some(course_speed.clone());
                station.status = status.clone();
            }
            Payload::Object { pos, symbol, comment, .. } => {
                record_pos(station, pos, now);
                station.pos = Some(pos.clone());
                station.symbol = Some(*symbol);
                station.last_comment = comment.clone();
            }
            Payload::Item { pos, symbol, comment, .. } => {
                record_pos(station, pos, now);
                station.pos = Some(pos.clone());
                station.symbol = Some(*symbol);
                station.last_comment = comment.clone();
            }
            Payload::Status { text } => {
                station.status = text.clone();
            }
            Payload::Message { .. }
            | Payload::MessageAck { .. }
            | Payload::MessageRej { .. }
            | Payload::Weather { .. }
            | Payload::Telemetry { .. }
            | Payload::Query { .. }
            | Payload::ThirdParty { .. }
            | Payload::UserDefined { .. } => {}
        }

        // Evict oldest if over capacity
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

    /// Return all stations sorted by last_heard (newest first).
    pub fn all_stations(&self) -> Vec<&Station> {
        let mut stations: Vec<_> = self.stations.values().collect();
        stations.sort_by_key(|s| std::cmp::Reverse(s.last_heard));
        stations
    }

    /// Evict the single oldest station.
    fn evict_oldest(&mut self) {
        if let Some(oldest) =
            self.stations.iter().min_by_key(|(_, st)| st.last_heard).map(|(k, _)| k.clone())
        {
            self.stations.remove(&oldest);
        }
    }
}

impl Default for StationDb {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aprs::types::{Position, Symbol};

    fn pos_payload(lat: f64, lon: f64) -> Payload {
        Payload::Position {
            pos: Position::new(lat, lon),
            symbol: Symbol::new(b'/', b'k'),
            course_speed: None,
            phg: None,
            comment: "test".to_string(),
            messaging: false,
        }
    }

    #[test]
    fn test_add_station() {
        let mut db = StationDb::new();
        db.process_packet("W1AW", &pos_payload(41.71, -72.73), "vhf0", 1000);
        assert_eq!(db.count(), 1);
        let st = db.get("W1AW").unwrap();
        assert_eq!(st.packet_count, 1);
        assert!(st.pos.is_some());
    }

    #[test]
    fn test_update_station() {
        let mut db = StationDb::new();
        db.process_packet("W1AW", &pos_payload(41.71, -72.73), "vhf0", 1000);
        db.process_packet("W1AW", &pos_payload(41.72, -72.74), "vhf0", 2000);
        assert_eq!(db.count(), 1);
        let st = db.get("W1AW").unwrap();
        assert_eq!(st.packet_count, 2);
        assert_eq!(st.last_heard, 2000);
        assert!((st.pos.as_ref().unwrap().lat - 41.72).abs() < 0.001);
    }

    #[test]
    fn test_eviction() {
        let mut db = StationDb::with_limits(3, STATION_AGE_SECS);
        db.process_packet("A", &pos_payload(1.0, 1.0), "vhf0", 100);
        db.process_packet("B", &pos_payload(2.0, 2.0), "vhf0", 200);
        db.process_packet("C", &pos_payload(3.0, 3.0), "vhf0", 300);
        db.process_packet("D", &pos_payload(4.0, 4.0), "vhf0", 400);
        // Over limit, oldest (A at t=100) should be evicted
        assert_eq!(db.count(), 3);
        assert!(db.get("A").is_none());
        assert!(db.get("D").is_some());
    }

    #[test]
    fn test_aging() {
        let mut db = StationDb::with_limits(100, 60);
        db.process_packet("OLD", &pos_payload(1.0, 1.0), "vhf0", 100);
        db.process_packet("NEW", &pos_payload(2.0, 2.0), "vhf0", 200);
        db.age_stations(161); // OLD is 61s old (> 60s), NEW is not
        assert_eq!(db.count(), 1);
        assert!(db.get("OLD").is_none());
        assert!(db.get("NEW").is_some());
    }

    #[test]
    fn test_status_update() {
        let mut db = StationDb::new();
        let status = Payload::Status { text: "Online".to_string() };
        db.process_packet("W1AW", &status, "vhf0", 1000);
        let st = db.get("W1AW").unwrap();
        assert_eq!(st.status, "Online");
    }

    #[test]
    fn test_mic_e_update() {
        let mut db = StationDb::new();
        let mic_e = Payload::MicE {
            pos: Position::new(42.0, -72.0),
            symbol: Symbol::new(b'/', b'>'),
            course_speed: CourseSpeed { course: 180, speed: 45.0 },
            status: "En Route".to_string(),
        };
        db.process_packet("W1AW", &mic_e, "vhf0", 1000);
        let st = db.get("W1AW").unwrap();
        assert!(st.course_speed.is_some());
        assert_eq!(st.status, "En Route");
    }

    #[test]
    fn test_iter() {
        let mut db = StationDb::new();
        db.process_packet("A", &pos_payload(1.0, 1.0), "vhf0", 100);
        db.process_packet("B", &pos_payload(2.0, 2.0), "vhf0", 200);
        let calls: Vec<&str> = db.iter().map(|s| s.call.as_str()).collect();
        assert_eq!(calls.len(), 2);
    }

    #[test]
    fn test_default() {
        let db = StationDb::default();
        assert_eq!(db.count(), 0);
        assert_eq!(db.max_stations, MAX_STATIONS);
    }

    #[test]
    fn test_position_history() {
        let mut db = StationDb::new();
        db.process_packet("W1AW", &pos_payload(41.71, -72.73), "vhf0", 1000);
        db.process_packet("W1AW", &pos_payload(41.72, -72.74), "vhf0", 2000);
        db.process_packet("W1AW", &pos_payload(41.73, -72.75), "vhf0", 3000);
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
                "vhf0",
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
        let mut db = StationDb::new();
        db.process_packet("OLD", &pos_payload(1.0, 1.0), "vhf0", 100);
        db.process_packet("MID", &pos_payload(2.0, 2.0), "vhf0", 200);
        db.process_packet("NEW", &pos_payload(3.0, 3.0), "vhf0", 300);
        let all = db.all_stations();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].call, "NEW");
        assert_eq!(all[1].call, "MID");
        assert_eq!(all[2].call, "OLD");
    }
}
