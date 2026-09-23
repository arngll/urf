// SPDX-License-Identifier: MIT

//! Text formatting for structured command responses.
//!
//! The [`ResponseFormat`] trait provides a uniform `.format()` method on each
//! response data type produced by [`crate::apps::command`].  This is the
//! output-side symmetric counterpart to the parser
//! (`&str → parse() → Command`): structured data flows out of the core and
//! each type renders itself as plain text for text-based transports (telnet,
//! SSH, radio).  HTTP pages consume the structured data directly via maud
//! templates and do not use this trait.

use crate::apps::command;
use std::fmt::Write as _;

use unicode_width::UnicodeWidthChar;

/// A list of message headers as the BBS shows it, or "No messages."
pub(crate) fn message_list(headers: &[crate::types::message::Header]) -> String {
    if headers.is_empty() {
        return "No messages.\n".into();
    }
    let mut out = String::new();
    out.push_str(&listing_line("ID", "Typ", "Stat", "From", "To", "Subject"));
    for h in headers {
        out.push_str(&listing_line(
            h.id,
            h.msg_type,
            h.status(),
            cut(&h.from, 10),
            cut(&h.to, 10),
            cut(&h.subject, 40),
        ));
    }
    out
}

fn listing_line(
    id: impl std::fmt::Display,
    kind: impl std::fmt::Display,
    status: impl std::fmt::Display,
    from: &str,
    to: &str,
    subject: &str,
) -> String {
    format!("{id:>5} {kind:<3} {status:<4} {from:<10} {to:<10} {subject}\n")
}

/// `s` to at most `max` bytes, on a character boundary.
fn cut(s: &str, max: usize) -> &str {
    let mut width = 0;
    for (i, ch) in s.char_indices() {
        width += ch.width().unwrap_or(1);
        if width > max {
            return &s[..i];
        }
    }
    s
}

/// Render a structured command response as plain text.
///
/// Each concrete response type from [`crate::apps::command`] implements this
/// trait independently, forming the output-side boundary adapter symmetric
/// to the input-side parser.
pub(crate) trait ResponseFormat {
    /// Produce a plain-text rendering suitable for BBS/terminal transports.
    fn format(&self) -> String;
}

// ── Helpers ───────────────────────────────────────────────────────────

