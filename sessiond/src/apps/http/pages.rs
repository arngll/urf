// SPDX-License-Identifier: MIT

//! HTML page generators for the web UI.
//!
//! Each function generates a complete HTML page using maud compile-time
//! templates with automatic escaping.  Pages are self-contained
//! (inline CSS, no external deps).

use jiff::Timestamp;
use maud::{Markup, PreEscaped, html};

use crate::chat::message::Topic;
use crate::chat::types::HistoryRecord;
use crate::core::events::Direction;
use crate::core::monitor::DecodedFrame;
use crate::core::sessions::{SessionDisplayEntry, SessionRecord};
use crate::core::transport::{EngineError, Status};
use crate::types::{message, mheard, station, user, wp};
use uaprsd::station::Station;

use super::layout;

// ---------------------------------------------------------------------------
// Station pages (accept typed display data)
// ---------------------------------------------------------------------------

pub(crate) fn page_index(
    id: &crate::types::station::Id,
    alias: Option<&crate::types::netrom::Alias>,
    session_count: usize,
    engine: Result<&Status, &EngineError>,
) -> Markup {
    let engine = engine_summary(engine);
    let body = html! {
        h1 { (crate::apps::format::station_label(id, alias)) }
        p { "usrv Station" }
        table {
            tr { td { "Sessions" } td { (session_count) } }
            tr { td { "Protocol engine" } td { (engine) } }
        }
    };
    layout::page("Home", id, &body)
}

fn engine_summary(engine: Result<&Status, &EngineError>) -> String {
    match engine {
        Ok(status) => format!(
            "attached: {} listener(s), {} circuit(s)",
            status.listeners.len(),
            status.circuits.len()
        ),
        Err(EngineError::NoBackend) => "not attached".to_owned(),
        Err(EngineError::Failed(reason)) => format!("out of reach: {reason}"),
    }
}

pub(crate) fn page_users(call: &station::Id, sessions: &[SessionDisplayEntry]) -> Markup {
    let body = html! {
        h2 { "Sessions: " (sessions.len()) }
        table {
            tr { th { "Left" } th { "Circuit" } th { "Port" } th {} th { "Right" } }
            @if sessions.is_empty() {
                tr { td colspan="5" { "(none)" } }
            } @else {
                @for entry in sessions {
                    @let session = &entry.record;
                    tr {
                        td { (crate::apps::commands::arrival(session)) }
                        td { (engine_circuit(session)) }
                        td { (engine_port(session)) }
                        @if let Some(placed) = &session.placed {
                            td { "<-->" }
                            td { (crate::apps::commands::call_placed(placed)) }
                        } @else {
                            td {}
                            td {}
                        }
                    }
                }
            }
        }
    };
    layout::page("Users", call, &body)
}

fn engine_circuit(session: &SessionRecord) -> String {
    session.circuit.map(|c| c.to_string()).unwrap_or_default()
}

fn engine_port(session: &SessionRecord) -> String {
    session.port.clone().unwrap_or_default()
}

pub(crate) fn page_mheard(call: &station::Id, all: &[mheard::Entry], now: Timestamp) -> Markup {
    let body = html! {
        h2 { "MHeard (" (all.len()) ")" }
        table {
            tr { th { "Call" } th { "Port" } th { "Last Heard" } th { "Packets" } th { "Mode" } th { "Via" } th { "Frequency" } th { "Locator" } }
            @if all.is_empty() {
                tr { td colspan="8" { "(none)" } }
            } @else {
                @for entry in all {
                    @let secs = u64::try_from(now.as_second() - entry.last_heard.as_second()).unwrap_or(0);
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
                        td { (entry.port()) }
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
    layout::page("MHeard", call, &body)
}

pub(crate) fn page_stats(
    id: &crate::types::station::Id,
    alias: Option<&crate::types::netrom::Alias>,
    uptime_secs: i64,
    session_count: usize,
    engine: Result<&Status, &EngineError>,
) -> Markup {
    let uptime_hrs = uptime_secs / 3600;
    let uptime_mins = (uptime_secs % 3600) / 60;

    let body = html! {
        h2 { "Statistics" }
        table {
            tr { td { "Station" } td { (crate::apps::format::station_label(id, alias)) } }
            tr { td { "Version" } td { (concat!("usrv ", env!("CARGO_PKG_VERSION"))) } }
            tr { td { "Uptime" } td { (uptime_hrs) "h " (uptime_mins) "m" } }
            tr { td { "Sessions" } td { (session_count) } }
            tr { td { "Protocol engine" } td { (engine_summary(engine)) } }
        }
    };
    layout::page("Stats", id, &body)
}

pub(crate) fn page_streams(call: &station::Id, sessions: &[SessionDisplayEntry]) -> Markup {
    let body = html! {
        h2 { "Streams (" (sessions.len()) ")" }
        table {
            tr {
                th { "Call" } th { "Target" } th { "Type" } th { "Uptime" }
            }
            @if sessions.is_empty() {
                tr { td colspan="4" { "(none)" } }
            } @else {
                @for entry in sessions {
                    @let sess = &entry.record;
                    @let target_str = match &sess.remote {
                        Some(remote) => format!("{remote}"),
                        None => "(idle)".into(),
                    };
                    @let uptime: String = sess.connect_time
                        .map(|t| {
                            let s = t.elapsed().as_secs();
                            format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
                        })
                        .unwrap_or_default();
                    tr {
                        td { (sess.user) }
                        td { (target_str) }
                        td { (format!("{:?}", sess.origin)) }
                        td { (uptime) }
                    }
                }
            }
        }
    };
    layout::page("Streams", call, &body)
}

// ---------------------------------------------------------------------------
// Pages accepting typed data from route handlers
// ---------------------------------------------------------------------------

pub(crate) fn page_mail(node_id: &station::Id, messages: &[&message::Header]) -> Markup {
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
                        td { (m.status()) }
                    }
                }
            }
        }
    };
    layout::page("Mail", node_id, &body)
}

