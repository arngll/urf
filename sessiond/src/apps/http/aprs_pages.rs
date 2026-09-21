// SPDX-License-Identifier: MIT

//! Rich APRS station detail pages for the web UI.
//!
//! Provides a per-station view with position, OpenStreetMap link,
//! weather data, path, and recent packet information.  Uses maud
//! compile-time templates with automatic escaping.

use maud::{Markup, html};

use super::pages;

/// Station information for display in the APRS station detail page.
///
/// Populated from the APRS engine's `Station` in route handlers.
#[derive(Debug, Clone)]
pub struct StationInfo {
    pub call: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub comment: String,
    pub packet_count: u32,
    pub last_port: String,
    pub last_heard: String,
}

/// How long ago `then` was, as the pages say it.
pub(crate) fn elapsed(now: u64, then: u64) -> String {
    let diff = now.saturating_sub(then);
    if diff < 60 {
        format!("{diff}s ago")
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else {
        format!("{}h {}m ago", diff / 3600, (diff % 3600) / 60)
    }
}

/// The time of day of a Unix timestamp, as the track page says it.
pub(crate) fn time_of_day(unix: u64) -> String {
    let seconds = unix % 86400;
    format!("{:02}:{:02} UTC", seconds / 3600, (seconds % 3600) / 60)
}

/// Generate the APRS station detail page.
pub fn page_aprs_station(station: &StationInfo, node_id: &str) -> Markup {
    let body = html! {
        h2 { "APRS Station: " (station.call) }
        table {
            @match (station.lat, station.lon) {
                (Some(lat), Some(lon)) => {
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
                _ => {
                    tr { td { strong { "Position" } } td { "Unknown" } }
                },
            }
            tr { td { strong { "Packets" } } td { (station.packet_count) } }
            tr { td { strong { "Last Port" } } td { (station.last_port) } }
            tr { td { strong { "Last Heard" } } td { (station.last_heard) } }
            @if !station.comment.is_empty() {
                tr { td { strong { "Comment" } } td { (station.comment) } }
            }
        }
        @if station.lat.is_some() {
            p { a href=(format!("/aprs/station/{}/track", station.call)) { "Position History" } }
        }
        p { a href="/aprs" { "Back to APRS stations" } }
    };
    pages::page_aprs(node_id, body)
}

/// Station list entry for the stations overview page.
#[derive(Debug, Clone)]
pub struct StationListEntry {
    pub call: String,
    pub symbol_name: String,
    /// APRS symbol table character (`/` or `\`).
    pub symbol_table: char,
    /// APRS symbol code character (e.g. `-` for house, `>` for car).
    pub symbol_code: char,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub range: Option<crate::aprs::geo::Range>,
    pub last_heard: String,
    pub packet_count: u32,
    pub comment: String,
}

/// Icon cell size in the APRS symbol icon sheet (pixels).
const ICON_SIZE: u32 = 21;

/// Compute CSS `background-position` offsets for an APRS symbol icon.
///
/// The icon sheet arranges symbols in a grid of 16 columns. The primary
/// table (`/`) occupies rows 0-5, the alternate table (`\`) occupies
/// rows 6-11.
pub fn icon_css_position(table: char, code: char) -> (i32, i32) {
    let code_offset = (code as u32).saturating_sub(0x20);
    let col = code_offset % 16;
    let row = code_offset / 16;
    let table_offset = if table == '\\' { 6 } else { 0 };
    let x = -(col as i32 * ICON_SIZE as i32);
    let y = -((row as i32 + table_offset) * ICON_SIZE as i32);
    (x, y)
}

/// Generate the APRS station list page.
pub fn page_aprs_stations(stations: &[StationListEntry], node_id: &str) -> Markup {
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
                @let pos_str = match (st.lat, st.lon) {
                    (Some(lat), Some(lon)) => {
                        let ns = if lat >= 0.0 { 'N' } else { 'S' };
                        let ew = if lon >= 0.0 { 'E' } else { 'W' };
                        format!("{:.4}{} {:.4}{}", lat.abs(), ns, lon.abs(), ew)
                    },
                    _ => "n/a".to_string(),
                };
                @let range = match st.range {
                    Some(range) => format!("{:.1} km at {:03.0}\u{b0}", range.km, range.bearing),
                    None => "n/a".to_string(),
                };
                @let (ix, iy) = icon_css_position(st.symbol_table, st.symbol_code);
                @let icon_style = format!("background-position: {ix}px {iy}px");
                tr {
                    td { a href=(format!("/aprs/station/{}", st.call)) { (st.call) } }
                    td {
                        span.aprs-icon style=(icon_style) title=(st.symbol_name) {}
                        (st.symbol_name)
                    }
                    td { (pos_str) }
                    td { (range) }
                    td { (st.last_heard) }
                    td { (st.packet_count) }
                    td { (st.comment) }
                }
            }
        }
        p { a href="/aprs" { "Back to APRS" } }
    };
    pages::page_aprs(node_id, body)
}

/// Position track entry.
#[derive(Debug, Clone)]
pub struct TrackEntry {
    pub time: String,
    pub lat: f64,
    pub lon: f64,
}

