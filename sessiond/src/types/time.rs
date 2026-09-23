// SPDX-License-Identifier: MIT

use jiff::Timestamp;
use jiff::tz::TimeZone;

pub(crate) fn utc(at: Timestamp, layout: &str) -> String {
    at.to_zoned(TimeZone::UTC).strftime(layout).to_string()
}

pub(crate) fn shown(at: Timestamp) -> String {
    utc(at, "%Y-%m-%d %H:%M")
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
}
