// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use jiff::tz::TimeZone;

pub fn utc(at: Timestamp, layout: &str) -> String {
    at.to_zoned_datetime(TimeZone::UTC).strftime(layout).to_string()
}

pub fn shown(at: Timestamp) -> String {
    utc(at, "%Y-%m-%d %H:%M")
}

#[cfg(feature = "packet-api")]
pub fn timestamp(wire: &prost_types::Timestamp) -> Result<Timestamp, jiff::Error> {
    Timestamp::new(wire.seconds, wire.nanos)
}

#[cfg(feature = "packet-api")]
pub fn wire_timestamp(at: Timestamp) -> prost_types::Timestamp {
    prost_types::Timestamp { seconds: at.as_second(), nanos: at.subsec_nanosecond() }
}

/// Where the time of day comes from: the system, or a moment a test
/// chose.
#[derive(Clone)]
pub struct Clock(std::sync::Arc<dyn Fn() -> Timestamp + Send + Sync>);

impl Clock {
    pub fn system() -> Self {
        Self(std::sync::Arc::new(Timestamp::now))
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn fixed(at: Timestamp) -> Self {
        Self(std::sync::Arc::new(move || at))
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn following(at: std::sync::Arc<std::sync::Mutex<Timestamp>>) -> Self {
        Self(std::sync::Arc::new(move || *at.lock().unwrap()))
    }

    pub fn now(&self) -> Timestamp {
        (self.0)()
    }
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clock")
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wire_timestamp_is_a_moment_or_is_refused() {
        let wire = |seconds, nanos| prost_types::Timestamp { seconds, nanos };
        assert_eq!(timestamp(&wire(45296, 500)).unwrap(), Timestamp::new(45296, 500).unwrap());
        assert_eq!(
            timestamp(&wire(0, 1_000_000_000)).unwrap_err().to_string(),
            "parameter 'subsecond nanosecond' is not in the required range of -999999999..=999999999"
        );
        assert!(timestamp(&wire(i64::MAX, 0)).is_err());
        assert_eq!(wire_timestamp(Timestamp::new(45296, 500).unwrap()), wire(45296, 500));
    }

    #[test]
    fn a_moment_is_laid_out_in_utc() {
        let at = Timestamp::constant(1_700_000_000, 0);
        assert_eq!(utc(at, "%Y%m%d%H%M%S"), "20231114221320");
        assert_eq!(utc(at, "%d %b %Y %H:%M:%S UTC"), "14 Nov 2023 22:13:20 UTC");
        assert_eq!(shown(at), "2023-11-14 22:13");
    }

    #[test]
    fn a_fixed_clock_always_says_the_same_moment() {
        let at = Timestamp::constant(1_700_000_000, 0);
        let clock = Clock::fixed(at);
        assert_eq!((clock.now(), clock.clone().now()), (at, at));
    }

    #[test]
    fn a_clock_debugs_as_its_name() {
        assert_eq!(format!("{:?}", Clock::fixed(Timestamp::UNIX_EPOCH)), "Clock");
    }

    #[test]
    fn the_system_clock_says_the_time_it_is() {
        let before = Timestamp::now();
        let now = Clock::system().now();
        assert!(before <= now && now <= Timestamp::now());
    }

    #[test]
    fn a_following_clock_says_the_moment_it_is_set_to() {
        let at = std::sync::Arc::new(std::sync::Mutex::new(Timestamp::UNIX_EPOCH));
        let clock = Clock::following(at.clone());
        assert_eq!(clock.now(), Timestamp::UNIX_EPOCH);
        *at.lock().unwrap() = Timestamp::constant(1_700_000_000, 0);
        assert_eq!(clock.now(), Timestamp::constant(1_700_000_000, 0));
    }
}
