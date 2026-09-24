// SPDX-License-Identifier: MIT

//! WP update message codec: what a WP update message says, read.
//!
//! Message format (one line per record):
//! ```text
//! On YYMMDD CALL/TYPE @ HOMEBBS zip ZIP NAME QTH
//! ```

use jiff::Timestamp;
use winnow::ascii::Caseless;
use winnow::combinator::{opt, preceded};
use winnow::prelude::*;
use winnow::token::{rest, take_while};

use crate::types::{message, station, wp};

/// A single entry parsed from a WP update message.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WpUpdateEntry {
    pub callsign: station::Callsign,
    pub wp_type: wp::Type,
    pub homebbs: Option<message::At>,
    pub zip: String,
    pub name: String,
    pub qth: String,
    pub timestamp: Option<Timestamp>,
}

/// Check if a message is addressed to WP.
pub(crate) fn is_wp_message(to: &str) -> bool {
    to.eq_ignore_ascii_case("WP")
}

/// Parse a YYMMDD date to the unix timestamp of that day.
///
/// Returns None if the format is invalid.
pub(crate) fn parse_date_yymmdd(s: &str) -> Option<Timestamp> {
    let day = jiff::civil::Date::strptime("%y%m%d", s).ok()?;
    Some(day.to_zoned(jiff::tz::TimeZone::UTC).ok()?.timestamp())
}

pub(crate) fn parse_wp_message(body: &str) -> Vec<WpUpdateEntry> {
    body.lines().filter_map(|line| parse_line(line.trim())).collect()
}

fn word<'a>(input: &mut &'a str) -> ModalResult<&'a str> {
    take_while(1.., |c: char| c != ' ').parse_next(input)
}

fn spaces<'a>(input: &mut &'a str) -> ModalResult<&'a str> {
    take_while(1.., ' ').parse_next(input)
}

fn parse_line(line: &str) -> Option<WpUpdateEntry> {
    let mut input = line;
    let (date, said, homebbs, zip, name, qth) = (
        preceded(("On", spaces), word),
        preceded(spaces, word),
        preceded((spaces, "@", spaces), word),
        preceded((spaces, Caseless("zip")), opt(preceded(spaces, word))),
        opt(preceded(spaces, word)),
        opt(preceded(spaces, rest)),
    )
        .parse_next(&mut input)
        .ok()?;
    let timestamp = parse_date_yymmdd(date);
    let (callsign, wp_type) = station(said)?;
    Some(WpUpdateEntry {
        callsign,
        wp_type,
        homebbs: message::At::new(&stated(homebbs)),
        zip: zip.map(stated).unwrap_or_default(),
        name: name.map(stated).unwrap_or_default(),
        qth: qth.map(stated).unwrap_or_default(),
        timestamp,
    })
}

fn station(said: &str) -> Option<(station::Callsign, wp::Type)> {
    let (call, kind) = said.split_once('/').unwrap_or((said, ""));
    let wp_type = kind.chars().next().and_then(wp::Type::from_char).unwrap_or(wp::Type::Guessed);
    Some((wp::callsign(call)?, wp_type))
}

