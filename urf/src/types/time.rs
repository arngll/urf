// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use jiff::tz::TimeZone;

pub fn utc(at: Timestamp, layout: &str) -> String {
    at.to_zoned(TimeZone::UTC).strftime(layout).to_string()
}

pub fn shown(at: Timestamp) -> String {
    utc(at, "%Y-%m-%d %H:%M")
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
}
