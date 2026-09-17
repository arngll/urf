// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! HTML page generators for the web UI.
//!
//! Each function generates a complete HTML page using maud compile-time
//! templates with automatic escaping.  Pages are self-contained
//! (inline CSS, no external deps).

use crate::core::sessions::{SessionDisplayEntry, SessionRecord};
use maud::{Markup, PreEscaped, html};

use super::layout;

// ---------------------------------------------------------------------------
// Typed data structures for pages that accept data from route handlers
// ---------------------------------------------------------------------------

/// Entry for the mail summary page.
#[derive(Debug, Clone)]
pub struct MailListEntry {
    pub id: u32,
    pub msg_type: String,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub status: String,
}

/// Entry for the WP summary page.
#[derive(Debug, Clone)]
pub struct WpEntry {
    pub callsign: String,
    pub wp_type: String,
    pub homebbs: String,
    pub name: String,
    pub qth: String,
    pub seen_count: u32,
}

/// Entry for the profiles summary page.
#[derive(Debug, Clone)]
pub struct ProfileEntry {
    pub call: String,
    pub name: String,
    pub homebbs: String,
    pub qth: String,
    pub zip: String,
    pub flags: String,
}

/// Entry for the main APRS station overview.
#[derive(Debug, Clone)]
pub struct AprsEntry {
    pub call: String,
    pub position: String,
    pub packet_count: u32,
    pub last_port: u16,
    pub comment: String,
}

/// Entry for the monitor page.
#[derive(Debug, Clone)]
pub struct MonitorEntry {
    pub port: u16,
    pub direction: &'static str,
    pub frame_type: String,
    pub detail: String,
}

/// Entry for the chat rooms page.
#[derive(Debug, Clone)]
pub struct ChatRoomEntry {
    pub name: String,
    pub user_count: usize,
}

/// Entry for the chat messages page.
#[derive(Debug, Clone)]
pub struct ChatMessageEntry {
    pub formatted: String,
}

// ---------------------------------------------------------------------------
// Station pages (accept typed display data)
// ---------------------------------------------------------------------------

pub fn page_index(
    alias: &str,
    call: &str,
    session_count: usize,
    engine: Result<&crate::core::transport::Status, &crate::core::transport::ReadError>,
) -> Markup {
    let engine = match engine {
        Ok(status) => format!(
            "attached: {} listener(s), {} circuit(s)",
            status.listeners.len(),
            status.circuits.len()
        ),
        Err(crate::core::transport::ReadError::NoBackend) => "not attached".to_owned(),
        Err(crate::core::transport::ReadError::Failed(reason)) => format!("out of reach: {reason}"),
    };
    let body = html! {
        h1 { (call) " (" (alias) ")" }
        p { "usrv Station" }
        table {
            tr { td { "Sessions" } td { (session_count) } }
            tr { td { "Protocol engine" } td { (engine) } }
        }
    };
    layout::page("Home", call, body)
}

pub fn page_users(call: &str, sessions: &[SessionDisplayEntry]) -> Markup {
    let session_count: usize =
        sessions.iter().filter(|e| !e.record.user.to_string().trim().is_empty()).count();

    let body = html! {
        h2 { "Users (" (session_count) " sessions)" }
        table {
            tr { th { "Left" } th { "Circuit" } th { "Port" } th { "Q" } th {} th { "Q" } th { "Right" } }
            @if session_count == 0 {
                tr { td colspan="7" { "(none)" } }
            } @else {
                @for entry in sessions {
                    @let session = &entry.record;
                    @if !session.user.to_string().trim().is_empty() {
                        @let lhs = format_circuit_html(session);
                        @if let Some(partner_key) = session.crosslink {
                            @let partner = sessions.iter().find(|e| e.key == partner_key);
                            @if let Some(partner_entry) = partner {
                                @let partner = &partner_entry.record;
                                @let arrow = if partner.state.is_connected() { "<-->" } else { "<~~>" };
                                @let rhs = format_circuit_html(partner);
                                tr {
                                    td { (lhs) }
                                    td { (engine_circuit(session)) }
                                    td { (engine_port(session)) }
                                    td { (session.stats.tx_pending()) }
                                    td { (arrow) }
                                    td { (partner.stats.tx_pending()) }
                                    td { (rhs) }
                                }
                            } @else {
                                tr {
                                    td { (lhs) }
                                    td { (engine_circuit(session)) }
                                    td { (engine_port(session)) }
                                    td { (session.stats.tx_pending()) }
                                    td {}
                                    td {}
                                    td {}
                                }
                            }
                        } @else {
                            tr {
                                td { (lhs) }
                                td { (engine_circuit(session)) }
                                td { (engine_port(session)) }
                                td { (session.stats.tx_pending()) }
                                td {}
                                td {}
                                td {}
                            }
                        }
                    }
                }
            }
        }
    };
    layout::page("Users", call, body)
}

