// SPDX-License-Identifier: ISC

//! Design: [r-lines](/docs/messagesd/design/r-lines.md)

use bstr::{BStr, ByteSlice};
use jiff::Timestamp;
use winnow::ascii::digit1;
use winnow::combinator::{alt, eof, opt, preceded, repeat, terminated};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::{one_of, take_till, take_while};

use urf::station;
use urf_mail::ha::Address;
use urf_mail::message;

const SOFTWARE: &str = concat!("ubb", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bbs(String);

impl Bbs {
    pub fn of(call: &station::Callsign, address: Option<&Address>) -> Self {
        let written = address.map(Address::to_string).unwrap_or_default();
        Self(if written.is_empty() {
            call.to_string()
        } else if written.split('.').next() == Some(call.as_str()) {
            written
        } else {
            format!("{call}.{written}")
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    pub at: Timestamp,
    pub bbs: message::At,
}

impl Hop {
    pub fn callsign(&self) -> &BStr {
        let bbs = self.bbs.as_bstr();
        bbs.split_once_str(".").map_or(bbs, |(call, _)| call.as_bstr())
    }
}

pub fn stamp(body: &[u8], at: Timestamp, number: message::Id, bbs: &Bbs) -> Vec<u8> {
    let when = urf::time::utc(at, "%y%m%d/%H%MZ");
    let mut stamped = format!("R:{when} {number}@{} {SOFTWARE}\r\n", bbs.0).into_bytes();
    if !body.starts_with(b"R:") {
        stamped.extend_from_slice(b"\r\n");
    }
    stamped.extend_from_slice(body);
    stamped
}

pub fn read(body: &[u8]) -> Vec<Hop> {
    lines(body).into_iter().filter_map(hop).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable;

pub fn origin(body: &[u8]) -> Option<Result<Hop, Unreadable>> {
    lines(body).pop().map(|line| hop(line).ok_or(Unreadable))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Horizon {
    days: i64,
}

impl Horizon {
    pub fn of(bid_lifetime_days: u32, max_age_days: u32) -> Self {
        Self { days: i64::from(bid_lifetime_days.min(max_age_days)) }
    }

    pub fn dated(self, at: Timestamp, now: Timestamp, ahead_days: i64) -> Dated {
        let age = now.duration_since(at).as_secs() / 86_400;
        if age < -ahead_days {
            Dated::Ahead
        } else if age > self.days {
            Dated::TooOld
        } else {
            Dated::Taken
        }
    }
}

pub const ORIGIN_AHEAD_DAYS: i64 = 7;
pub const HOP_AHEAD_DAYS: i64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dated {
    Ahead,
    TooOld,
    Taken,
}

fn lines(body: &[u8]) -> Vec<&[u8]> {
    let line =
        terminated(preceded("R:", take_till(0.., (b'\r', b'\n'))), alt(("\r\n", "\r", "\n", eof)));
    repeat(0.., line).parse_next(&mut &body[..]).unwrap_or_else(|_: ContextError| Vec::new())
}

fn hop(mut line: &[u8]) -> Option<Hop> {
    let (date, hhmm) = (
        terminated(digit1::<_, ContextError>, b'/'),
        terminated(take_while(4, |b: u8| b.is_ascii_digit()), opt(one_of(*b"Zz"))),
    )
        .parse_next(&mut line)
        .ok()?;
    let at = when(date, hhmm)?;
    let (_, address) =
        line.split(u8::is_ascii_whitespace).find_map(|word| word.split_once_str("@"))?;
    let bbs = message::At::new(address.strip_prefix(b":").unwrap_or(address))?;
    Some(Hop { at, bbs })
}

fn when(date: &[u8], hhmm: &[u8]) -> Option<Timestamp> {
    let (year, month_day) = year(date)?;
    let (month, day) = (number(&month_day[..2])?, number(&month_day[2..])?);
    let (hour, minute) = (number(&hhmm[..2])?, number(&hhmm[2..])?);
    let civil = jiff::civil::DateTime::new(year, month, day, hour, minute, 0, 0).ok()?;
    civil.to_zoned_datetime(jiff::tz::TimeZone::UTC).ok().map(|zoned| zoned.timestamp())
}

fn year(date: &[u8]) -> Option<(i16, &[u8])> {
    match date.len() {
        6 => {
            let yy: i16 = number(&date[..2])?;
            Some((if yy < 90 { 2000 + yy } else { 1900 + yy }, &date[2..]))
        }
        8 => Some((number(&date[..4])?, &date[4..])),
        _ => None,
    }
}

fn number<T: std::str::FromStr>(digits: &[u8]) -> Option<T> {
    std::str::from_utf8(digits).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use urf_mail::ha::Continents;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn bbs(text: &str) -> Bbs {
        Bbs(text.to_owned())
    }

    fn hop(time: &str, bbs: &str) -> Hop {
        Hop { at: at(time), bbs: message::At::new(bbs).unwrap() }
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    const V: &str = env!("CARGO_PKG_VERSION");

    #[test]
    fn a_message_that_began_here_gets_its_line_and_a_blank_line() {
        assert_eq!(
            text(&stamp(
                b"Hello\n",
                at("2026-09-26T14:32:59Z"),
                message::Id(7),
                &bbs("AB8PA.MI.USA.NA")
            )),
            format!("R:260926/1432Z 7@AB8PA.MI.USA.NA ubb{V}\r\n\r\nHello\n")
        );
    }

    #[test]
    fn a_forwarded_message_gets_its_line_above_the_ones_it_came_with() {
        let received = format!("R:260925/0900Z 3@AB8PC.OH.USA.NA ubb{V}\r\n\r\nHello\n");
        assert_eq!(
            text(&stamp(
                received.as_bytes(),
                at("2026-09-26T14:32:59Z"),
                message::Id(7),
                &bbs("AB8PA.MI.USA.NA")
            )),
            format!(
                "R:260926/1432Z 7@AB8PA.MI.USA.NA ubb{V}\r\n\
                 R:260925/0900Z 3@AB8PC.OH.USA.NA ubb{V}\r\n\r\nHello\n"
            )
        );
    }

    #[test]
    fn the_lines_at_the_top_say_where_the_message_has_been() {
        let body = b"R:260925/0900Z 3@AB8PC.OH.USA.NA LinBPQ6.0.24\r\n\
            R:260924/2210 1530@KA6FUB.#NOCAL.CA.USA.NA [Sunnyvale] FBB7.00i\r\n\
            R:20260923/0000Z @:W1AW.CT.USA.NA #:12\r\n\
            \r\n\
            Hello\r\n";
        assert_eq!(
            read(body),
            [
                hop("2026-09-25T09:00:00Z", "AB8PC.OH.USA.NA"),
                hop("2026-09-24T22:10:00Z", "KA6FUB.#NOCAL.CA.USA.NA"),
                hop("2026-09-23T00:00:00Z", "W1AW.CT.USA.NA"),
            ]
        );
        assert_eq!(
            read(b"R:891231/2359Z 1@G8BPQ\rR:900101/0000Z 2@GB7XXX\nHi"),
            [hop("2089-12-31T23:59:00Z", "G8BPQ"), hop("1990-01-01T00:00:00Z", "GB7XXX")],
            "a year below 90 is this century's, and a line may end CR or LF"
        );
    }

    #[test]
    fn a_line_with_an_octet_that_is_not_utf_8_names_its_bbs_in_octets() {
        assert_eq!(
            read(b"R:260925/0900Z 3@M\xDCNCHEN.DEU.EU [Gr\xFC\xDFe] FBB7.00i\r\n\r\nHi"),
            [Hop {
                at: at("2026-09-25T09:00:00Z"),
                bbs: message::At::new(b"M\xDCNCHEN.DEU.EU").unwrap()
            }]
        );
    }

    #[test]
    fn a_line_that_says_nothing_readable_gives_nothing() {
        assert_eq!(
            read(b"R:2609/0900Z 3@AB8PC\r\nR:260925/0900Z no address\r\nR:260925/0900Z 3@AB8PB\r\n\r\nHi"),
            [hop("2026-09-25T09:00:00Z", "AB8PB")]
        );
        assert_eq!(read(b"Hello\nR:260925/0900Z 3@AB8PC\n"), [], "only the top of the body");
        assert_eq!(read(b""), []);
    }

    #[test]
    fn the_last_line_says_where_the_message_began_or_that_it_cannot_be_read() {
        assert_eq!(origin(b"Hello\n"), None);
        assert_eq!(
            origin(b"R:260925/0900Z 3@AB8PB\r\nR:260924/2210Z 1@AB8PA.MI.USA.NA\r\n\r\nHi"),
            Some(Ok(hop("2026-09-24T22:10:00Z", "AB8PA.MI.USA.NA")))
        );
        assert_eq!(
            origin(b"R:260925/0900Z 3@AB8PB\r\nR:2609/2210Z 1@AB8PA\r\n\r\nHi"),
            Some(Err(Unreadable))
        );
    }

    #[test]
    fn a_hop_is_named_by_the_callsign_its_address_starts_with() {
        assert_eq!(hop("2026-09-25T09:00:00Z", "KA6FUB.#NOCAL.CA.USA.NA").callsign(), "KA6FUB");
        assert_eq!(hop("2026-09-25T09:00:00Z", "AB8PA").callsign(), "AB8PA");
    }

    #[test]
    fn this_bbs_is_its_callsign_and_its_address() {
        let call = |text: &str| text.parse::<station::Callsign>().unwrap();
        let route = |text: &str| Address::of_route(text, Continents::TwoLetter).unwrap();
        assert_eq!(Bbs::of(&call("AB8PA"), None).0, "AB8PA");
        assert_eq!(Bbs::of(&call("GB7XXX"), Some(&route("GBR.EU"))).0, "GB7XXX.GBR.EU");
        assert_eq!(Bbs::of(&call("GB7XXX"), Some(&route("GB7XXX.GBR.EU"))).0, "GB7XXX.GBR.EU");
        assert_eq!(Bbs::of(&call("AB8PA"), Some(&route("WW"))).0, "AB8PA");
    }

    proptest! {
        #[test]
        fn a_stamped_body_reads_back_its_line_first_and_keeps_what_it_had(
            body in proptest::collection::vec(any::<u8>(), 0..200),
            minutes in 10_519_200i64..63_115_200,
            number in any::<u32>(),
            address in "[A-Z][A-Z0-9]{2,5}(\\.[A-Z#][A-Z]{1,3}){0,3}",
        ) {
            let at = Timestamp::from_second(minutes * 60).unwrap();
            let stamped = stamp(&body, at, message::Id(number), &bbs(&address));
            let first = Hop { at, bbs: message::At::new(&address).unwrap() };
            let hops = read(&stamped);
            prop_assert_eq!(hops.first(), Some(&first));
            prop_assert!(stamped.ends_with(&body));
        }
    }
}
