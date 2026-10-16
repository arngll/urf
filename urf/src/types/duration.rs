// SPDX-License-Identifier: ISC

/// Format a `std::time::Duration` as a friendly human-readable string (e.g. `1d`, `2h 30m`).
pub fn elapsed(td: jiff::SignedDuration) -> String {
    let secs = td.as_secs().max(0);
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

pub fn friendly(d: std::time::Duration) -> String {
    let dur = jiff::SignedDuration::try_from(d).unwrap_or(jiff::SignedDuration::ZERO);
    jiff::Span::try_from(dur)
        .and_then(|s| {
            s.round(
                jiff::SpanRound::new()
                    .largest(jiff::Unit::Day)
                    .smallest(jiff::Unit::Second)
                    .relative(jiff::SpanRelativeTo::days_are_24_hours()),
            )
        })
        .map_or_else(|_| format!("{dur:#}"), |s| format!("{s:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn duration_hours() {
        assert_eq!(friendly(Duration::from_secs(24 * 3600)), "1d");
    }

    #[test]
    fn duration_hours_and_minutes() {
        assert_eq!(friendly(Duration::from_secs(5400)), "1h 30m");
    }

    #[test]
    fn duration_minutes() {
        assert_eq!(friendly(Duration::from_secs(1800)), "30m");
    }

    #[test]
    fn duration_subsecond_rounds_to_seconds() {
        // 50.386s should display as "50s", not "50s 386ms 987µs ...".
        let d = Duration::from_secs(50) + Duration::from_millis(386);
        assert_eq!(friendly(d), "50s");
    }

    #[test]
    fn a_duration_too_long_for_days_is_given_in_hours() {
        assert_eq!(friendly(Duration::from_secs(1_000_000_000_000)), "277777777h 46m 40s");
    }
}