/// Clean a WP field value — "?" maps to empty string.
fn stated(said: &str) -> String {
    match said {
        "?" => String::new(),
        text => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcast_homebbs_is_normalized_at_parsing() {
        assert_eq!(
            parse_wp_message("On 260101 N7LEM/U @ w1aw.ct.usa.noam zip 06001 John Connecticut"),
            vec![WpUpdateEntry {
                callsign: station::Callsign::new("N7LEM").unwrap(),
                wp_type: wp::Type::User,
                homebbs: message::At::new("W1AW.CT.USA.NOAM"),
                zip: "06001".into(),
                name: "John".into(),
                qth: "Connecticut".into(),
                timestamp: Some(Timestamp::constant(1767225600, 0)),
            }]
        );
    }

    #[test]
    fn parse_single_entry() {
        let body = "On 260101 N7LEM/U @ W1AW zip 06001 John Connecticut\n";
        let entries = parse_wp_message(body);
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.callsign.as_str(), "N7LEM");
        assert_eq!(e.wp_type, wp::Type::User);
        assert_eq!(e.homebbs, message::At::new("W1AW"));
        assert_eq!(e.zip, "06001");
        assert_eq!(e.name, "John");
        assert_eq!(e.qth, "Connecticut");
        assert_eq!(e.timestamp, parse_date_yymmdd("260101"));
    }

    #[test]
    fn parse_multi_entry() {
        let body = "\
On 260101 N7LEM/U @ W1AW zip 06001 John Connecticut
On 260215 VK2DOT/I @ VK2RZ zip 2000 Dave Sydney
";
        let entries = parse_wp_message(body);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].callsign.as_str(), "N7LEM");
        assert_eq!(entries[1].callsign.as_str(), "VK2DOT");
        assert_eq!(entries[1].wp_type, wp::Type::Inferred);
    }

    #[test]
    fn parse_with_unknown_fields() {
        let body = "On 260101 AB1CD/G @ ? zip ? ? ?\n";
        let entries = parse_wp_message(body);
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.homebbs, None);
        assert_eq!(e.zip, "");
        assert_eq!(e.name, "");
        assert_eq!(e.qth, "");
    }

    #[test]
    fn parse_ignores_non_on_lines() {
        let body = "Header text\nOn 260101 N7LEM/U @ W1AW zip 06001 John CT\nFooter\n";
        let entries = parse_wp_message(body);
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn a_line_about_a_service_rather_than_a_station_is_skipped() {
        assert_eq!(parse_wp_message("On 260101 SYSOP/U @ W1AW zip ? ? ?\n"), vec![]);
        assert_eq!(parse_wp_message("On 260101 WP/U @ W1AW zip ? ? ?\n"), vec![]);
    }

    #[test]
    fn parse_bad_format_skipped() {
        let body = "On 260101 N7LEM/U\n"; // too few fields
        let entries = parse_wp_message(body);
        assert!(entries.is_empty());
    }

    #[test]
    fn what_a_broadcast_says_is_what_a_reader_takes() {
        let mut rec = wp::Record::new(wp::callsign("N7LEM").unwrap());
        rec.wp_type = wp::Type::User;
        rec.first_homebbs = message::At::new("W1AW");
        rec.first_zip = "06001".into();
        rec.name = "John".into();
        rec.first_qth = "CT".into();
        rec.changed = true;
        rec.last_modified = parse_date_yymmdd("260101");

        let body = crate::mail::wp::logic::create_broadcast(
            std::iter::once(&rec),
            jiff::SignedDuration::MAX,
            rec.last_modified.unwrap(),
        )
        .unwrap();
        assert_eq!(
            parse_wp_message(&body),
            vec![WpUpdateEntry {
                callsign: wp::callsign("N7LEM").unwrap(),
                wp_type: wp::Type::User,
                homebbs: message::At::new("W1AW"),
                zip: "06001".into(),
                name: "John".into(),
                qth: "CT".into(),
                timestamp: Some(Timestamp::from_second(1_767_225_600).unwrap()),
            }]
        );
    }

    #[test]
    fn date_parsing() {
        assert!(parse_date_yymmdd("260101").is_some());
        assert!(parse_date_yymmdd("000101").is_some());
        assert!(parse_date_yymmdd("99").is_none()); // too short
        assert!(parse_date_yymmdd("261301").is_none()); // month 13
        assert!(parse_date_yymmdd("260132").is_none()); // day 32
        assert!(parse_date_yymmdd("260001").is_none()); // month 0
    }

    #[test]
    fn a_date_is_the_midnight_that_begins_it() {
        assert_eq!(
            parse_date_yymmdd("260215").map(jiff::Timestamp::as_second),
            Some(1_771_113_600)
        );
        assert_eq!(parse_date_yymmdd("000101").map(jiff::Timestamp::as_second), Some(946_684_800));
    }

    #[test]
    fn is_wp_message_check() {
        assert!(is_wp_message("WP"));
        assert!(is_wp_message("wp"));
        assert!(is_wp_message("Wp"));
        assert!(!is_wp_message("WX"));
        assert!(!is_wp_message(""));
    }
}