fn engine_circuit(session: &SessionRecord) -> String {
    session.circuit.map(|c| c.to_string()).unwrap_or_default()
}

fn engine_port(session: &SessionRecord) -> String {
    session.port.map(|p| p.to_string()).unwrap_or_default()
}

/// Format a session description for the web UI USERS page.
fn format_circuit_html(session: &SessionRecord) -> String {
    use crate::core::sessions::Origin;
    use crate::core::transport::Protocol;
    let user = session.user.to_string();
    let with_remote = |name: &str| match &session.remote {
        Some(remote) => format!("{name}({remote} {user})"),
        None => format!("{name}({user})"),
    };
    match session.origin {
        Origin::Terminal => format!("Terminal({user})"),
        Origin::Engine(Protocol::Ax25) => format!("Uplink({user})"),
        Origin::Engine(Protocol::Netrom | Protocol::Inp3) => with_remote("Circuit"),
        Origin::Engine(Protocol::Rose) => with_remote("ROSE"),
        Origin::Engine(Protocol::Telnet) => with_remote("Telnet"),
        Origin::Engine(Protocol::Ssh) => with_remote("SSH"),
        Origin::Engine(Protocol::Sftp) => with_remote("SFTP"),
    }
}

pub fn page_mheard(mheard: &crate::store::mheard::Handle, call: &str) -> Markup {
    let all = mheard.all_entries().unwrap_or_default();
    let body = html! {
        h2 { "MHeard (" (all.len()) ")" }
        table {
            tr { th { "Call" } th { "Port" } th { "Last Heard" } th { "Packets" } th { "Mode" } th { "Via" } th { "Frequency" } th { "Locator" } }
            @if all.is_empty() {
                tr { td colspan="8" { "(none)" } }
            } @else {
                @for entry in &all {
                    @let secs = (jiff::Timestamp::now().as_second() - entry.last_heard.as_second()).max(0) as u64;
                    @let hrs = secs / 3600;
                    @let mins = (secs % 3600) / 60;
                    @let s = secs % 60;
                    @let via = if entry.digis.is_empty() {
                        "direct".into()
                    } else {
                        entry.digis.iter().map(|d| format!("{d}")).collect::<Vec<_>>().join(",")
                    };
                    tr {
                        td { (entry.id) }
                        td { (entry.port) }
                        td { (format!("{:02}:{:02}:{:02}", hrs, mins, s)) }
                        td { (entry.count) }
                        td { (entry.mode.as_char()) }
                        td { (via) }
                        td { (entry.frequency) }
                        td { (entry.locator) }
                    }
                }
            }
        }
    };
    layout::page("MHeard", call, body)
}

#[allow(clippy::too_many_arguments)]
pub fn page_stats(alias: &str, uptime_secs: i64, call: &str, session_count: usize) -> Markup {
    let uptime_hrs = uptime_secs / 3600;
    let uptime_mins = (uptime_secs % 3600) / 60;

    let body = html! {
        h2 { "Statistics" }
        table {
            tr { td { "Station" } td { (call) " (" (alias) ")" } }
            tr { td { "Version" } td { "usrv 0.1.0" } }
            tr { td { "Uptime" } td { (uptime_hrs) "h " (uptime_mins) "m" } }
            tr { td { "Sessions" } td { (session_count) } }
            tr { td { "Protocol engine" } td { "not attached" } }
        }
    };
    layout::page("Stats", call, body)
}