pub(crate) fn page_wp(node_id: &station::Id, records: Option<&[wp::Record]>) -> Markup {
    let body = html! {
        h2 { "White Pages" }
        @match records {
            None => { p { "White Pages is not enabled" } }
            Some(records) => {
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
                            td { (rec.first_homebbs) }
                            td { (rec.name) }
                            td { (rec.first_qth) }
                            td { (rec.seen_count) }
                        }
                    }
                }
            }
            }
        }
    };
    layout::page("WP", node_id, &body)
}

pub(crate) fn page_profiles(node_id: &station::Id, profiles: &[user::Profile]) -> Markup {
    let body = html! {
        h2 { "User Profiles" }
        p { (profiles.len()) " profiles" }
        table {
            tr { th { "Call" } th { "Name" } th { "HomeBBS" } th { "QTH" } th { "ZIP" } }
            @if profiles.is_empty() {
                tr { td colspan="5" { "(no profiles)" } }
            } @else {
                @for p in profiles {
                    tr {
                        td { (p.call) }
                        td { (p.name) }
                        td { (p.homebbs) }
                        td { (p.qth) }
                        td { (p.zip) }
                    }
                }
            }
        }
    };
    layout::page("Profiles", node_id, &body)
}

/// APRS page wrapper used by `aprs_pages` and route handlers.
pub(crate) fn page_aprs(node_id: &station::Id, body: &Markup) -> Markup {
    layout::page("APRS", node_id, body)
}

/// Main APRS station overview page.
pub(crate) fn page_aprs_overview(node_id: &station::Id, stations: &[Station]) -> Markup {
    let body = html! {
        h2 { "APRS Stations" }
        p { (stations.len()) " stations tracked" }
        table {
            tr { th { "Call" } th { "Position" } th { "Packets" } th { "Port" } th { "Comment" } }
            @if stations.is_empty() {
                tr { td colspan="5" { "(no stations)" } }
            } @else {
                @for st in stations {
                    @let position = st.pos.map_or_else(|| "n/a".to_owned(), |p| format!("{:.4}, {:.4}", p.lat, p.lon));
                    tr {
                        td { a href=(format!("/aprs/station/{}", st.id)) { (st.id) } }
                        td { (position) }
                        td { (st.packet_count) }
                        td { (st.last_port) }
                        td { (st.last_comment) }
                    }
                }
            }
        }
    };
    page_aprs(node_id, &body)
}

pub(crate) fn page_monitor(node_id: &station::Id, entries: &[DecodedFrame]) -> Markup {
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
                        td { @match e.direction { Direction::Tx => "TX", Direction::Rx => "RX" } }
                        td { (e.frame_type) }
                        td { (e.full_text) }
                    }
                }
            }
        }
    };
    layout::page("Monitor", node_id, &body)
}

