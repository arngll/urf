// SPDX-License-Identifier: ISC

//! Rich APRS station detail pages for the web UI.
//!
//! Provides a per-station view with position, OpenStreetMap link,
//! weather data, path, and recent packet information.  Uses maud
//! compile-time templates with automatic escaping.

use std::fmt::Write as _;

use maud::{Html, html};
use urf::station;

use super::pages;
use aprsd_client::geo;
use aprsd_client::symbol::symbol_name;
use aprsd_client::{Station, Symbol};
use internet_utils::rfc822::decoded;
use urf::geo::Position;
use urf_mail::charset::Charset;
use urf_mail::octets;

/// How long ago `then` was, as the pages say it.
pub(crate) fn elapsed(now: u64, then: u64) -> String {
    let since = std::time::Duration::from_secs(now.saturating_sub(then));
    format!("{} ago", urf::duration::friendly(since))
}

/// The time of day of a Unix timestamp, as the track page says it.
pub(crate) fn time_of_day(unix: u64) -> String {
    i64::try_from(unix)
        .ok()
        .and_then(|secs| jiff::Timestamp::from_second(secs).ok())
        .map_or_else(|| "--:-- UTC".to_owned(), |at| urf::time::utc(at, "%H:%M UTC"))
}

/// Generate the APRS station detail page.
pub(crate) fn page_aprs_station(
    station: &Station,
    now: u64,
    node_id: &station::Id,
    charset: &Charset,
) -> Html {
    let body = html! {
        h2 { "APRS Station: " (station.id) }
        table {
            @match station.pos {
                Some(Position { lat, lon, .. }) => {
                    @let ns = if lat >= 0.0 { 'N' } else { 'S' };
                    @let ew = if lon >= 0.0 { 'E' } else { 'W' };
                    tr {
                        td { strong { "Position" } }
                        td { (format!("{:.4}{} {:.4}{}", lat.abs(), ns, lon.abs(), ew)) }
                    }
                    @let osm_url = format!(
                        "https://www.openstreetmap.org/?mlat={lat}&mlon={lon}&zoom=14",
                    );
                    tr {
                        td { strong { "Map" } }
                        td { a href=(osm_url) target="_blank" { "View on OpenStreetMap" } }
                    }
                },
                None => {
                    tr { td { strong { "Position" } } td { "Unknown" } }
                },
            }
            tr { td { strong { "Packets" } } td { (station.packet_count) } }
            tr { td { strong { "Last Port" } } td { (station.last_port.as_deref().unwrap_or_default()) } }
            tr { td { strong { "Last Heard" } } td { (elapsed(now, station.last_heard)) } }
            @if !station.last_comment.is_empty() {
                tr { td { strong { "Comment" } } td { (decoded(&station.last_comment, charset)) } }
            }
        }
        @if station.pos.is_some() {
            p { a href=(format!("/aprs/station/{}/track", station.id)) { "Position History" } }
        }
        p { a href="/aprs" { "Back to APRS stations" } }
    };
    pages::page_aprs(node_id, &body)
}

/// Icon cell size in the APRS symbol icon sheet (pixels).
const ICON_SIZE: i32 = 21;

/// Compute CSS `background-position` offsets for an APRS symbol icon.
///
/// The icon sheet arranges symbols in a grid of 16 columns. The primary
/// table (`/`) occupies rows 0-5, the alternate table (`\`) occupies
/// rows 6-11.
pub(crate) fn icon_css_position(symbol: Symbol) -> (i32, i32) {
    let code_offset = i32::from(symbol.code() - 0x20);
    let col = code_offset % 16;
    let row = code_offset / 16;
    let table_offset = if symbol.table() == b'\\' { 6 } else { 0 };
    let x = -(col * ICON_SIZE);
    let y = -((row + table_offset) * ICON_SIZE);
    (x, y)
}