pub fn page_streams(call: &str, sessions: &[SessionDisplayEntry]) -> Markup {
    let body = html! {
        h2 { "Streams (" (sessions.len()) ")" }
        table {
            tr {
                th { "Call" } th { "State" } th { "Target" } th { "Type" }
                th { "TX Seg" } th { "RX Seg" } th { "TX Q" }
                th { "Uptime" }
            }
            @if sessions.is_empty() {
                tr { td colspan="8" { "(none)" } }
            } @else {
                @for entry in sessions {
                    @let sess = &entry.record;
                    @let target_str = match &sess.remote {
                        Some(remote) => format!("{remote}"),
                        None => "(idle)".into(),
                    };
                    @let state_str = match sess.state {
                        crate::core::sessions::State::Disconnected => "Disconnected",
                        crate::core::sessions::State::ConnectSent => "ConnectSent",
                        crate::core::sessions::State::Connected => "Connected",
                        crate::core::sessions::State::DisconnectSent => "DisconnectSent",
                    };
                    @let uptime: String = sess.connect_time
                        .map(|t| {
                            let s = t.elapsed().as_secs();
                            format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
                        })
                        .unwrap_or_default();
                    tr {
                        td { (sess.user) }
                        td { (state_str) }
                        td { (target_str) }
                        td { (format!("{:?}", sess.origin)) }
                        td { (sess.stats.sent()) }
                        td { (sess.stats.rcvd()) }
                        td { (sess.stats.tx_pending()) }
                        td { (uptime) }
                    }
                }
            }
        }
    };
    layout::page("Streams", call, body)
}

// ---------------------------------------------------------------------------
// Pages accepting typed data from route handlers
// ---------------------------------------------------------------------------

pub fn page_mail(node_id: &str, messages: &[MailListEntry]) -> Markup {
    let body = html! {
        h2 { "Mail" }
        table {
            tr { th { "ID" } th { "Type" } th { "From" } th { "To" } th { "Subject" } th { "Status" } }
            @if messages.is_empty() {
                tr { td colspan="6" { "(no messages)" } }
            } @else {
                @for m in messages {
                    tr {
                        td { (m.id) }
                        td { (m.msg_type) }
                        td { (m.from) }
                        td { (m.to) }
                        td { (m.subject) }
                        td { (m.status) }
                    }
                }
            }
        }
    };
    layout::page("Mail", node_id, body)
}

pub fn page_wp(node_id: &str, enabled: bool, records: &[WpEntry]) -> Markup {
    let body = html! {
        h2 { "White Pages" }
        @if !enabled {
            p { "White Pages is not enabled" }
        } @else {
            p { (records.len()) " records" }
            table {
                tr { th { "Call" } th { "Type" } th { "Home BBS" } th { "Name" } th { "QTH" } th { "Seen" } }
                @if records.is_empty() {
                    tr { td colspan="6" { "(no records)" } }
                } @else {
                    @for rec in records {
                        tr {
                            td { (rec.callsign) }
                            td { (rec.wp_type) }
                            td { (rec.homebbs) }
                            td { (rec.name) }
                            td { (rec.qth) }
                            td { (rec.seen_count) }
                        }
                    }
                }
            }
        }
    };
    layout::page("WP", node_id, body)
}

pub fn page_profiles(node_id: &str, profiles: &[ProfileEntry]) -> Markup {
    let body = html! {
        h2 { "User Profiles" }
        p { (profiles.len()) " profiles" }
        table {
            tr { th { "Call" } th { "Name" } th { "HomeBBS" } th { "QTH" } th { "ZIP" } th { "Flags" } }
            @if profiles.is_empty() {
                tr { td colspan="6" { "(no profiles)" } }
            } @else {
                @for p in profiles {
                    tr {
                        td { (p.call) }
                        td { (p.name) }
                        td { (p.homebbs) }
                        td { (p.qth) }
                        td { (p.zip) }
                        td { (p.flags) }
                    }
                }
            }
        }
    };
    layout::page("Profiles", node_id, body)
}

