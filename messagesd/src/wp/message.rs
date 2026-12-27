// SPDX-License-Identifier: ISC

//! Parser for WP update messages.
//!
//! Message format (one line per record):
//! ```text
//! On YYMMDD CALL/TYPE @ HOMEBBS zip ZIP NAME QTH
//! ```

use bstr::{BString, ByteSlice};
use jiff::Timestamp;
use winnow::ascii::Caseless;
use winnow::combinator::{opt, preceded};
use winnow::prelude::*;
use winnow::token::{rest, take_while};

use urf_mail::message;
use userd_client::wp;

use urf::station;

/// A single entry parsed from a WP update message.
#[derive(Debug, Clone, PartialEq)]
pub struct WpUpdateEntry {
    pub callsign: station::Callsign,
    pub wp_type: wp::Type,
    pub homebbs: Option<message::At>,
    pub zip: BString,
    pub name: BString,
    pub qth: BString,
    pub timestamp: Option<Timestamp>,
}

/// Parse a YYMMDD date to the unix timestamp of that day.
///
/// Returns None if the format is invalid.
pub(crate) fn parse_date_yymmdd(s: &str) -> Option<Timestamp> {
    let day = jiff::civil::Date::strptime("%y%m%d", s).ok()?;
    Some(day.to_zoned_datetime(jiff::tz::TimeZone::UTC).ok()?.timestamp())
}

pub fn parse_wp_message(body: &[u8]) -> Vec<WpUpdateEntry> {
    body.lines().filter_map(|line| parse_line(line.trim_ascii())).collect()
}

fn word<'a>(input: &mut &'a [u8]) -> ModalResult<&'a [u8]> {
    take_while(1.., |octet| octet != b' ').parse_next(input)
}

fn spaces<'a>(input: &mut &'a [u8]) -> ModalResult<&'a [u8]> {
    take_while(1.., b' ').parse_next(input)
}

fn parse_line(line: &[u8]) -> Option<WpUpdateEntry> {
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
    let timestamp = date.to_str().ok().and_then(parse_date_yymmdd);
    let (callsign, wp_type) = station(said)?;
    Some(WpUpdateEntry {
        callsign,
        wp_type,
        homebbs: message::At::new(stated(homebbs)),
        zip: zip.map(stated).unwrap_or_default(),
        name: name.map(stated).unwrap_or_default(),
        qth: qth.map(stated).unwrap_or_default(),
        timestamp,
    })
}

fn station(said: &[u8]) -> Option<(station::Callsign, wp::Type)> {
    let (call, kind) = said.split_once_str("/").unwrap_or((said, b""));
    let wp_type = kind
        .first()
        .and_then(|&kind| wp::Type::from_char(kind.into()))
        .unwrap_or(wp::Type::Guessed);
    Some((wp::callsign(call)?, wp_type))
}

/// Clean a WP field value — "?" maps to empty string.
fn stated(said: &[u8]) -> BString {
    match said {
        b"?" => BString::default(),
        text => text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcast_homebbs_is_normalized_at_parsing() {
        assert_eq!(
            parse_wp_message(b"On 260101 N7LEM/U @ w1aw.ct.usa.noam zip 06001 John Connecticut"),
            vec![WpUpdateEntry {
                callsign: "N7LEM".parse::<station::Callsign>().unwrap(),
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
        assert_eq!(
            parse_wp_message(b"On 260101 N7LEM/U @ W1AW zip 06001 John Connecticut\n"),
            vec![WpUpdateEntry {
                callsign: "N7LEM".parse::<station::Callsign>().unwrap(),
                wp_type: wp::Type::User,
                homebbs: message::At::new("W1AW"),
                zip: "06001".into(),
                name: "John".into(),
                qth: "Connecticut".into(),
                timestamp: Some(Timestamp::constant(1767225600, 0)),
            }]
        );
    }

    #[test]
    fn parse_multi_entry() {
        let body = b"\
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
        let body = b"On 260101 AB1CD/G @ ? zip ? ? ?\n";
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
        let body = b"Header text\nOn 260101 N7LEM/U @ W1AW zip 06001 John CT\nFooter\n";
        let entries = parse_wp_message(body);
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn a_line_about_a_service_rather_than_a_station_is_skipped() {
        assert_eq!(parse_wp_message(b"On 260101 SYSOP/U @ W1AW zip ? ? ?\n"), vec![]);
        assert_eq!(parse_wp_message(b"On 260101 WP/U @ W1AW zip ? ? ?\n"), vec![]);
    }

    #[test]
    fn parse_bad_format_skipped() {
        let body = b"On 260101 N7LEM/U\n"; // too few fields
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

        let now = rec.last_modified.unwrap();
        let body = super::super::broadcast::create_broadcast([rec], jiff::SignedDuration::MAX, now)
            .unwrap()
            .body;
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
    fn a_line_that_is_not_utf_8_is_read_as_the_octets_it_is() {
        assert_eq!(
            parse_wp_message(b"On 260101 N7LEM/U @ m\xDCller zip \xFC8 Ren\xE9 Tr\xE8s loin\r\n"),
            [WpUpdateEntry {
                callsign: wp::callsign("N7LEM").unwrap(),
                wp_type: wp::Type::User,
                homebbs: message::At::new(b"M\xDCLLER"),
                zip: b"\xFC8".into(),
                name: b"Ren\xE9".into(),
                qth: b"Tr\xE8s loin".into(),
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
}
