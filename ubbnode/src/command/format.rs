// SPDX-License-Identifier: ISC

//! Text formatting for structured command responses.
//!
//! The [`ResponseFormat`] trait provides a uniform `.format()` method on each
//! response data type produced by [`crate::command`].  This is the
//! output-side symmetric counterpart to the parser
//! (`&str → parse() → Command`): structured data flows out of the core and
//! each type renders itself as plain text for text-based transports (telnet,
//! SSH, radio).  HTTP pages consume the structured data directly via maud
//! templates and do not use this trait.

use crate::command;
use std::fmt::Write as _;

use unicode_width::UnicodeWidthChar;

/// A list of message headers as the BBS shows it, or "No messages."
pub(crate) fn message_list(headers: &[urf::types::message::Header]) -> String {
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
            cut(&h.from.to_string(), 10),
            cut(&h.dst.to_string(), 10),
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
/// Each concrete response type from [`crate::command`] implements this
/// trait independently, forming the output-side boundary adapter symmetric
/// to the input-side parser.
pub(crate) trait ResponseFormat {
    /// Produce a plain-text rendering suitable for BBS/terminal transports.
    fn format(&self) -> String;
}

// ── Helpers ───────────────────────────────────────────────────────────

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
fn heard_at(entry: &urf::types::mheard::Entry, tz: &jiff::tz::TimeZone) -> String {
    entry.last_heard.to_zoned(tz.clone()).strftime("%Y-%m-%d %H:%M:%S").to_string()
}

fn format_uptime(td: jiff::SignedDuration) -> String {
    std::time::Duration::try_from(td).ok().map(urf::types::duration::friendly).unwrap_or_default()
}

// ── Trait implementations ─────────────────────────────────────────────

impl ResponseFormat for command::InfoData {
    fn format(&self) -> String {
        let mut out = urf::types::netrom::label(&self.node_id, self.alias.as_ref());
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
            let on_for = urf::types::duration::elapsed(
                jiff::SignedDuration::try_from(entry.on_for).unwrap_or_default(),
            );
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
                let _ = writeln!(out, "  {} -> {}", e.caller, e.called);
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
            let elapsed = urf::types::duration::elapsed(self.now.duration_since(e.last_heard));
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
                heard_at(e, &self.tz)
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
        let _ = writeln!(out, "packetd: {}", self.packetd);
        out
    }
}

impl ResponseFormat for command::WpResult {
    fn format(&self) -> String {
        match self {
            Self::Summary { record_count } => {
                format!("WP database: {record_count} records\nUsage: WP <callsign>\n")
            }
            Self::Found(rec) => {
                let mut out = format!("WP Record for {}:\n", rec.id);
                let _ = writeln!(out, "  Type: {}", rec.wp_type);
                if !rec.name.is_empty() {
                    let _ = writeln!(out, "  Name: {}", rec.name);
                }
                if let Some(homebbs) = &rec.homebbs {
                    let _ = writeln!(out, "  Home BBS: {homebbs}");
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
            Self::NotFound { call } => {
                format!("WP: {call} not found\n")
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
                st.id,
                pos_str,
                st.packet_count,
                st.last_port.as_deref().unwrap_or_default(),
            );
        }
        out
    }
}

impl ResponseFormat for command::DumpData {
    fn format(&self) -> String {
        let mut out = String::from("=== Node State Dump ===\n");
        let _ = writeln!(
            out,
            "Call: {}",
            urf::types::netrom::label(&self.node_id, self.alias.as_ref())
        );
        let _ = writeln!(out, "Sessions: {}", self.session_count);
        let _ = writeln!(out, "MonitorLog: {}", self.monitor_log);
        let _ = writeln!(out, "MHeard: {}", self.mheard_count);
        let _ = writeln!(out, "packetd: {}", self.packetd);

        out.push_str("\n--- Active Sessions ---\n");
        for s in &self.sessions {
            let _ = writeln!(out, "  {} -> {}", s.caller, s.service);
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
                urf::types::netrom::routing::Word::Netrom { obsolescence } => {
                    (obsolescence.to_string(), String::new())
                }
                urf::types::netrom::routing::Word::Inp3 { hops, rtt } => {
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
            let age = urf::types::duration::elapsed(self.now.duration_since(c.opened));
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
                    let rate = p
                        .success_rate()
                        .map_or_else(|| "-".into(), |rate| format!("{:.0}%", rate * 100.0));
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
    fn stats_say_the_uptime_the_sessions_and_packetd() {
        let data = command::StatsData {
            system: command::SystemStats {
                uptime: jiff::SignedDuration::from_secs(5400),
                sessions: 2,
            },
            packetd: urf::packetd::Attachment::Attached { listeners: 3, circuits: 1 },
        };
        assert_eq!(
            data.format(),
            "Uptime: 1h 30m\nSessions: 2\npacketd: attached: 3 listener(s), 1 circuit(s)\n"
        );
    }

    #[test]
    fn the_aprs_status_names_each_station_with_its_range_when_known() {
        let id = |s: &str| urf::types::station::Id::parse(s).unwrap();
        let data = command::AprsData {
            station_count: 2,
            messages_pending: 1,
            stations: vec![
                command::AprsStation {
                    id: id("W1AW"),
                    pos: Some((41.71, -72.73)),
                    range: Some(urf::aprs::geo::Range { km: 12.34, bearing: 245.6 }),
                    packet_count: 42,
                    last_port: Some(urf::types::port::Name::parse("vhf0").unwrap()),
                },
                command::AprsStation {
                    id: id("N0POS"),
                    pos: None,
                    range: None,
                    packet_count: 1,
                    last_port: Some(urf::types::port::Name::parse("vhf0").unwrap()),
                },
            ],
        };
        assert_eq!(
            data.format(),
            "APRS: 2 stations tracked\nMessages pending: 1\n  W1AW       Pos=41.7100,-72.7300 Pkts=42 Port=vhf0 Range=12.3km/246deg\n  N0POS      Pos=n/a Pkts=1 Port=vhf0\n"
        );
    }

    use crate::command::UserEntry;
    use urf::types::station;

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
                on_for: std::time::Duration::from_secs(3 * 3600 + 4 * 60 + 5),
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
                on_for: std::time::Duration::from_secs(61),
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
        let data = command::WpResult::NotFound { call: station::Callsign::of("N0CALL").unwrap() };
        assert_eq!(data.format(), "WP: N0CALL not found\n");
    }

    #[test]
    fn wp_summary() {
        let data = command::WpResult::Summary { record_count: 42 };
        assert_eq!(data.format(), "WP database: 42 records\nUsage: WP <callsign>\n");
    }

    #[test]
    fn fwdstat_disabled_empty() {
        let data = command::FwdStatData { enabled: false, destinations: vec![] };
        let text = data.format();
        assert_eq!(text, "AutoFWD: OFF\nTracked destinations: 0\n");
    }

    #[test]
    fn fwdstat_enabled_with_destinations() {
        use urf::types::fwd_history::DestinationHistory;
        use urf::types::fwd_history::PartnerStats;
        let data = command::FwdStatData {
            enabled: true,
            destinations: vec![DestinationHistory {
                dst: "NOAM".into(),
                partners: vec![PartnerStats {
                    id: id("N7LEM-5"),
                    avg_rtt: Duration::from_millis(120),
                    success_count: 10,
                    fail_count: 2,
                    total_bytes: 4096,
                    hops: 3,
                }],
                selected_partner: Some(id("N7LEM-5")),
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
        assert_eq!(urf::types::duration::elapsed(jiff::SignedDuration::ZERO), "00:00:00");
    }

    #[test]
    fn elapsed_sub_hour() {
        assert_eq!(
            urf::types::duration::elapsed(jiff::SignedDuration::from_secs(3661)),
            "01:01:01"
        );
    }

    #[test]
    fn elapsed_over_24h() {
        assert_eq!(
            urf::types::duration::elapsed(jiff::SignedDuration::from_secs(90061)),
            "25:01:01"
        );
    }

    #[test]
    fn elapsed_negative_clamps() {
        assert_eq!(
            urf::types::duration::elapsed(jiff::SignedDuration::from_secs(-100)),
            "00:00:00"
        );
    }

    // ── MheardExtDisplay ────────────────────────────────────────────

    fn mheard_entry(call: &str, port: &str) -> urf::types::mheard::Entry {
        urf::types::mheard::Entry {
            id: id(call),
            port: Some(urf::types::port::Name::parse(port).unwrap()),
            last_heard: "2026-03-04T14:30:00Z".parse::<jiff::Timestamp>().unwrap(),
            count: 42,
            mode: urf::types::mheard::Mode::Packet,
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