/// APRS page wrapper used by `aprs_pages` and route handlers.
pub fn page_aprs(node_id: &str, body: Markup) -> Markup {
    layout::page("APRS", node_id, body)
}

/// Main APRS station overview page.
pub fn page_aprs_overview(node_id: &str, stations: &[AprsEntry]) -> Markup {
    let body = html! {
        h2 { "APRS Stations" }
        p { (stations.len()) " stations tracked" }
        table {
            tr { th { "Call" } th { "Position" } th { "Packets" } th { "Port" } th { "Comment" } }
            @if stations.is_empty() {
                tr { td colspan="5" { "(no stations)" } }
            } @else {
                @for st in stations {
                    tr {
                        td { a href=(format!("/aprs/station/{}", st.call)) { (st.call) } }
                        td { (st.position) }
                        td { (st.packet_count) }
                        td { (st.last_port) }
                        td { (st.comment) }
                    }
                }
            }
        }
    };
    page_aprs(node_id, body)
}

pub fn page_monitor(node_id: &str, entries: &[MonitorEntry]) -> Markup {
    let body = html! {
        h2 { "Monitor" }
        p { (entries.len()) " frames" }
        table {
            tr { th { "Port" } th { "Dir" } th { "Type" } th { "Detail" } }
            @if entries.is_empty() {
                tr { td colspan="4" { "(no frames captured)" } }
            } @else {
                @for e in entries {
                    tr {
                        td { (e.port) }
                        td { (e.direction) }
                        td { (e.frame_type) }
                        td { (e.detail) }
                    }
                }
            }
        }
    };
    layout::page("Monitor", node_id, body)
}

pub fn page_chat_rooms(
    node_id: &str,
    enabled: bool,
    rooms: &[ChatRoomEntry],
    total_users: usize,
) -> Markup {
    let body = html! {
        h2 { "Chat Rooms" }
        @if !enabled {
            p { "Chat is not enabled" }
        } @else {
            p { (total_users) " users in " (rooms.len()) " rooms" }
            table {
                tr { th { "Room" } th { "Users" } }
                @if rooms.is_empty() {
                    tr { td colspan="2" { "(no active rooms)" } }
                } @else {
                    @for room in rooms {
                        tr {
                            td { a href=(format!("/chat/messages?room={}", room.name)) { (room.name) } }
                            td { (room.user_count) }
                        }
                    }
                }
            }
        }
    };
    layout::page("Chat", node_id, body)
}

pub fn page_chat_messages(
    node_id: &str,
    room: &str,
    enabled: bool,
    messages: &[ChatMessageEntry],
) -> Markup {
    let body = html! {
        h2 { "Chat " (PreEscaped("&mdash;")) " " (room) }
        @if !enabled {
            p { "Chat is not enabled" }
        } @else {
            table {
                tr { th { "Message" } }
                @if messages.is_empty() {
                    tr { td { "(no messages)" } }
                } @else {
                    @for msg in messages {
                        tr { td { (msg.formatted) } }
                    }
                }
            }
            h3 { "Send Message" }
            form method="post" action="/chat/send" {
                input type="hidden" name="room" value=(room) {}
                label { "Call: " input type="text" name="callsign" size="10" {} }
                label { " Message: " input type="text" name="text" size="50" {} }
                input type="submit" value="Send" {}
            }
            p { a href="/chat/" { "Back to Rooms" } }
        }
    };
    layout::page("Chat", node_id, body)
}