/// Generate the APRS station list page.
pub(crate) fn page_aprs_stations(
    stations: &[&Station],
    here: Option<Position>,
    now: u64,
    node_id: &station::Id,
    charset: &Charset,
) -> Html {
    let body = html! {
        style {
            ".aprs-icon { display: inline-block; width: 21px; height: 21px; \
             background-image: url('/aprs/icons.png'); background-repeat: no-repeat; \
             vertical-align: middle; margin-right: 4px; }"
        }
        h2 { "APRS Stations (" (stations.len()) ")" }
        table {
            tr {
                th { "Call" } th { "Symbol" } th { "Position" } th { "Range" }
                th { "Last Heard" } th { "Packets" } th { "Comment" }
            }
            @for st in stations {
                @let pos_str = match st.pos {
                    Some(Position { lat, lon, .. }) => {
                        let ns = if lat >= 0.0 { 'N' } else { 'S' };
                        let ew = if lon >= 0.0 { 'E' } else { 'W' };
                        format!("{:.4}{} {:.4}{}", lat.abs(), ns, lon.abs(), ew)
                    },
                    None => "n/a".to_string(),
                };
                @let range = match here.zip(st.pos) {
                    Some((here, there)) => {
                        let range = geo::range(&here, &there);
                        format!("{:.1} km at {:03.0}\u{b0}", range.km, range.bearing)
                    }
                    None => "n/a".to_string(),
                };
                @let symbol_name = st.symbol.map_or("Unknown", symbol_name);
                @let (ix, iy) = st.symbol.map_or((0, 0), icon_css_position);
                @let icon_style = format!("background-position: {ix}px {iy}px");
                tr {
                    td { a href=(format!("/aprs/station/{}", st.id)) { (st.id) } }
                    td {
                        span.aprs-icon style=(icon_style) title=(symbol_name) {}
                        (symbol_name)
                    }
                    td { (pos_str) }
                    td { (range) }
                    td { (elapsed(now, st.last_heard)) }
                    td { (st.packet_count) }
                    td { (decoded(&st.last_comment, charset)) }
                }
            }
        }
        p { a href="/aprs" { "Back to APRS" } }
    };
    pages::page_aprs(node_id, &body)
}

/// Generate the APRS station position track page.
pub(crate) fn page_aprs_track(station: &Station, node_id: &station::Id) -> Html {
    let call = &station.id;
    let track = &station.position_history;
    let body = html! {
        h2 { "Position Track: " (call) " (" (track.len()) " points)" }
        table {
            tr { th { "Time" } th { "Latitude" } th { "Longitude" } th { "Map" } }
            @for (at, pos) in track.iter().rev() {
                @let osm_url = format!(
                    "https://www.openstreetmap.org/?mlat={}&mlon={}&zoom=14",
                    pos.lat, pos.lon,
                );
                tr {
                    td { (time_of_day(*at)) }
                    td { (format!("{:.5}", pos.lat)) }
                    td { (format!("{:.5}", pos.lon)) }
                    td { a href=(osm_url) target="_blank" { "Map" } }
                }
            }
        }
        p {
            a href=(format!("/aprs/station/{}", call)) { "Back to Station" }
            " | "
            a href="/aprs" { "Back to APRS" }
        }
    };
    pages::page_aprs(node_id, &body)
}

fn located(stations: &[Station]) -> impl Iterator<Item = (&Station, Position)> {
    stations.iter().filter_map(|st| st.pos.map(|pos| (st, pos)))
}

pub(crate) fn aprsdata(stations: &[Station], charset: &Charset) -> String {
    let mut out = String::new();
    for (st, pos) in located(stations) {
        let comment = octets::one_line(&st.last_comment);
        let comment = decoded(&comment, charset);
        let _ = writeln!(out, "{}|{:.6}|{:.6}|0|0|0|{comment}", st.id, pos.lat, pos.lon);
    }
    out
}