/// Format a non-negative duration as `HH:MM:SS`.  Negative durations display as `00:00:00`.
fn format_elapsed(td: jiff::SignedDuration) -> String {
    let secs = td.as_secs().max(0);
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

/// Format a digipeater path as `" via A,B,C"`, or an empty string if the
/// path is empty.
pub(crate) fn format_via(via: &[impl std::fmt::Display]) -> String {
    if via.is_empty() {
        String::new()
    } else {
        let items: Vec<String> = via.iter().map(std::string::ToString::to_string).collect();
        format!(" via {}", items.join(","))
    }
}

/// Format a `SignedDuration` as a friendly human-readable duration (e.g. `2d 3h 15m`).
fn format_uptime(td: jiff::SignedDuration) -> String {
    std::time::Duration::try_from(td).ok().map(crate::types::duration::friendly).unwrap_or_default()
}

// ── Trait implementations ─────────────────────────────────────────────

pub fn station_label(
    id: &crate::types::station::Id,
    alias: Option<&crate::types::netrom::Alias>,
) -> String {
    match alias {
        Some(alias) => format!("{id} ({alias})"),
        None => id.to_string(),
    }
}

impl ResponseFormat for command::InfoData {
    fn format(&self) -> String {
        let mut out = station_label(&self.node_id, self.alias.as_ref());
        out.push('\n');
        if !self.info_msg.is_empty() {
            out.push_str(&self.info_msg);
            out.push('\n');
        }
        let _ = writeln!(out, "Sessions: {}", self.session_count);
        out
    }
}

impl ResponseFormat for command::UsersData {
    fn format(&self) -> String {
        let mut out = format!("Sessions: {}\n", self.sessions.len());
        for entry in &self.sessions {
            let on_for = entry.on_for.map_or_else(String::new, |on| {
                format_elapsed(jiff::SignedDuration::try_from(on).unwrap_or_default())
            });
            let doing = entry.doing.clone().unwrap_or_default();
            match &entry.placed {
                Some(placed) => {
                    let _ = writeln!(
                        out,
                        "  {:<34} <--> {placed:<24} {doing:<8} {on_for}",
                        entry.local
                    );
                }
                None => {
                    let _ = writeln!(out, "  {:<34} {doing:<8} {on_for}", entry.local);
                }
            }
        }
        out
    }
}

impl ResponseFormat for [command::LinkedEntry] {
    fn format(&self) -> String {
        let mut out = String::from("Linked Sessions:\n");
        if self.is_empty() {
            out.push_str("  (none)\n");
        } else {
            for e in self {
                let _ = writeln!(out, "  {} -> {}", e.user, e.my_id);
            }
        }
        out
    }
}

impl ResponseFormat for command::MheardDisplay {
    fn format(&self) -> String {
        if self.entries.is_empty() {
            return "MHeard: (none)\n".into();
        }
        let mut out = String::from("MHeard:\n");
        for e in &self.entries {
            let elapsed_secs = self.now.as_second() - e.last_heard.as_second();
            let elapsed = format_elapsed(jiff::SignedDuration::from_secs(elapsed_secs));
            let via = if e.digis.is_empty() { String::new() } else { format_via(&e.digis) };
            let mut line = format!(
                "  {:<10} {:<4} Port={} {} Pkts={}{}",
                e.id,
                e.mode.name(),
                e.port(),
                elapsed,
                e.count,
                via,
            );
            if let Some(locator) = &e.locator {
                let _ = write!(line, " Loc={locator}");
            }
            if let Some(frequency) = &e.frequency {
                let _ = write!(line, " Freq={frequency}");
            }
            out.push_str(&line);
            out.push('\n');
        }
        out
    }
}

impl ResponseFormat for command::MheardExtDisplay {
    fn format(&self) -> String {
        if self.entries.is_empty() {
            return "MHeard: (none)\n".into();
        }
        let tz_name = self.tz.iana_name().unwrap_or("UTC");
        let label = if self.verbose {
            format!("MHeard ({tz_name} verbose):\n")
        } else {
            format!("MHeard ({tz_name}):\n")
        };
        let mut out = label;
        for e in &self.entries {
            let mut line = format!(
                "  {:<10} {:<4} Port={:<4} {}",
                e.id,
                e.mode.name(),
                e.port(),
                e.heard_at(&self.tz)
            );
            if self.verbose {
                let _ = write!(line, " Pkts={}", e.count);
                if !e.digis.is_empty() {
                    line.push_str(&format_via(&e.digis));
                }
                if let Some(locator) = &e.locator {
                    let _ = write!(line, " Loc={locator}");
                }
                if let Some(frequency) = &e.frequency {
                    let _ = write!(line, " Freq={frequency}");
                }
            }
            out.push_str(&line);
            out.push('\n');
        }
        out
    }
}

impl ResponseFormat for command::StatsData {
    fn format(&self) -> String {
        let mut out = String::new();
        let sys = &self.system;
        let _ = writeln!(out, "Uptime: {}", format_uptime(sys.uptime));
        let _ = writeln!(out, "Sessions: {}", sys.sessions);
        out.push_str("Protocol engine: not attached\n");
        out
    }
}

impl ResponseFormat for command::WpResult {
    fn format(&self) -> String {
        match self {
            command::WpResult::Summary { record_count } => {
                format!("WP database: {record_count} records\nUsage: WP <callsign>\n")
            }
            command::WpResult::Found(rec) => {
                let mut out = format!("WP Record for {}:\n", rec.id);
                let _ = writeln!(out, "  Type: {}", rec.wp_type);
                if !rec.name.is_empty() {
                    let _ = writeln!(out, "  Name: {}", rec.name);
                }
                if !rec.homebbs.is_empty() {
                    let _ = writeln!(out, "  Home BBS: {}", rec.homebbs);
                }
                if !rec.qth.is_empty() {
                    let _ = writeln!(out, "  QTH: {}", rec.qth);
                }
                if !rec.zip.is_empty() {
                    let _ = writeln!(out, "  ZIP: {}", rec.zip);
                }
                let _ = writeln!(out, "  Seen: {} times", rec.seen_count);
                out
            }
            command::WpResult::NotFound { query } => {
                format!("WP: {query} not found\n")
            }
        }
    }
}

impl ResponseFormat for command::AprsData {
    fn format(&self) -> String {
        let mut out = format!("APRS: {} stations tracked\n", self.station_count);
        let _ = writeln!(out, "Messages pending: {}", self.messages_pending);
        for st in &self.stations {
            let pos_str = match &st.pos {
                Some((lat, lon)) => format!("{lat:.4},{lon:.4}"),
                None => "n/a".to_string(),
            };
            let range = match st.range {
                Some(range) => format!(" Range={:.1}km/{:03.0}deg", range.km, range.bearing),
                None => String::new(),
            };
            let _ = writeln!(
                out,
                "  {:<10} Pos={} Pkts={} Port={}{range}",
                st.id, pos_str, st.packet_count, st.last_port,
            );
        }
        out
    }
}

impl ResponseFormat for command::DumpData {
    fn format(&self) -> String {
        let mut out = String::from("=== Node State Dump ===\n");
        let _ = writeln!(out, "Call: {}", station_label(&self.node_id, self.alias.as_ref()));
        let _ = writeln!(out, "Sessions: {}", self.session_count);
        let _ = writeln!(out, "MonitorLog: {}", self.monitor_log);
        let _ = writeln!(out, "MHeard: {}", self.mheard_count);
        out.push_str("Protocol engine: not attached\n");

        out.push_str("\n--- Active Sessions ---\n");
        for s in &self.sessions {
            let _ = writeln!(out, "  {} -> {}", s.user, s.my_id);
        }

        out
    }
}

impl ResponseFormat for command::NodesData {
    fn format(&self) -> String {
        let mut out = String::from("Nodes:\n");
        if self.nodes.is_empty() {
            out.push_str("  (none)\n");
        }
        for row in self.nodes.chunks(4) {
            let line: Vec<String> =
                row.iter().map(|node| format!("{:<16}", node.to_string())).collect();
            out.push_str(line.concat().trim_end());
            out.push('\n');
        }
        out
    }
}

impl ResponseFormat for command::NodeRoutes {
    fn format(&self) -> String {
        let mut out = format!("Routes to {}\n", self.node);
        for (i, route) in self.routes.iter().enumerate() {
            let mark = if i == 0 { '>' } else { ' ' };
            let (count, measured) = match route.word {
                crate::types::netrom::routing::Word::Netrom { obsolescence } => {
                    (obsolescence.to_string(), String::new())
                }
                crate::types::netrom::routing::Word::Inp3 { hops, rtt } => {
                    ("-".to_owned(), format!(" INP3 hops {hops} rtt {} ms", rtt.as_millis()))
                }
            };
            let _ = writeln!(
                out,
                "{mark} {} {count} {} {}{measured}",
                route.quality, route.port, route.neighbor
            );
        }
        out
    }
}

impl ResponseFormat for command::LinksData {
    fn format(&self) -> String {
        let mut out = String::from("Links:\n");
        if self.circuits.is_empty() {
            out.push_str("  (none)\n");
        }
        for c in &self.circuits {
            let user = c.user.as_ref().map(|u| format!(" U={u}")).unwrap_or_default();
            let port = c.port.as_ref().map(|p| format!(" P={p}")).unwrap_or_default();
            let way = if c.inbound { "IN" } else { "OUT" };
            let age = format_elapsed(self.now.duration_since(c.opened));
            let _ = writeln!(
                out,
                "{} {} {} {}{user}{port} {way} {age}",
                c.circuit, c.remote, c.local, c.protocol
            );
        }
        out
    }
}

impl ResponseFormat for command::RoutesData {
    fn format(&self) -> String {
        let mut out = String::from("Routes:\n");
        if self.neighbors.is_empty() {
            out.push_str("  (none)\n");
        }
        for entry in &self.neighbors {
            let n = &entry.neighbor;
            let locked = if n.locked { "!" } else { "" };
            let _ = writeln!(out, "{} {} {} {}{locked}", n.port, n.station, n.quality, entry.nodes);
        }
        out
    }
}

impl ResponseFormat for command::NodeCtext {
    fn format(&self) -> String {
        match &self.ctext {
            Some(text) => format!("CTEXT: {text}\n"),
            None => "CTEXT: (not set)\n".into(),
        }
    }
}

impl ResponseFormat for command::FwdStatData {
    fn format(&self) -> String {
        let mut out = String::new();
        let state = if self.enabled { "ON" } else { "OFF" };
        let _ = writeln!(out, "AutoFWD: {state}");
        let _ = writeln!(out, "Tracked destinations: {}", self.destinations.len());

        if self.destinations.is_empty() {
            return out;
        }

        out.push('\n');
        for dst in &self.destinations {
            let _ = write!(out, "Dest: {}", dst.dst);
            if let Some(ref sp) = dst.selected_partner {
                let _ = write!(out, "  (selected: {sp})");
            }
            out.push('\n');

            if dst.partners.is_empty() {
                out.push_str("  (no partners)\n");
            } else {
                out.push_str("  Partner      Avg RTT  Success  Fail  Rate    Hops  Bytes\n");
                for p in &dst.partners {
                    let total = p.success_count + p.fail_count;
                    let rate = if total > 0 {
                        format!("{:.0}%", f64::from(p.success_count) / f64::from(total) * 100.0)
                    } else {
                        "-".into()
                    };
                    let _ = writeln!(
                        out,
                        "  {:<12} {:>5}ms  {:>5}    {:>4}  {:>4}  {:>4}  {}",
                        p.id,
                        p.avg_rtt.as_millis(),
                        p.success_count,
                        p.fail_count,
                        rate,
                        p.hops,
                        p.total_bytes,
                    );
                }
            }
        }
        out
    }
}

// Blanket impl: Vec<T> delegates to the slice impl when available.
impl<T> ResponseFormat for Vec<T>
where
    [T]: ResponseFormat,
{
    fn format(&self) -> String {
        self.as_slice().format()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_aprs_status_names_each_station_with_its_range_when_known() {
        let id = |s: &str| crate::types::station::Id::parse(s).unwrap();
        let data = command::AprsData {
            station_count: 2,
            messages_pending: 1,
            stations: vec![
                command::AprsStation {
                    id: id("W1AW"),
                    pos: Some((41.71, -72.73)),
                    range: Some(uaprsd::geo::Range { km: 12.34, bearing: 245.6 }),
                    packet_count: 42,
                    last_port: "vhf0".into(),
                },
                command::AprsStation {
                    id: id("N0POS"),
                    pos: None,
                    range: None,
                    packet_count: 1,
                    last_port: "vhf0".into(),
                },
            ],
        };
        assert_eq!(
            data.format(),
            "APRS: 2 stations tracked\nMessages pending: 1\n  W1AW       Pos=41.7100,-72.7300 Pkts=42 Port=vhf0 Range=12.3km/246deg\n  N0POS      Pos=n/a Pkts=1 Port=vhf0\n"
        );
    }

    use crate::apps::command::UserEntry;
    use crate::types::station;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    #[test]
    fn users_with_a_placed_call() {
        let data = command::UsersData {
            sessions: vec![UserEntry {
                local: "KZ2X (Telnet 127.0.0.1:42466)".into(),
                placed: Some("VK2DOT (AX.25 port 1)".into()),
                doing: Some("call".into()),
                on_for: Some(std::time::Duration::from_secs(3 * 3600 + 4 * 60 + 5)),
            }],
        };
        assert_eq!(
            data.format(),
            "Sessions: 1\n  KZ2X (Telnet 127.0.0.1:42466)      \
             <--> VK2DOT (AX.25 port 1)    call     03:04:05\n"
        );
    }

    #[test]
    fn a_session_says_how_long_it_has_been_on() {
        let data = command::UsersData {
            sessions: vec![UserEntry {
                local: "KZ2X (Telnet 127.0.0.1:42466)".into(),
                placed: None,
                doing: Some("BBS".into()),
                on_for: Some(std::time::Duration::from_secs(61)),
            }],
        };
        assert_eq!(
            data.format(),
            "Sessions: 1\n  KZ2X (Telnet 127.0.0.1:42466)      BBS      00:01:01\n",
            "what they are doing, beside how long they have been on"
        );
    }

    #[test]
    fn users_empty() {
        let data = command::UsersData { sessions: vec![] };
        assert_eq!(data.format(), "Sessions: 0\n");
    }

    #[test]
    fn node_ctext_set() {
        let data = command::NodeCtext { ctext: Some("Welcome".into()) };
        assert_eq!(data.format(), "CTEXT: Welcome\n");
    }

    #[test]
    fn node_ctext_not_set() {
        let data = command::NodeCtext { ctext: None };
        assert_eq!(data.format(), "CTEXT: (not set)\n");
    }

    #[test]
    fn wp_not_found() {
        let data = command::WpResult::NotFound { query: "N0CALL".into() };
        let text = data.format();
        assert!(text.contains("N0CALL not found"));
    }

    #[test]
    fn wp_summary() {
        let data = command::WpResult::Summary { record_count: 42 };
        let text = data.format();
        assert!(text.contains("42 records"));
    }

    #[test]
    fn fwdstat_disabled_empty() {
        let data = command::FwdStatData { enabled: false, destinations: vec![] };
        let text = data.format();
        assert_eq!(text, "AutoFWD: OFF\nTracked destinations: 0\n");
    }

    #[test]
    fn fwdstat_enabled_with_destinations() {
        use crate::types::fwd_history::{DestinationHistory, PartnerStats};
        let data = command::FwdStatData {
            enabled: true,
            destinations: vec![DestinationHistory {
                dst: "NOAM".into(),
                partners: vec![PartnerStats {
                    id: id("N7LEM-5"),
                    last_rtt: Duration::from_millis(150),
                    avg_rtt: Duration::from_millis(120),
                    last_attempt: jiff::Timestamp::from_second(1000).unwrap(),
                    success_count: 10,
                    fail_count: 2,
                    total_bytes: 4096,
                    hops: 3,
                    last_updated: jiff::Timestamp::from_second(1000).unwrap(),
                }],
                selected_partner: Some(id("N7LEM-5")),
                last_auto_select: jiff::Timestamp::from_second(900).unwrap(),
            }],
        };
        let text = data.format();
        assert_eq!(
            text,
            "AutoFWD: ON\n\
             Tracked destinations: 1\n\
             \n\
             Dest: NOAM  (selected: N7LEM-5)\n\
             \x20 Partner      Avg RTT  Success  Fail  Rate    Hops  Bytes\n\
             \x20 N7LEM-5        120ms     10       2   83%     3  4096\n"
        );
    }

    // ── StatsData uptime ──────────────────────────────────────────

    // ── format_elapsed ─────────────────────────────────────────────

    #[test]
    fn elapsed_zero() {
        assert_eq!(format_elapsed(jiff::SignedDuration::ZERO), "00:00:00");
    }

    #[test]
    fn elapsed_sub_hour() {
        assert_eq!(format_elapsed(jiff::SignedDuration::from_secs(3661)), "01:01:01");
    }

    #[test]
    fn elapsed_over_24h() {
        assert_eq!(format_elapsed(jiff::SignedDuration::from_secs(90061)), "25:01:01");
    }

    #[test]
    fn elapsed_negative_clamps() {
        assert_eq!(format_elapsed(jiff::SignedDuration::from_secs(-100)), "00:00:00");
    }

    // ── MheardExtDisplay ────────────────────────────────────────────

    fn mheard_entry(call: &str, port: &str) -> command::MheardEntry {
        command::MheardEntry {
            id: id(call),
            port: Some(port.to_owned()),
            last_heard: "2026-03-04T14:30:00Z".parse::<jiff::Timestamp>().unwrap(),
            count: 42,
            mode: crate::types::mheard::Mode::Packet,
            digis: vec![],
            frequency: None,
            locator: None,
        }
    }

    #[test]
    fn mheard_ext_empty() {
        let data = command::MheardExtDisplay {
            entries: vec![],
            tz: jiff::tz::TimeZone::UTC,
            verbose: false,
        };
        assert_eq!(data.format(), "MHeard: (none)\n");
    }

    #[test]
    fn mheard_ext_utc_brief() {
        let data = command::MheardExtDisplay {
            entries: vec![mheard_entry("N7LEM", "vhf0")],
            tz: jiff::tz::TimeZone::UTC,
            verbose: false,
        };
        assert_eq!(
            data.format(),
            "MHeard (UTC):\n  N7LEM      pkt  Port=vhf0 2026-03-04 14:30:00\n"
        );
    }

    #[test]
    fn mheard_ext_utc_verbose_with_digis() {
        let mut entry = mheard_entry("N7LEM", "vhf0");
        entry.digis = vec![id("W1AW"), id("K1ABC")];
        let data = command::MheardExtDisplay {
            entries: vec![entry],
            tz: jiff::tz::TimeZone::UTC,
            verbose: true,
        };
        assert_eq!(
            data.format(),
            "MHeard (UTC verbose):\n  N7LEM      pkt  Port=vhf0 2026-03-04 14:30:00 Pkts=42 via W1AW,K1ABC\n",
        );
    }

    #[test]
    fn mheard_ext_named_tz() {
        let data = command::MheardExtDisplay {
            entries: vec![mheard_entry("N7LEM", "vhf0")],
            tz: jiff::tz::TimeZone::get("US/Eastern").unwrap(),
            verbose: false,
        };
        // 2026-03-04 is before spring-forward (Mar 8), so EST = UTC-5.
        assert_eq!(
            data.format(),
            "MHeard (US/Eastern):\n  N7LEM      pkt  Port=vhf0 2026-03-04 09:30:00\n",
        );
    }
    #[test]
    fn a_column_is_cut_by_what_it_shows_not_by_its_bytes() {
        assert_eq!(cut("N7LEM", 10), "N7LEM");
        assert_eq!(cut("abcdefghijkl", 10), "abcdefghij");
        assert_eq!(cut("日本語の件名", 5), "日本");
        assert_eq!(cut("übung", 2), "üb");
    }
}