pub fn page_404(call: &str) -> Markup {
    let body = html! {
        h2 { "404 Not Found" }
        p { "Page not found." }
    };
    layout::page("Not Found", call, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::transport::ReadError;

    #[test]
    fn index_page_contains_callsign() {
        let body = page_index("TEST", "N7LEM", 0, Err(&ReadError::NoBackend)).into_string();
        assert!(body.contains("N7LEM"));
        assert!(body.contains("TEST"));
    }

    #[test]
    fn unknown_path_returns_404() {
        let body = page_404("N7LEM").into_string();
        assert!(body.contains("404"));
    }

    #[test]
    fn stats_page_has_version() {
        let body = page_stats("TEST", 0, "N7LEM", 0).into_string();
        assert!(body.contains("usrv"));
    }

    #[test]
    fn mheard_empty() {
        let mheard = crate::apps::test_helpers::make_mheard();
        let body = page_mheard(&mheard, "N7LEM").into_string();
        assert!(body.contains("(none)"));
    }

    #[test]
    fn nav_bar_present() {
        let body = page_index("TEST", "N7LEM", 0, Err(&ReadError::NoBackend)).into_string();
        assert!(body.contains("/streams"));
        assert!(body.contains("/mheard"));
    }

    #[test]
    fn streams_page_empty() {
        let body = page_streams("N7LEM", &[]).into_string();
        assert!(body.contains("Streams (0)"));
        assert!(body.contains("(none)"));
        assert!(body.contains("TX Seg"));
        assert!(body.contains("RX Seg"));
    }

    #[test]
    fn streams_page_shows_segment_counts() {
        use crate::core::sessions::{SessionDisplayEntry, SessionRecord, SessionStats};
        use crate::types::keys::SessionKey;
        use crate::types::station::Id;

        let stats = SessionStats::new();
        // Simulate 42 sent and 17 received segments.
        for _ in 0..42 {
            stats.inc_sent();
        }
        for _ in 0..17 {
            stats.inc_rcvd();
        }

        let record = SessionRecord::circuit(
            Id::parse("W1AW").unwrap(),
            Id::parse("N7LEM").unwrap(),
            crate::core::transport::Address::Station(Id::parse("VK2RZA").unwrap()),
            crate::core::transport::Protocol::Netrom,
            stats,
        );
        let entry = SessionDisplayEntry { key: SessionKey::default(), record };
        let body = page_streams("N7LEM", &[entry]).into_string();
        assert!(body.contains("W1AW"), "should show user callsign");
        assert!(body.contains(">42<"), "should show TX seg count 42");
        assert!(body.contains(">17<"), "should show RX seg count 17");
    }

    #[test]
    fn streams_page_shows_tx_queue_depth() {
        use crate::core::sessions::{SessionDisplayEntry, SessionRecord, SessionStats};
        use crate::types::keys::SessionKey;
        use crate::types::station::Id;

        let stats = SessionStats::new();
        stats.set_tx_pending(7);

        let record = SessionRecord::circuit(
            Id::parse("W1AW").unwrap(),
            Id::parse("N7LEM").unwrap(),
            crate::core::transport::Address::Station(Id::parse("VK2RZA").unwrap()),
            crate::core::transport::Protocol::Netrom,
            stats,
        );
        let entry = SessionDisplayEntry { key: SessionKey::default(), record };
        let body = page_streams("N7LEM", &[entry]).into_string();
        assert!(body.contains("TX Q"), "should have TX Q header");
        assert!(body.contains(">7<"), "should show TX queue depth 7");
    }

    #[test]
    fn mail_page_empty() {
        let body = page_mail("N7LEM", &[]).into_string();
        assert!(body.contains("(no messages)"));
    }

    #[test]
    fn mail_page_with_entries() {
        let entries = vec![MailListEntry {
            id: 42,
            msg_type: "P".into(),
            from: "N7LEM".into(),
            to: "W1AW".into(),
            subject: "Test".into(),
            status: "Active".into(),
        }];
        let body = page_mail("N7LEM", &entries).into_string();
        assert!(body.contains("42"));
        assert!(body.contains("W1AW"));
        assert!(body.contains("Test"));
    }

    #[test]
    fn mail_page_escapes_html() {
        let entries = vec![MailListEntry {
            id: 1,
            msg_type: "P".into(),
            from: "<script>".into(),
            to: "W1AW".into(),
            subject: "Normal".into(),
            status: "Active".into(),
        }];
        let body = page_mail("N7LEM", &entries).into_string();
        assert!(body.contains("&lt;script&gt;"));
        assert!(!body.contains("<script>"));
    }

    #[test]
    fn wp_page_disabled() {
        let body = page_wp("N7LEM", false, &[]).into_string();
        assert!(body.contains("not enabled"));
    }

    #[test]
    fn profiles_page_empty() {
        let body = page_profiles("N7LEM", &[]).into_string();
        assert!(body.contains("(no profiles)"));
    }

    #[test]
    fn chat_rooms_disabled() {
        let body = page_chat_rooms("N7LEM", false, &[], 0).into_string();
        assert!(body.contains("not enabled"));
    }

    #[test]
    fn chat_messages_has_send_form() {
        let body = page_chat_messages("N7LEM", "Main", true, &[]).into_string();
        assert!(body.contains("Send Message"));
        assert!(body.contains("/chat/send"));
        assert!(body.contains("callsign"));
    }

    #[test]
    fn aprs_overview_empty() {
        let body = page_aprs_overview("N7LEM", &[]).into_string();
        assert!(body.contains("(no stations)"));
    }

    #[test]
    fn monitor_empty() {
        let body = page_monitor("N7LEM", &[]).into_string();
        assert!(body.contains("(no frames captured)"));
    }

    // ── Comprehensive content tests (ubpq-6itd) ────────────────────

    #[test]
    fn index_page_says_what_the_engine_is_doing() {
        use crate::core::transport::{ReadError, Status};
        let attached = page_index("TEST", "N7LEM", 0, Ok(&Status::default())).into_string();
        assert!(attached.contains("attached: 0 listener(s), 0 circuit(s)"), "{attached}");
        let unreachable =
            page_index("TEST", "N7LEM", 0, Err(&ReadError::Failed("connection refused".into())))
                .into_string();
        assert!(unreachable.contains("out of reach: connection refused"), "{unreachable}");
    }

    #[test]
    fn index_page_renders_all_counters() {
        let body = page_index("TEST", "N7LEM", 7, Err(&ReadError::NoBackend)).into_string();
        assert!(body.contains("N7LEM"), "callsign");
        assert!(body.contains("TEST"), "alias");
        assert!(body.contains(">7<"), "sessions count");
        assert!(body.contains("Sessions"), "Sessions label");
        assert!(body.contains("not attached"), "engine absence is stated");
    }

    #[test]
    fn stats_page_renders_all_fields() {
        let body = page_stats("TEST", 3600, "N7LEM", 6).into_string();
        assert!(body.contains("N7LEM"), "callsign");
        assert!(body.contains("TEST"), "alias");
        assert!(body.contains("usrv 0.1.0"), "version string");
        assert!(body.contains(">6<"), "sessions");
        assert!(body.contains("1h 0m"), "uptime");
    }

    #[test]
    fn streams_page_disconnected_state() {
        use crate::core::sessions::{SessionDisplayEntry, SessionRecord, SessionStats};
        use crate::types::keys::SessionKey;
        use crate::types::station::Id;

        let stats = SessionStats::new();
        let mut record =
            SessionRecord::link(Id::parse("K6BP").unwrap(), Id::parse("N7LEM").unwrap(), None);
        record.state = crate::core::sessions::State::Disconnected;
        record.stats = stats;
        let entry = SessionDisplayEntry { key: SessionKey::default(), record };
        let body = page_streams("N7LEM", &[entry]).into_string();
        assert!(body.contains("Disconnected"), "disconnected state");
        assert!(body.contains("(idle)"), "no target");
    }

    #[test]
    fn mheard_page_with_entries() {
        let mheard = crate::apps::test_helpers::make_mheard();
        let call = crate::types::station::Id::parse("W1AW").unwrap();
        let now = jiff::Timestamp::now();
        let h = crate::types::mheard::Heard {
            id: call.clone(),
            port: 2,
            mode: crate::types::mheard::Mode::Packet,
            timestamp: now,
            digis: vec![],
            frequency: String::new(),
            locator: String::new(),
        };
        mheard.update(&h).unwrap();
        mheard.update(&h).unwrap();
        mheard.update(&h).unwrap();

        let body = page_mheard(&mheard, "N7LEM").into_string();
        assert!(body.contains("MHeard (1)"), "entry count");
        assert!(body.contains("W1AW"), "callsign");
        assert!(body.contains(">2<"), "port number");
        assert!(body.contains(">3<"), "packet count");
        assert!(body.contains("direct"), "direct (no digi)");
    }

    #[test]
    fn mheard_page_via_digi() {
        let mheard = crate::apps::test_helpers::make_mheard();
        let call = crate::types::station::Id::parse("VK2RZA").unwrap();
        let digi = crate::types::station::Id::parse("VK2RZB").unwrap();
        let now = jiff::Timestamp::now();
        let h = crate::types::mheard::Heard {
            id: call.clone(),
            port: 1,
            mode: crate::types::mheard::Mode::Packet,
            timestamp: now,
            digis: vec![digi],
            frequency: String::new(),
            locator: String::new(),
        };
        mheard.update(&h).unwrap();

        let body = page_mheard(&mheard, "N7LEM").into_string();
        assert!(body.contains("VK2RZA"), "callsign");
        assert!(body.contains("VK2RZB"), "digi path");
        assert!(!body.contains("direct"), "should not say direct");
    }

    #[test]
    fn wp_page_with_entries() {
        let entries = vec![WpEntry {
            callsign: "W1AW".into(),
            wp_type: "U".into(),
            homebbs: "W1AW-5".into(),
            name: "ARRL HQ".into(),
            qth: "Newington".into(),
            seen_count: 42,
        }];
        let body = page_wp("N7LEM", true, &entries).into_string();
        assert!(body.contains("1 records"), "record count");
        assert!(body.contains("W1AW"), "callsign");
        assert!(body.contains(">U<"), "wp type");
        assert!(body.contains("W1AW-5"), "homebbs");
        assert!(body.contains("ARRL HQ"), "name");
        assert!(body.contains("Newington"), "qth");
        assert!(body.contains(">42<"), "seen count");
    }

    #[test]
    fn profiles_page_with_entries() {
        let entries = vec![ProfileEntry {
            call: "N7LEM".into(),
            name: "Dan".into(),
            homebbs: "N7LEM-5".into(),
            qth: "Portland".into(),
            zip: "97201".into(),
            flags: "SU".into(),
        }];
        let body = page_profiles("N7LEM", &entries).into_string();
        assert!(body.contains("1 profiles"), "profile count");
        assert!(body.contains("Dan"), "name");
        assert!(body.contains("N7LEM-5"), "homebbs");
        assert!(body.contains("Portland"), "qth");
        assert!(body.contains("97201"), "zip");
        assert!(body.contains("SU"), "flags");
    }

    #[test]
    fn aprs_overview_with_entries() {
        let entries = vec![AprsEntry {
            call: "W1AW-9".into(),
            position: "41.7148N 072.7274W".into(),
            packet_count: 15,
            last_port: 3,
            comment: "Digipeater".into(),
        }];
        let body = page_aprs_overview("N7LEM", &entries).into_string();
        assert!(body.contains("1 stations tracked"), "station count");
        assert!(body.contains("W1AW-9"), "callsign");
        assert!(body.contains("41.7148N 072.7274W"), "position");
        assert!(body.contains(">15<"), "packet count");
        assert!(body.contains(">3<"), "last port");
        assert!(body.contains("Digipeater"), "comment");
    }

    #[test]
    fn monitor_page_with_entries() {
        let entries = vec![MonitorEntry {
            port: 1,
            direction: "RX",
            frame_type: "I".into(),
            detail: "W1AW>N7LEM [P/F]".into(),
        }];
        let body = page_monitor("N7LEM", &entries).into_string();
        assert!(body.contains("1 frames"), "frame count");
        assert!(body.contains(">1<"), "port number");
        assert!(body.contains("RX"), "direction");
        assert!(body.contains(">I<"), "frame type");
        assert!(body.contains("W1AW&gt;N7LEM [P/F]"), "detail (escaped)");
    }

    #[test]
    fn chat_rooms_with_entries() {
        let rooms = vec![
            ChatRoomEntry { name: "Main".into(), user_count: 3 },
            ChatRoomEntry { name: "DX".into(), user_count: 1 },
        ];
        let body = page_chat_rooms("N7LEM", true, &rooms, 4).into_string();
        assert!(body.contains("4 users in 2 rooms"), "summary");
        assert!(body.contains("Main"), "room name");
        assert!(body.contains(">3<"), "user count");
        assert!(body.contains("DX"), "second room");
    }

    #[test]
    fn chat_messages_with_entries() {
        let msgs = vec![ChatMessageEntry { formatted: "N7LEM: Hello world".into() }];
        let body = page_chat_messages("N7LEM", "Main", true, &msgs).into_string();
        assert!(body.contains("N7LEM: Hello world"), "message content");
        assert!(body.contains("Main"), "room name in header");
    }

    #[test]
    fn mail_page_all_columns() {
        let entries = vec![MailListEntry {
            id: 99,
            msg_type: "B".into(),
            from: "N7LEM".into(),
            to: "ALL".into(),
            subject: "DX Bulletin".into(),
            status: "Forwarded".into(),
        }];
        let body = page_mail("N7LEM", &entries).into_string();
        // Column headers.
        assert!(body.contains("ID"), "ID header");
        assert!(body.contains("Type"), "Type header");
        assert!(body.contains("From"), "From header");
        assert!(body.contains("To"), "To header");
        assert!(body.contains("Subject"), "Subject header");
        assert!(body.contains("Status"), "Status header");
        // Values.
        assert!(body.contains(">99<"), "message id");
        assert!(body.contains(">B<"), "message type");
        assert!(body.contains("ALL"), "to field");
        assert!(body.contains("DX Bulletin"), "subject");
        assert!(body.contains("Forwarded"), "status");
    }

    #[test]
    fn users_page_uncrosslinked_uplink() {
        use crate::core::sessions::{SessionDisplayEntry, SessionRecord, SessionStats};
        use crate::types::keys::SessionKey;
        use crate::types::station::Id;

        let stats = SessionStats::new();
        stats.set_tx_pending(5);
        let mut rec = SessionRecord::link(
            Id::parse("W1AW").unwrap(),
            Id::parse("N7LEM").unwrap(),
            Some(std::time::Instant::now()),
        );
        rec.stats = stats;

        let entries = vec![SessionDisplayEntry { key: SessionKey::default(), record: rec }];
        let body = page_users("N7LEM", &entries).into_string();
        assert!(body.contains("Uplink(W1AW)"), "L2 uplink format");
        assert!(body.contains(">5<"), "TX queue depth");
    }

    #[test]
    fn users_page_names_a_rose_far_end_by_number() {
        use crate::core::sessions::{SessionDisplayEntry, SessionRecord, SessionStats};
        use crate::types::keys::SessionKey;
        use crate::types::station::Id;

        let record = SessionRecord::circuit(
            Id::parse("VK2DOT").unwrap(),
            Id::parse("N7LEM").unwrap(),
            crate::core::transport::Address::X121(
                crate::types::rose::Address::parse("2080110001").unwrap(),
            ),
            crate::core::transport::Protocol::Rose,
            SessionStats::new(),
        );
        let entries = vec![SessionDisplayEntry { key: SessionKey::default(), record }];
        let body = page_users("N7LEM", &entries).into_string();
        assert!(body.contains("ROSE(2080110001 VK2DOT)"), "{body}");
    }
}
