// SPDX-License-Identifier: ISC

//! Text formatting for structured command responses.
//!
//! The [`ResponseFormat`] trait gives each response type in
//! [`crate::command`] a `.format()` method, which renders it as plain text
//! for text-based transports (telnet, SSH, radio).

use crate::command;
use bstr::BString;
use std::fmt::Write as _;
use urf_mail::octets;

/// Render a structured command response as plain text.
pub(crate) trait ResponseFormat {
    /// Produce a plain-text rendering suitable for BBS/terminal transports.
    fn format(&self) -> BString;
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

fn heard_at(entry: &urf::stationd::heard::Entry, tz: &jiff::tz::TimeZone) -> String {
    entry.last_heard.to_zoned_datetime(tz.clone()).strftime("%Y-%m-%d %H:%M:%S").to_string()
}

/// Format a `SignedDuration` as a friendly human-readable duration (e.g. `2d 3h 15m`).
fn format_age(td: jiff::SignedDuration) -> String {
    std::time::Duration::try_from(td).ok().map(urf::duration::friendly).unwrap_or_default()
}

impl ResponseFormat for command::InfoData {
    fn format(&self) -> BString {
        let mut out = urf::netrom::label(&self.node_id, self.alias.as_ref());
        out.push('\n');
        if !self.info_msg.is_empty() {
            out.push_str(&self.info_msg);
            out.push('\n');
        }
        let _ = writeln!(out, "Sessions: {}", self.session_count);
        out.into()
    }
}

impl ResponseFormat for command::UsersData {
    fn format(&self) -> BString {
        let mut out = format!("Sessions: {}\n", self.sessions.len());
        for entry in &self.sessions {
            let on_for = urf::duration::elapsed(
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
        out.into()
    }
}

impl ResponseFormat for [command::LinkedEntry] {
    fn format(&self) -> BString {
        let mut out = String::from("Linked Sessions:\n");
        if self.is_empty() {
            out.push_str("  (none)\n");
        } else {
            for e in self {
                let _ = writeln!(out, "  {} -> {}", e.caller, e.called);
            }
        }
        out.into()
    }
}

impl ResponseFormat for command::MheardDisplay {
    fn format(&self) -> BString {
        if self.entries.is_empty() {
            return "MHeard: (none)\n".into();
        }
        let mut out = String::from("MHeard:\n");
        for e in &self.entries {
            let elapsed = urf::duration::elapsed(self.now.duration_since(e.last_heard));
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
        out.into()
    }
}

impl ResponseFormat for command::MheardExtDisplay {
    fn format(&self) -> BString {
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
        out.into()
    }
}

impl ResponseFormat for command::StatsData {
    fn format(&self) -> BString {
        let mut out = String::new();
        let sys = &self.system;
        let uptime = sys.uptime.map_or_else(|| "unknown".to_owned(), format_age);
        let _ = writeln!(out, "Uptime: {uptime}");
        let _ = writeln!(out, "Session age: {}", format_age(sys.session_age));
        let _ = writeln!(out, "Sessions: {}", sys.sessions);
        let _ = writeln!(out, "packetd: {}", self.packetd);
        out.into()
    }
}

impl ResponseFormat for command::WpResult {
    fn format(&self) -> BString {
        match self {
            Self::Summary { record_count } => {
                format!("WP database: {record_count} records\nUsage: WP <callsign>\n").into()
            }
            Self::Found(rec) => {
                let known = |label: &str, text: &[u8]| {
                    if text.is_empty() {
                        BString::default()
                    } else {
                        octets::between(&format!("  {label}: "), text, "\n")
                    }
                };
                bstr::concat([
                    format!("WP Record for {}:\n  Type: {}\n", rec.id, rec.wp_type).into(),
                    known("Name", &rec.name),
                    known("Home BBS", rec.homebbs.as_deref().unwrap_or_default()),
                    known("QTH", &rec.qth),
                    known("ZIP", &rec.zip),
                    format!("  Seen: {} times\n", rec.seen_count).into(),
                ])
                .into()
            }
            Self::NotFound { call } => format!("WP: {call} not found\n").into(),
        }
    }
}

impl ResponseFormat for command::AprsData {
    fn format(&self) -> BString {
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
        out.into()
    }
}

impl ResponseFormat for command::DumpData {
    fn format(&self) -> BString {
        let mut out = String::from("=== Node State Dump ===\n");
        let _ = writeln!(out, "Call: {}", urf::netrom::label(&self.node_id, self.alias.as_ref()));
        let _ = writeln!(out, "Sessions: {}", self.session_count);
        let _ = match self.mheard_count {
            Some(count) => writeln!(out, "MHeard: {count}"),
            None => writeln!(out, "MHeard: not available"),
        };
        let _ = writeln!(out, "packetd: {}", self.packetd);

        out.push_str("\n--- Active Sessions ---\n");
        for s in &self.sessions {
            let _ = writeln!(out, "  {} -> {}", s.caller, s.service);
        }

        out.into()
    }
}

pub(crate) fn section(heading: &str, rows: &[String]) -> BString {
    if rows.is_empty() {
        return format!("{heading}\n  (none)\n").into();
    }
    format!("{heading}\n{}\n", rows.join("\n")).into()
}

impl command::NodesData {
    pub(crate) fn rows(&self) -> Vec<String> {
        let row = |nodes: &[command::NodeName]| {
            let names: Vec<String> =
                nodes.iter().map(|node| format!("{:<16}", node.to_string())).collect();
            names.join(" ").trim_end().to_owned()
        };
        self.nodes.chunks(4).map(row).collect()
    }
}

impl ResponseFormat for command::NodesData {
    fn format(&self) -> BString {
        section("Nodes:", &self.rows())
    }
}

impl ResponseFormat for command::NodeRoutes {
    fn format(&self) -> BString {
        use urf::netrom::routing::Word;
        let mut out = format!("Routes to {}\n", self.node);
        for (i, route) in self.routes.iter().enumerate() {
            let mark = if i == 0 { '>' } else { ' ' };
            let (count, measured) = match route.word {
                Word::Netrom { obsolescence } => (obsolescence.to_string(), String::new()),
                Word::Inp3 { hops, rtt } => {
                    ("-".to_owned(), format!(" INP3 hops {hops} rtt {} ms", rtt.as_millis()))
                }
            };
            let _ = writeln!(
                out,
                "{mark} {} {count} {} {}{measured}",
                route.quality, route.port, route.neighbor
            );
        }
        out.into()
    }
}

impl ResponseFormat for command::LinksData {
    fn format(&self) -> BString {
        let mut out = String::from("Links:\n");
        if self.circuits.is_empty() {
            out.push_str("  (none)\n");
        }
        for c in &self.circuits {
            let user = c.user.as_ref().map(|u| format!(" U={u}")).unwrap_or_default();
            let port = c.port.as_ref().map(|p| format!(" P={p}")).unwrap_or_default();
            let way = if c.inbound { "IN" } else { "OUT" };
            let age = urf::duration::elapsed(self.now.duration_since(c.opened));
            let _ = writeln!(
                out,
                "{} {} {} {}{user}{port} {way} {age}",
                c.circuit, c.remote, c.local, c.protocol
            );
        }
        out.into()
    }
}

impl command::RoutesData {
    pub(crate) fn rows(&self) -> Vec<String> {
        let row = |entry: &command::NeighborEntry| {
            let n = &entry.neighbor;
            let locked = if n.locked { "!" } else { "" };
            format!("{} {} {} {}{locked}", n.port, n.station, n.quality, entry.nodes)
        };
        self.neighbors.iter().map(row).collect()
    }
}

impl ResponseFormat for command::RoutesData {
    fn format(&self) -> BString {
        section("Routes:", &self.rows())
    }
}

impl ResponseFormat for command::NodeCtext {
    fn format(&self) -> BString {
        match &self.ctext {
            Some(text) => format!("CTEXT: {text}\n").into(),
            None => "CTEXT: (not set)\n".into(),
        }
    }
}

impl ResponseFormat for command::FwdStatData {
    fn format(&self) -> BString {
        let state = if self.enabled { "ON" } else { "OFF" };
        let tracked = self.destinations.len();
        let mut out = format!("AutoFWD: {state}\nTracked destinations: {tracked}\n").into_bytes();
        if !self.destinations.is_empty() {
            out.push(b'\n');
        }
        for dst in &self.destinations {
            let selected = dst.selected_partner.as_ref();
            let selected = selected.map(|partner| format!("  (selected: {partner})"));
            let ends = selected.unwrap_or_default() + "\n";
            out.extend_from_slice(&octets::between("Dest: ", &dst.dst, &ends));
            out.extend_from_slice(partners(&dst.partners).as_bytes());
        }
        out.into()
    }
}

fn partners(partners: &[messagesd_client::fwd_history::PartnerStats]) -> String {
    if partners.is_empty() {
        return "  (no partners)\n".to_owned();
    }
    let mut out = String::from("  Partner      Avg RTT  Success  Fail  Rate    Hops  Bytes\n");
    for p in partners {
        let rate =
            p.success_rate().map_or_else(|| "-".into(), |rate| format!("{:.0}%", rate * 100.0));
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
    out
}

impl<T> ResponseFormat for Vec<T>
where
    [T]: ResponseFormat,
{
    fn format(&self) -> BString {
        self.as_slice().format()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn stats_say_how_long_the_station_is_up_the_age_of_the_session_the_sessions_and_packetd() {
        let mut data = command::StatsData {
            system: command::SystemStats {
                uptime: Some(jiff::SignedDuration::from_hours(76)),
                session_age: jiff::SignedDuration::from_secs(5400),
                sessions: 2,
            },
            packetd: urf::packetd::Attachment::Attached { listeners: 3, circuits: 1 },
        };
        assert_eq!(
            data.format(),
            "Uptime: 3d 4h\nSession age: 1h 30m\nSessions: 2\n\
             packetd: attached: 3 listener(s), 1 circuit(s)\n"
        );
        data.system.uptime = None;
        assert_eq!(
            data.format(),
            "Uptime: unknown\nSession age: 1h 30m\nSessions: 2\n\
             packetd: attached: 3 listener(s), 1 circuit(s)\n"
        );
    }

    #[test]
    fn the_aprs_status_names_each_station_with_its_range_when_known() {
        let id = |s: &str| s.parse::<urf::station::Id>().unwrap();
        let data = command::AprsData {
            station_count: 2,
            messages_pending: 1,
            stations: vec![
                command::AprsStation {
                    id: id("W1AW"),
                    pos: Some((41.71, -72.73)),
                    range: Some(aprsd_client::geo::Range { km: 12.34, bearing: 245.6 }),
                    packet_count: 42,
                    last_port: Some("vhf0".parse::<urf::port::Name>().unwrap()),
                },
                command::AprsStation {
                    id: id("N0POS"),
                    pos: None,
                    range: None,
                    packet_count: 1,
                    last_port: Some("vhf0".parse::<urf::port::Name>().unwrap()),
                },
            ],
        };
        assert_eq!(
            data.format(),
            "APRS: 2 stations tracked\nMessages pending: 1\n  W1AW       Pos=41.7100,-72.7300 Pkts=42 Port=vhf0 Range=12.3km/246deg\n  N0POS      Pos=n/a Pkts=1 Port=vhf0\n"
        );
    }

    use crate::command::UserEntry;
    use urf::station;

    fn id(s: &str) -> station::Id {
        s.parse().unwrap()
    }

    fn node(alias: &str, station: &str) -> command::NodeName {
        command::NodeName {
            alias: Some(urf::netrom::Alias::parse(alias).unwrap()),
            station: id(station),
        }
    }

    #[test]
    fn a_node_whose_name_fills_its_column_is_apart_from_the_next() {
        let data = command::NodesData {
            nodes: vec![
                node("SMWRMS", "KC3SMW-10"),
                node("TAEBBS", "KB1TAE-2"),
                node("TAECHT", "KB1TAE-4"),
                node("TAENOD", "KB1TAE-15"),
                node("TDKNOD", "PD0TDK-8"),
                node("TLKCGR", "VE3CGR-12"),
                node("TOPBBS", "NG1P-1"),
            ],
        };
        assert_eq!(
            data.format(),
            "Nodes:\n\
             SMWRMS:KC3SMW-10 TAEBBS:KB1TAE-2  TAECHT:KB1TAE-4  TAENOD:KB1TAE-15\n\
             TDKNOD:PD0TDK-8  TLKCGR:VE3CGR-12 TOPBBS:NG1P-1\n"
        );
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
    fn wp_found_shows_the_octets_of_the_record() {
        let data = command::WpResult::Found(command::WpRecord {
            id: "KZ2X".parse::<station::Id>().unwrap(),
            wp_type: userd_client::wp::Type::User,
            name: b"Ren\xE9".into(),
            homebbs: urf_mail::message::At::new(b"M\xDCLLER"),
            qth: b"Tr\xE8s loin".into(),
            zip: b"\xFC8".into(),
            seen_count: 3,
        });
        assert_eq!(
            data.format(),
            b"WP Record for KZ2X:\n  Type: U\n  Name: Ren\xE9\n  Home BBS: M\xDCLLER\n  \
              QTH: Tr\xE8s loin\n  ZIP: \xFC8\n  Seen: 3 times\n"
        );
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
        use messagesd_client::fwd_history::{DestinationHistory, PartnerStats};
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

    #[test]
    fn elapsed_zero() {
        assert_eq!(urf::duration::elapsed(jiff::SignedDuration::ZERO), "00:00:00");
    }

    #[test]
    fn elapsed_sub_hour() {
        assert_eq!(urf::duration::elapsed(jiff::SignedDuration::from_secs(3661)), "01:01:01");
    }

    #[test]
    fn elapsed_over_24h() {
        assert_eq!(urf::duration::elapsed(jiff::SignedDuration::from_secs(90061)), "25:01:01");
    }

    #[test]
    fn elapsed_negative_clamps() {
        assert_eq!(urf::duration::elapsed(jiff::SignedDuration::from_secs(-100)), "00:00:00");
    }

    fn mheard_entry(call: &str, port: &str) -> urf::stationd::heard::Entry {
        urf::stationd::heard::Entry {
            id: id(call),
            port: Some(port.parse::<urf::port::Name>().unwrap()),
            last_heard: "2026-03-04T14:30:00Z".parse::<jiff::Timestamp>().unwrap(),
            count: 42,
            mode: urf::stationd::heard::Mode::Packet,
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
}