/// Generate the APRS station position track page.
pub fn page_aprs_track(call: &str, track: &[TrackEntry], node_id: &str) -> Markup {
    let body = html! {
        h2 { "Position Track: " (call) " (" (track.len()) " points)" }
        table {
            tr { th { "Time" } th { "Latitude" } th { "Longitude" } th { "Map" } }
            @for entry in track {
                @let osm_url = format!(
                    "https://www.openstreetmap.org/?mlat={}&mlon={}&zoom=14",
                    entry.lat, entry.lon,
                );
                tr {
                    td { (entry.time) }
                    td { (format!("{:.5}", entry.lat)) }
                    td { (format!("{:.5}", entry.lon)) }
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
    pages::page_aprs(node_id, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn station_page_with_position() {
        let info = StationInfo {
            call: "W1AW".into(),
            lat: Some(41.7147),
            lon: Some(-72.7272),
            comment: "ARRL HQ".into(),
            packet_count: 42,
            last_port: "vhf0".to_owned(),
            last_heard: "5m ago".into(),
        };
        let html = page_aprs_station(&info, "N7LEM").into_string();
        assert!(html.contains("W1AW"));
        assert!(html.contains("41.7147"));
        assert!(html.contains("72.7272"));
        assert!(html.contains("openstreetmap.org"));
        assert!(html.contains("ARRL HQ"));
        assert!(html.contains("42")); // packet count
    }

    #[test]
    fn station_page_no_position() {
        let info = StationInfo {
            call: "N0POS".into(),
            lat: None,
            lon: None,
            comment: String::new(),
            packet_count: 1,
            last_port: String::new(),
            last_heard: "1h ago".into(),
        };
        let html = page_aprs_station(&info, "N7LEM").into_string();
        assert!(html.contains("N0POS"));
        assert!(html.contains("Unknown"));
        assert!(!html.contains("openstreetmap"));
    }

    #[test]
    fn station_page_html_escaping() {
        let info = StationInfo {
            call: "CALL<>".into(),
            lat: None,
            lon: None,
            comment: "<script>xss</script>".into(),
            packet_count: 0,
            last_port: String::new(),
            last_heard: "".into(),
        };
        let html = page_aprs_station(&info, "N7LEM").into_string();
        assert!(html.contains("CALL&lt;&gt;"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>xss</script>"));
    }

    #[test]
    fn station_page_back_link() {
        let info = StationInfo {
            call: "W1AW".into(),
            lat: None,
            lon: None,
            comment: String::new(),
            packet_count: 0,
            last_port: String::new(),
            last_heard: "".into(),
        };
        let html = page_aprs_station(&info, "N7LEM").into_string();
        assert!(html.contains("/aprs"));
        assert!(html.contains("Back to APRS"));
    }

    #[test]
    fn station_list_page() {
        let stations = vec![
            StationListEntry {
                call: "W1AW".into(),
                symbol_name: "House QTH".into(),
                symbol_table: '/',
                symbol_code: '-',
                lat: Some(41.71),
                lon: Some(-72.73),
                range: Some(crate::aprs::geo::Range { km: 12.34, bearing: 245.6 }),
                last_heard: "5m ago".into(),
                packet_count: 42,
                comment: "ARRL HQ".into(),
            },
            StationListEntry {
                call: "N0POS".into(),
                symbol_name: "Unknown".into(),
                symbol_table: '/',
                symbol_code: ' ',
                lat: None,
                lon: None,
                range: None,
                last_heard: "1h ago".into(),
                packet_count: 1,
                comment: String::new(),
            },
        ];
        let html = page_aprs_stations(&stations, "N7LEM").into_string();
        assert!(html.contains("APRS Stations (2)"));
        assert!(html.contains("W1AW"));
        assert!(html.contains("House QTH"));
        assert!(html.contains("N0POS"));
        assert!(html.contains("n/a"));
        assert!(html.contains("<td>12.3 km at 246\u{b0}</td>"), "{html}");
    }

    #[test]
    fn track_page() {
        let track = vec![
            TrackEntry { time: "12:00 UTC".into(), lat: 41.71, lon: -72.73 },
            TrackEntry { time: "12:05 UTC".into(), lat: 41.72, lon: -72.74 },
        ];
        let html = page_aprs_track("W1AW", &track, "N7LEM").into_string();
        assert!(html.contains("Position Track: W1AW"));
        assert!(html.contains("2 points"));
        assert!(html.contains("12:00 UTC"));
        assert!(html.contains("41.71"));
        assert!(html.contains("openstreetmap.org"));
    }

    #[test]
    fn icon_css_position_primary_table() {
        // '!' is 0x21 → offset 1 → col 1, row 0
        let (x, y) = icon_css_position('/', '!');
        assert_eq!(x, -21);
        assert_eq!(y, 0);
    }

    #[test]
    fn icon_css_position_alternate_table() {
        // '!' is 0x21 → offset 1 → col 1, row 0; alternate table adds 6 rows
        let (x, y) = icon_css_position('\\', '!');
        assert_eq!(x, -21);
        assert_eq!(y, -(6 * 21));
    }

    #[test]
    fn icon_css_position_house() {
        // '-' is 0x2D → offset 13 → col 13, row 0
        let (x, y) = icon_css_position('/', '-');
        assert_eq!(x, -(13 * 21));
        assert_eq!(y, 0);
    }

    #[test]
    fn station_detail_track_link() {
        let info = StationInfo {
            call: "W1AW".into(),
            lat: Some(41.71),
            lon: Some(-72.73),
            comment: String::new(),
            packet_count: 1,
            last_port: "vhf0".to_owned(),
            last_heard: "1m ago".into(),
        };
        let html = page_aprs_station(&info, "N7LEM").into_string();
        assert!(html.contains("/aprs/station/W1AW/track"));
        assert!(html.contains("Position History"));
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