pub(crate) fn page_chat_topics(node_id: &station::Id, topics: Option<&[(Topic, usize)]>) -> Markup {
    let body = html! {
        h2 { "Chat Topics" }
        @match topics {
            None => { p { "Chat is not enabled" } }
            Some(topics) => {
            @let total_users: usize = topics.iter().map(|(_, count)| count).sum();
            p { (total_users) " users in " (topics.len()) " topics" }
            table {
                tr { th { "Topic" } th { "Users" } }
                @if topics.is_empty() {
                    tr { td colspan="2" { "(no active topics)" } }
                } @else {
                    @for (topic, user_count) in topics {
                        tr {
                            td { a href=(format!("/chat/messages?topic={}", topic.as_str())) { (topic) } }
                            td { (user_count) }
                        }
                    }
                }
            }
            }
        }
    };
    layout::page("Chat", node_id, &body)
}

pub(crate) fn page_chat_messages(
    node_id: &station::Id,
    topic: &Topic,
    messages: Option<&[HistoryRecord]>,
) -> Markup {
    let body = html! {
        h2 { "Chat " (PreEscaped("&mdash;")) " " (topic) }
        @match messages {
            None => { p { "Chat is not enabled" } }
            Some(messages) => {
            table {
                tr { th { "Message" } }
                @if messages.is_empty() {
                    tr { td { "(no messages)" } }
                } @else {
                    // Messages are in reverse order (most recent first), display oldest first.
                    @for msg in messages.iter().rev() {
                        tr { td { (msg.formatted) } }
                    }
                }
            }
            h3 { "Send Message" }
            form method="post" action="/chat/send" {
                input type="hidden" name="topic" value=(topic.as_str()) {}
                label { "Call: " input type="text" name="callsign" size="10" {} }
                label { " Message: " input type="text" name="text" size="50" {} }
                input type="submit" value="Send" {}
            }
            p { a href="/chat/" { "Back to Topics" } }
            }
        }
    };
    layout::page("Chat", node_id, &body)
}