pub(crate) fn aisdata(stations: &[Station], charset: &Charset) -> String {
    let mut out = String::new();
    for (st, pos) in located(stations) {
        let comment = octets::one_line(&st.last_comment);
        let comment = decoded(&comment, charset);
        // The fields are MMSI|name|lat|lon|course|speed|type|comment.
        let _ =
            writeln!(out, "{}|{}|{:.6}|{:.6}|0|0|AIS|{comment}", st.id, st.id, pos.lat, pos.lon);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use bstr::BString;
    use urf::station::testing::id;

    fn station(id: &str, pos: Option<Position>, comment: impl Into<BString>) -> Station {
        Station {
            id: id.to_string(),
            pos,
            symbol: None,
            course_speed: None,
            altitude: None,
            last_comment: comment.into(),
            status: BString::default(),
            last_heard: 1_000,
            packet_count: 42,
            last_port: Some("vhf0".parse::<urf::port::Name>().unwrap()),
            position_history: std::collections::VecDeque::default(),
        }
    }

    #[test]
    fn station_page_with_position() {
        let st = station("W1AW", Some(Position::new(41.7147, -72.7272)), "ARRL HQ");
        let html = page_aprs_station(&st, 1_300, &id("N7LEM"), &Charset::default()).into_string();
        assert!(html.contains("<h2>APRS Station: W1AW</h2>"), "{html}");
        assert!(html.contains("<td>41.7147N 72.7272W</td>"), "{html}");
        assert!(
            html.contains(
                "href=\"https://www.openstreetmap.org/?mlat=41.7147&amp;mlon=-72.7272&amp;zoom=14\""
            ),
            "{html}"
        );
        assert!(html.contains("<tr><td><strong>Packets</strong></td><td>42</td></tr>"), "{html}");
        assert!(
            html.contains("<tr><td><strong>Last Port</strong></td><td>vhf0</td></tr>"),
            "{html}"
        );
        assert!(
            html.contains("<tr><td><strong>Last Heard</strong></td><td>5m ago</td></tr>"),
            "{html}"
        );
        assert!(
            html.contains("<tr><td><strong>Comment</strong></td><td>ARRL HQ</td></tr>"),
            "{html}"
        );
        assert!(html.contains("/aprs/station/W1AW/track"));
        assert!(html.contains("Position History"));
    }

    #[test]
    fn station_page_no_position() {
        let st = station("N0POS", None, "");
        let html = page_aprs_station(&st, 4_600, &id("N7LEM"), &Charset::default()).into_string();
        assert!(html.contains("N0POS"));
        assert!(
            html.contains("<tr><td><strong>Position</strong></td><td>Unknown</td></tr>"),
            "{html}"
        );
        assert!(html.contains("<td>1h ago</td>"), "{html}");
        assert!(!html.contains("openstreetmap"));
        assert!(!html.contains("Comment"), "{html}");
        assert!(!html.contains("Position History"), "{html}");
        assert!(html.contains("Back to APRS"));
    }

    #[test]
    fn station_page_html_escaping() {
        let st = station("CALL<>", None, "<script>xss</script>");
        let html = page_aprs_station(&st, 1_000, &id("N7LEM"), &Charset::default()).into_string();
        assert!(html.contains("CALL&lt;&gt;"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>xss</script>"));
    }

    #[test]
    fn a_comment_that_is_not_utf_8_is_shown_in_the_stations_character_set() {
        let st = station("W1AW", None, b"caf\xE9");
        let charset = Charset::default();
        let page = page_aprs_station(&st, 1_000, &id("N7LEM"), &charset).into_string();
        assert!(page.contains("<td><strong>Comment</strong></td><td>caf\u{e9}</td>"), "{page}");
        let list = page_aprs_stations(&[&st], None, 1_000, &id("N7LEM"), &charset).into_string();
        assert!(list.contains("<td>42</td><td>caf\u{e9}</td></tr>"), "{list}");
    }

    #[test]
    fn a_text_export_has_a_line_for_each_station_with_a_position() {
        let stations = [
            station("W1AW", Some(Position::new(41.5, -72.5)), b"caf\xE9\r\n73"),
            station("N0POS", None, "here"),
        ];
        let charset = Charset::default();
        assert_eq!(
            aprsdata(&stations, &charset),
            "W1AW|41.500000|-72.500000|0|0|0|caf\u{e9}  73\n"
        );
        assert_eq!(
            aisdata(&stations, &charset),
            "W1AW|W1AW|41.500000|-72.500000|0|0|AIS|caf\u{e9}  73\n"
        );
    }

    #[test]
    fn station_list_page() {
        let mut w1aw = station("W1AW", Some(Position::new(41.71, -72.73)), "ARRL HQ");
        w1aw.symbol = Some(Symbol::try_from(*b"/-").unwrap());
        let mut n0pos = station("N0POS", None, "");
        n0pos.packet_count = 1;
        n0pos.last_heard = 0;
        let here = Position::new(41.6, -72.6);
        let html = page_aprs_stations(
            &[&w1aw, &n0pos],
            Some(here),
            1_300,
            &id("N7LEM"),
            &Charset::default(),
        )
        .into_string();
        assert!(html.contains("APRS Stations (2)"));
        assert!(
            html.contains("<td><a href=\"/aprs/station/W1AW\">W1AW</a></td><td><span class=\"aprs-icon\" style=\"background-position: -273px 0px\" title=\"House QTH\"></span>House QTH</td><td>41.7100N 72.7300W</td><td>16.3 km at 319\u{b0}</td><td>5m ago</td><td>42</td><td>ARRL HQ</td>"),
            "{html}"
        );
        assert!(
            html.contains("<td><a href=\"/aprs/station/N0POS\">N0POS</a></td><td><span class=\"aprs-icon\" style=\"background-position: 0px 0px\" title=\"Unknown\"></span>Unknown</td><td>n/a</td><td>n/a</td><td>21m 40s ago</td><td>1</td><td></td>"),
            "{html}"
        );
    }

    #[test]
    fn track_page() {
        let mut st = station("W1AW", Some(Position::new(41.72, -72.74)), "");
        st.position_history.push_back((43_200, Position::new(41.71, -72.73)));
        st.position_history.push_back((43_500, Position::new(41.72, -72.74)));
        let html = page_aprs_track(&st, &id("N7LEM")).into_string();
        assert!(html.contains("Position Track: W1AW (2 points)"), "{html}");
        assert!(
            html.contains("<tr><td>12:05 UTC</td><td>41.72000</td><td>-72.74000</td><td><a href=\"https://www.openstreetmap.org/?mlat=41.72&amp;mlon=-72.74&amp;zoom=14\" target=\"_blank\">Map</a></td></tr><tr><td>12:00 UTC</td>"),
            "{html}"
        );
        assert!(html.contains("/aprs/station/W1AW\">Back to Station"), "{html}");
    }

    #[test]
    fn icon_css_position_primary_table() {
        // '!' is 0x21 → offset 1 → col 1, row 0
        let (x, y) = icon_css_position(Symbol::try_from(*b"/!").unwrap());
        assert_eq!(x, -21);
        assert_eq!(y, 0);
    }

    #[test]
    fn icon_css_position_alternate_table() {
        // '!' is 0x21 → offset 1 → col 1, row 0; alternate table adds 6 rows
        let (x, y) = icon_css_position(Symbol::try_from(*b"\\!").unwrap());
        assert_eq!(x, -21);
        assert_eq!(y, -(6 * 21));
    }

    #[test]
    fn icon_css_position_house() {
        // '-' is 0x2D → offset 13 → col 13, row 0
        let (x, y) = icon_css_position(Symbol::try_from(*b"/-").unwrap());
        assert_eq!(x, -(13 * 21));
        assert_eq!(y, 0);
    }

    #[test]
    fn elapsed_says_seconds_minutes_or_hours_and_minutes() {
        assert_eq!(elapsed(100, 95), "5s ago");
        assert_eq!(elapsed(1000, 700), "5m ago");
        assert_eq!(elapsed(10000, 1000), "2h 30m ago");
    }

    #[test]
    fn time_of_day_is_the_clock_in_utc() {
        assert_eq!(time_of_day(1_800_000_000), "08:00 UTC");
        assert_eq!(time_of_day(86_399), "23:59 UTC");
    }
}