pub(crate) fn page_404(call: &station::Id) -> Markup {
    let body = html! {
        h2 { "404 Not Found" }
        p { "Page not found." }
    };
    layout::page("Not Found", call, &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::monitor::Hop;
    use crate::test_util::test_call;
    use crate::test_util::who;
    use crate::types::station::Id;
    use uaprsd::types::Position;

    fn n7lem() -> crate::types::station::Id {
        crate::types::station::Id::parse("N7LEM").unwrap()
    }

    fn test_alias() -> crate::types::netrom::Alias {
        crate::types::netrom::Alias::parse("TEST").unwrap()
    }

    fn header(
        id: u32,
        msg_type: message::Type,
        from: &str,
        to: &str,
        subject: &str,
    ) -> message::Header {
        crate::test_util::header(
            id,
            msg_type,
            from,
            to,
            subject,
            Timestamp::constant(1_700_000_000, 0),
        )
    }

    fn aprs_station(id: &str, pos: Option<Position>, comment: &str) -> Station {
        Station {
            id: id.to_string(),
            pos,
            symbol: None,
            course_speed: None,
            altitude: None,
            last_comment: comment.to_string(),
            status: String::new(),
            last_heard: 1_700_000_000,
            packet_count: 15,
            last_port: "udp0".to_string(),
            position_history: std::collections::VecDeque::default(),
        }
    }

    fn heard(id: &str, port: &str, digis: Vec<Id>) -> crate::types::mheard::Heard {
        crate::types::mheard::Heard {
            id: Id::parse(id).unwrap(),
            port: Some(port.to_owned()),
            mode: crate::types::mheard::Mode::Packet,
            timestamp: Timestamp::constant(1_700_000_000, 0),
            digis,
            frequency: String::new(),
            locator: String::new(),
        }
    }

    #[test]
    fn a_station_without_an_alias_is_named_by_its_call_alone() {
        let body = page_index(&n7lem(), None, 0, Err(&EngineError::NoBackend)).into_string();
        assert!(body.contains("<h1>N7LEM</h1>"), "{body}");
        let body = page_index(&n7lem(), Some(&test_alias()), 0, Err(&EngineError::NoBackend))
            .into_string();
        assert!(body.contains("<h1>N7LEM (TEST)</h1>"), "{body}");
    }

    #[test]
    fn unknown_path_returns_404() {
        let body = page_404(&test_call()).into_string();
        assert!(body.contains("404"));
    }

    #[test]
    fn nav_bar_links_only_pages_that_exist() {
        let body = page_index(&n7lem(), Some(&test_alias()), 0, Err(&EngineError::NoBackend))
            .into_string();
        assert!(body.contains("<a href=\"/streams\">Streams</a>"), "{body}");
        assert!(body.contains("<a href=\"/mheard\">MHeard</a>"), "{body}");
        for gone in ["/ports", "/nodes", "/links", "/routes"] {
            assert!(!body.contains(&format!("href=\"{gone}\"")), "{gone} is linked");
        }
    }

    #[test]
    fn streams_page_empty() {
        let body = page_streams(&test_call(), &[]).into_string();
        assert!(body.contains("Streams (0)"));
        assert!(body.contains("(none)"));
    }

    #[test]
    fn a_stream_row_names_the_caller_the_far_end_and_how_it_arrived() {
        use crate::core::sessions::{SessionDisplayEntry, SessionRecord};
        use crate::types::keys::SessionKey;

        let record = SessionRecord::circuit(
            Id::parse("W1AW").unwrap(),
            Id::parse("N7LEM").unwrap(),
            crate::core::transport::Address::Station(Id::parse("VK2RZA").unwrap()),
            crate::core::transport::Protocol::Netrom,
        );
        let entry = SessionDisplayEntry { key: SessionKey::default(), record };
        let body = page_streams(&test_call(), &[entry]).into_string();
        assert!(body.contains("<td>W1AW</td><td>VK2RZA</td><td>Engine(Netrom)</td>"), "{body}");
    }

    #[test]
    fn mail_page_empty() {
        let body = page_mail(&test_call(), &[]).into_string();
        assert!(body.contains("(no messages)"));
    }

    #[test]
    fn a_mail_row_is_the_headers_id_type_addresses_subject_and_status() {
        let personal = header(42, message::Type::Personal, "N7LEM", "W1AW", "Test");
        let mut bulletin = header(99, message::Type::Bulletin, "N7LEM", "ALL", "DX Bulletin");
        bulletin.forwarded_at = Some(Timestamp::constant(1_700_000_000, 0));
        let body = page_mail(&test_call(), &[&personal, &bulletin]).into_string();
        assert!(
            body.contains(
                "<tr><td>42</td><td>P</td><td>N7LEM</td><td>W1AW</td><td>Test</td><td>N</td></tr>"
            ),
            "{body}"
        );
        assert!(
            body.contains("<tr><td>99</td><td>B</td><td>N7LEM</td><td>ALL</td><td>DX Bulletin</td><td>F</td></tr>"),
            "{body}"
        );
    }

    #[test]
    fn mail_page_escapes_html() {
        let hostile = header(1, message::Type::Personal, "<script>", "W1AW", "Normal");
        let body = page_mail(&test_call(), &[&hostile]).into_string();
        assert!(body.contains("<td>&lt;SCRIPT&gt;</td>"), "{body}");
        assert!(!body.contains("<script>"));
    }

    #[test]
    fn wp_page_disabled() {
        let body = page_wp(&test_call(), None).into_string();
        assert!(body.contains("not enabled"));
    }

    #[test]
    fn profiles_page_empty() {
        let body = page_profiles(&test_call(), &[]).into_string();
        assert!(body.contains("(no profiles)"));
    }

    #[test]
    fn chat_topics_disabled() {
        let body = page_chat_topics(&test_call(), None).into_string();
        assert!(body.contains("not enabled"));
    }

    #[test]
    fn chat_messages_has_send_form() {
        let body = page_chat_messages(&test_call(), &Topic::default(), Some(&[])).into_string();
        assert!(body.contains("Send Message"));
        assert!(body.contains("/chat/send"));
        assert!(body.contains("callsign"));
    }

    #[test]
    fn aprs_overview_empty() {
        let body = page_aprs_overview(&test_call(), &[]).into_string();
        assert!(body.contains("(no stations)"));
    }

    #[test]
    fn monitor_empty() {
        let body = page_monitor(&test_call(), &[]).into_string();
        assert!(body.contains("(no frames captured)"));
    }

    #[test]
    fn index_page_says_what_the_engine_is_doing() {
        let attached =
            page_index(&n7lem(), Some(&test_alias()), 0, Ok(&Status::default())).into_string();
        assert!(attached.contains("attached: 0 listener(s), 0 circuit(s)"), "{attached}");
        let unreachable = page_index(
            &n7lem(),
            Some(&test_alias()),
            0,
            Err(&EngineError::Failed("connection refused".into())),
        )
        .into_string();
        assert!(unreachable.contains("out of reach: connection refused"), "{unreachable}");
    }

    #[test]
    fn index_page_renders_all_counters() {
        let body = page_index(&n7lem(), Some(&test_alias()), 7, Err(&EngineError::NoBackend))
            .into_string();
        assert!(body.contains("N7LEM"), "callsign");
        assert!(body.contains("TEST"), "alias");
        assert!(body.contains(">7<"), "sessions count");
        assert!(body.contains("Sessions"), "Sessions label");
        assert!(body.contains("not attached"), "engine absence is stated");
    }

    #[test]
    fn stats_page_names_the_version_uptime_sessions_and_engine() {
        let body = page_stats(&n7lem(), Some(&test_alias()), 3600, 6, Ok(&Status::default()))
            .into_string();
        assert!(body.contains("<tr><td>Station</td><td>N7LEM (TEST)</td></tr>"), "{body}");
        assert!(body.contains("<tr><td>Version</td><td>usrv 0.1.0</td></tr>"), "{body}");
        assert!(body.contains("<tr><td>Uptime</td><td>1h 0m</td></tr>"), "{body}");
        assert!(body.contains("<tr><td>Sessions</td><td>6</td></tr>"), "{body}");
        assert!(
            body.contains(
                "<tr><td>Protocol engine</td><td>attached: 0 listener(s), 0 circuit(s)</td></tr>"
            ),
            "{body}"
        );
    }

    #[test]
    fn a_link_with_no_far_end_is_idle() {
        use crate::core::sessions::{SessionDisplayEntry, SessionRecord};
        use crate::types::keys::SessionKey;

        let record =
            SessionRecord::link(Id::parse("K6BP").unwrap(), Id::parse("N7LEM").unwrap(), None);
        let entry = SessionDisplayEntry { key: SessionKey::default(), record };
        let body = page_streams(&test_call(), &[entry]).into_string();
        assert!(body.contains("<td>K6BP</td><td>(idle)</td>"), "{body}");
    }

    #[test]
    fn mheard_empty() {
        let body =
            page_mheard(&test_call(), &[], Timestamp::constant(1_700_000_000, 0)).into_string();
        assert!(body.contains("(none)"));
    }

    #[test]
    fn an_mheard_row_counts_the_frames_and_says_how_long_ago_and_via_whom() {
        let mheard = crate::apps::test_helpers::make_mheard();
        let direct = heard("W1AW", "vhf1", vec![]);
        mheard.update(&direct).unwrap();
        mheard.update(&direct).unwrap();
        mheard.update(&direct).unwrap();
        mheard.update(&heard("VK2RZA", "vhf0", vec![Id::parse("VK2RZB").unwrap()])).unwrap();
        let entries = mheard.all_entries().unwrap();

        let body = page_mheard(&test_call(), &entries, Timestamp::constant(1_700_003_725, 0))
            .into_string();
        assert!(body.contains("MHeard (2)"), "{body}");
        assert!(
            body.contains("<tr><td>W1AW</td><td>vhf1</td><td>01:02:05</td><td>3</td><td>.</td><td>direct</td><td></td><td></td></tr>"),
            "{body}"
        );
        assert!(
            body.contains("<tr><td>VK2RZA</td><td>vhf0</td><td>01:02:05</td><td>1</td><td>.</td><td>VK2RZB</td><td></td><td></td></tr>"),
            "{body}"
        );
    }

    #[test]
    fn a_wp_row_is_the_records_call_type_home_bbs_name_qth_and_count() {
        let mut record = wp::Record::new(wp::callsign("W1AW").unwrap());
        record.wp_type = wp::Type::User;
        record.first_homebbs = "W1AW-5".into();
        record.name = "ARRL HQ".into();
        record.first_qth = "Newington".into();
        record.seen_count = 42;
        let body = page_wp(&test_call(), Some(&[record])).into_string();
        assert!(body.contains("1 records"), "{body}");
        assert!(
            body.contains("<tr><td>W1AW</td><td>U</td><td>W1AW-5</td><td>ARRL HQ</td><td>Newington</td><td>42</td></tr>"),
            "{body}"
        );
    }

    #[test]
    fn a_profile_row_is_the_call_name_home_bbs_qth_and_zip() {
        let mut profile = user::Profile::new(&who("N7LEM"), Timestamp::constant(1_700_000_000, 0));
        profile.name = "Dan".into();
        profile.homebbs = "N7LEM-5".into();
        profile.qth = "Portland".into();
        profile.zip = "97201".into();
        let body = page_profiles(&test_call(), &[profile]).into_string();
        assert!(body.contains("1 profiles"), "{body}");
        assert!(
            body.contains(
                "<tr><td>N7LEM</td><td>Dan</td><td>N7LEM-5</td><td>Portland</td><td>97201</td></tr>"
            ),
            "{body}"
        );
    }

    #[test]
    fn an_aprs_overview_row_links_the_station_and_shows_its_position() {
        let stations = [
            aprs_station("W1AW-9", Some(Position::new(41.7148, -72.7274)), "Digipeater"),
            aprs_station("N0POS", None, ""),
        ];
        let body = page_aprs_overview(&test_call(), &stations).into_string();
        assert!(body.contains("2 stations tracked"), "{body}");
        assert!(
            body.contains("<tr><td><a href=\"/aprs/station/W1AW-9\">W1AW-9</a></td><td>41.7148, -72.7274</td><td>15</td><td>udp0</td><td>Digipeater</td></tr>"),
            "{body}"
        );
        assert!(
            body.contains("<tr><td><a href=\"/aprs/station/N0POS\">N0POS</a></td><td>n/a</td><td>15</td><td>udp0</td><td></td></tr>"),
            "{body}"
        );
    }

    #[test]
    fn a_monitor_row_is_the_frames_port_direction_type_and_text() {
        let frame = DecodedFrame {
            src: Id::parse("W1AW").unwrap(),
            dst: Id::parse("N7LEM").unwrap(),
            digis: Vec::<Hop>::new(),
            frame_type: "I".into(),
            body: String::new(),
            full_text: "W1AW>N7LEM [P/F]".into(),
            port: "vhf0".to_owned(),
            direction: Direction::Rx,
        };
        let body = page_monitor(&test_call(), &[frame]).into_string();
        assert!(body.contains("1 frames"), "{body}");
        assert!(
            body.contains(
                "<tr><td>vhf0</td><td>RX</td><td>I</td><td>W1AW&gt;N7LEM [P/F]</td></tr>"
            ),
            "{body}"
        );
    }

    #[test]
    fn chat_topics_with_entries() {
        let topics = [(Topic::default(), 3), (Topic::new("DX"), 1)];
        let body = page_chat_topics(&test_call(), Some(&topics)).into_string();
        assert!(body.contains("4 users in 2 topics"), "summary");
        assert!(body.contains("href=\"/chat/messages?topic=\">(none)<"), "the lobby");
        assert!(body.contains(">3<"), "user count");
        assert!(body.contains("href=\"/chat/messages?topic=DX\">DX<"), "second topic");
    }

    #[test]
    fn chat_messages_are_shown_oldest_first() {
        let record = |formatted: &str| HistoryRecord {
            time: std::time::Instant::now(),
            topic: Topic::new("DX"),
            formatted: formatted.into(),
        };
        let msgs = [record("N7LEM: second"), record("N7LEM: first")];
        let body = page_chat_messages(&test_call(), &Topic::new("DX"), Some(&msgs)).into_string();
        assert!(
            body.contains("<tr><td>N7LEM: first</td></tr><tr><td>N7LEM: second</td></tr>"),
            "{body}"
        );
        assert!(body.contains("Chat &mdash; DX"), "topic in header");
        assert!(body.contains("name=\"topic\" value=\"DX\""), "topic in the send form");
    }

    #[test]
    fn users_page_a_link_with_no_placed_call() {
        use crate::core::sessions::{SessionDisplayEntry, SessionRecord};
        use crate::types::keys::SessionKey;

        let rec = SessionRecord::link(
            Id::parse("W1AW").unwrap(),
            Id::parse("N7LEM").unwrap(),
            Some(std::time::Instant::now()),
        );

        let entries = vec![SessionDisplayEntry { key: SessionKey::default(), record: rec }];
        let body = page_users(&test_call(), &entries).into_string();
        assert!(body.contains("W1AW (AX.25)"), "L2 uplink format");
    }

    #[test]
    fn users_page_names_a_rose_far_end_by_number() {
        use crate::core::sessions::{SessionDisplayEntry, SessionRecord};
        use crate::types::keys::SessionKey;

        let record = SessionRecord::circuit(
            Id::parse("VK2DOT").unwrap(),
            Id::parse("N7LEM").unwrap(),
            crate::core::transport::Address::X121(
                crate::types::rose::Address::parse("2080110001").unwrap(),
            ),
            crate::core::transport::Protocol::Rose,
        );
        let entries = vec![SessionDisplayEntry { key: SessionKey::default(), record }];
        let body = page_users(&test_call(), &entries).into_string();
        assert!(body.contains("VK2DOT (ROSE 2080110001)"), "{body}");
    }
}
