// SPDX-License-Identifier: ISC

//! HTML page generators for the web UI.
//!
//! Each function generates a complete HTML page using maud compile-time
//! templates with automatic escaping.  Pages are self-contained
//! (inline CSS, no external deps).

use jiff::Timestamp;
use maud::{Html, html};

use aprsd_client::Station;
use chatd_client::chat::Topic;
use chatd_client::conference::{Down, Event};
use internet_utils::percent;
use internet_utils::rfc822::decoded;
use urf::monitor::DecodedFrame;
use urf::monitor::wire::Direction;
use urf::packetd::ProtocolError;
use urf::station;
use urf::stationd::heard::Entry;
use urf::transport::Status;
use urf_mail::charset::Charset;
use urf_mail::message;
use userd_client::sessions::Session;
use userd_client::{profile, wp};

use super::layout;

pub(crate) fn page_index(
    id: &urf::station::Id,
    alias: Option<&urf::netrom::Alias>,
    session_count: usize,
    packetd: Result<&Status, &ProtocolError>,
) -> Html {
    let packetd = packetd_summary(packetd);
    let body = html! {
        h1 { (urf::netrom::label(id, alias)) }
        p { (super::SOFTWARE) }
        table {
            tr { td { "Sessions" } td { (session_count) } }
            tr { td { "packetd" } td { (packetd) } }
        }
    };
    layout::page("Home", id, &body)
}

fn packetd_summary(packetd: Result<&Status, &ProtocolError>) -> String {
    urf::packetd::Attachment::from(packetd).to_string()
}

pub(crate) fn page_users(call: &station::Id, sessions: &[Session]) -> Html {
    let body = html! {
        h2 { "Sessions: " (sessions.len()) }
        table {
            tr { th { "Caller" } th { "Protocol" } th { "Service" } th { "Process" } }
            @if sessions.is_empty() {
                tr { td colspan="4" { "(none)" } }
            } @else {
                @for session in sessions {
                    tr {
                        td { (session.caller) }
                        td { (session.protocol) }
                        td { (session.service) }
                        td { @if let Some(pid) = session.pid { (pid) } }
                    }
                }
            }
        }
    };
    layout::page("Users", call, &body)
}

pub(crate) fn page_mheard(call: &station::Id, all: &[Entry], now: Timestamp) -> Html {
    let body = html! {
        h2 { "MHeard (" (all.len()) ")" }
        table {
            tr { th { "Call" } th { "Port" } th { "Last Heard" } th { "Packets" } th { "Mode" } th { "Via" } th { "Frequency" } th { "Locator" } }
            @if all.is_empty() {
                tr { td colspan="8" { "(none)" } }
            } @else {
                @for entry in all {
                    @let age = urf::duration::elapsed(now.duration_since(entry.last_heard));
                    @let via = if entry.digis.is_empty() {
                        "direct".into()
                    } else {
                        entry.digis.iter().map(|d| format!("{d}")).collect::<Vec<_>>().join(",")
                    };
                    tr {
                        td { (entry.id) }
                        td { (entry.port()) }
                        td { (age) }
                        td { (entry.count) }
                        td { (entry.mode.as_char()) }
                        td { (via) }
                        td { (entry.frequency.as_deref().unwrap_or_default()) }
                        td { (entry.locator.as_deref().unwrap_or_default()) }
                    }
                }
            }
        }
    };
    layout::page("MHeard", call, &body)
}

pub(crate) fn page_stats(
    id: &urf::station::Id,
    alias: Option<&urf::netrom::Alias>,
    uptime: std::time::Duration,
    session_count: usize,
    packetd: Result<&Status, &ProtocolError>,
) -> Html {
    let uptime = urf::duration::friendly(uptime);

    let body = html! {
        h2 { "Statistics" }
        table {
            tr { td { "Station" } td { (urf::netrom::label(id, alias)) } }
            tr { td { "Version" } td { (super::SOFTWARE) } }
            tr { td { "Uptime" } td { (uptime) } }
            tr { td { "Sessions" } td { (session_count) } }
            tr { td { "packetd" } td { (packetd_summary(packetd)) } }
        }
    };
    layout::page("Stats", id, &body)
}

pub(crate) fn page_streams(call: &station::Id, sessions: &[Session], now: Timestamp) -> Html {
    let body = html! {
        h2 { "Streams (" (sessions.len()) ")" }
        table {
            tr {
                th { "Call" } th { "Service" } th { "Type" } th { "Uptime" }
            }
            @if sessions.is_empty() {
                tr { td colspan="4" { "(none)" } }
            } @else {
                @for session in sessions {
                    @let uptime = urf::duration::elapsed(now.duration_since(session.since));
                    tr {
                        td { (session.caller) }
                        td { (session.service) }
                        td { (session.protocol) }
                        td { (uptime) }
                    }
                }
            }
        }
    };
    layout::page("Streams", call, &body)
}

pub(crate) fn page_mail(
    node_id: &station::Id,
    charset: &Charset,
    messages: &[&message::Header],
) -> Html {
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
                        td { (decoded(&m.from.to_bstring(), charset)) }
                        td { (decoded(&m.dst.to_bstring(), charset)) }
                        td { (decoded(&m.subject, charset)) }
                        td { (m.status()) }
                    }
                }
            }
        }
    };
    layout::page("Mail", node_id, &body)
}

pub(crate) fn page_wp(node_id: &station::Id, charset: &Charset, records: &[wp::Record]) -> Html {
    let body = html! {
        h2 { "White Pages" }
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
                        td { (decoded(rec.first_homebbs.as_deref().unwrap_or_default(), charset)) }
                        td { (decoded(&rec.name, charset)) }
                        td { (decoded(&rec.first_qth, charset)) }
                        td { (rec.seen_count) }
                    }
                }
            }
        }
    };
    layout::page("WP", node_id, &body)
}

pub(crate) fn page_profiles(
    node_id: &station::Id,
    charset: &Charset,
    profiles: &[profile::Profile],
) -> Html {
    let body = html! {
        h2 { "User Profiles" }
        p { (profiles.len()) " profiles" }
        table {
            tr { th { "Call" } th { "Name" } th { "HomeBBS" } th { "Hierarchical Address" } th { "QTH" } th { "ZIP" } }
            @if profiles.is_empty() {
                tr { td colspan="6" { "(no profiles)" } }
            } @else {
                @for p in profiles {
                    tr {
                        td { (p.call) }
                        td { (decoded(&p.name, charset)) }
                        td { (decoded(p.homebbs.as_deref().unwrap_or_default(), charset)) }
                        td { (decoded(p.hier.as_deref().unwrap_or_default(), charset)) }
                        td { (decoded(&p.qth, charset)) }
                        td { (decoded(&p.zip, charset)) }
                    }
                }
            }
        }
    };
    layout::page("Profiles", node_id, &body)
}

/// APRS page wrapper used by `aprs_pages` and route handlers.
pub(crate) fn page_aprs(node_id: &station::Id, body: &Html) -> Html {
    layout::page("APRS", node_id, body)
}

/// Main APRS station overview page.
pub(crate) fn page_aprs_overview(
    node_id: &station::Id,
    charset: &Charset,
    stations: &[Station],
) -> Html {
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
                        td { (st.last_port.as_deref().unwrap_or_default()) }
                        td { (decoded(&st.last_comment, charset)) }
                    }
                }
            }
        }
    };
    page_aprs(node_id, &body)
}

pub(crate) fn page_monitor(node_id: &station::Id, entries: &[DecodedFrame]) -> Html {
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
                        td { @match e.direction { Direction::Transmitted => "TX", Direction::Received => "RX" } }
                        td { (e.frame_type) }
                        td { (e.full_text) }
                    }
                }
            }
        }
    };
    layout::page("Monitor", node_id, &body)
}

pub(crate) fn topic_param(topic: &Topic) -> String {
    percent::encode(topic.as_bstr(), |octet| octet.is_ascii_graphic() || octet == b' ')
}

pub(crate) fn page_chat_topics(
    node_id: &station::Id,
    charset: &Charset,
    topics: Option<&[(Topic, usize)]>,
) -> Html {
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
                        @let messages = super::link("/chat/messages", &[("topic", &topic_param(topic))]);
                        tr {
                            td { a href=(messages) { (decoded(topic.as_bstr(), charset)) } }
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

fn said(down: &Down, charset: &Charset) -> Option<String> {
    let Event::Said { from, text, .. } = &down.event else { return None };
    let (from, text) = (decoded(&from.callsign, charset), decoded(text, charset));
    Some(format!("{} {from}: {text}", urf::time::utc(down.at, "%H:%M")))
}

pub(crate) fn page_chat_messages(
    node_id: &station::Id,
    charset: &Charset,
    topic: &Topic,
    messages: Option<&[Down]>,
) -> Html {
    let body = html! {
        h2 { "Chat " (Html::from_already_escaped_const("&mdash;")) " " (decoded(topic.as_bstr(), charset)) }
        @match messages {
            None => { p { "Chat is not enabled" } }
            Some(messages) => {
            table {
                tr { th { "Message" } }
                @if messages.is_empty() {
                    tr { td { "(no messages)" } }
                } @else {
                    @for line in messages.iter().filter_map(|down| said(down, charset)) {
                        tr { td { (line) } }
                    }
                }
            }
            h3 { "Send Message" }
            form method="post" action="/chat/send" {
                input type="hidden" name="topic" value=(topic_param(topic)) {}
                label { "Message: " input type="text" name="text" size="50" {} }
                input type="submit" value="Send" {}
            }
            p { a href="/chat/" { "Back to Topics" } }
            }
        }
    };
    layout::page("Chat", node_id, &body)
}

pub(crate) fn page_404(call: &station::Id) -> Html {
    let body = html! {
        h2 { "404 Not Found" }
        p { "Page not found." }
    };
    layout::page("Not Found", call, &body)
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::*;
    use bstr::BString;
    use urf::geo::Position;
    use urf::station::Id;
    use urf::station::testing::{id, who};
    use urf::stationd::testing::heard::entry;
    use userd_client::sessions::Number;

    static LATIN_1: LazyLock<Charset> = LazyLock::new(Charset::default);

    fn n7lem() -> urf::station::Id {
        "N7LEM".parse().unwrap()
    }

    fn test_alias() -> urf::netrom::Alias {
        urf::netrom::Alias::parse("TEST").unwrap()
    }

    fn header(
        id: u32,
        msg_type: message::Type,
        from: &str,
        to: &str,
        subject: &str,
    ) -> message::Header {
        urf_mail::message::testing::header(
            id,
            msg_type,
            from,
            to,
            subject,
            Timestamp::constant(1_700_000_000, 0),
        )
    }

    fn aprs_station(id: &str, pos: Option<Position>, comment: impl Into<BString>) -> Station {
        Station {
            id: id.to_string(),
            pos,
            symbol: None,
            course_speed: None,
            altitude: None,
            last_comment: comment.into(),
            status: BString::default(),
            last_heard: 1_700_000_000,
            packet_count: 15,
            last_port: Some("udp0".parse::<urf::port::Name>().unwrap()),
            position_history: std::collections::VecDeque::default(),
        }
    }

    #[test]
    fn a_station_without_an_alias_is_named_by_its_call_alone() {
        let body = page_index(&n7lem(), None, 0, Err(&ProtocolError::NotConfigured)).into_string();
        assert!(body.contains("<h1>N7LEM</h1>"), "{body}");
        let body = page_index(&n7lem(), Some(&test_alias()), 0, Err(&ProtocolError::NotConfigured))
            .into_string();
        assert!(body.contains("<h1>N7LEM (TEST)</h1>"), "{body}");
    }

    #[test]
    fn unknown_path_returns_404() {
        let body = page_404(&id("N7LEM")).into_string();
        assert!(body.contains("404"));
    }

    #[test]
    fn nav_bar_links_only_pages_that_exist() {
        let body = page_index(&n7lem(), Some(&test_alias()), 0, Err(&ProtocolError::NotConfigured))
            .into_string();
        assert!(body.contains("<a href=\"/streams\">Streams</a>"), "{body}");
        assert!(body.contains("<a href=\"/mheard\">MHeard</a>"), "{body}");
        for gone in ["/ports", "/nodes", "/links", "/routes"] {
            assert!(!body.contains(&format!("href=\"{gone}\"")), "{gone} is linked");
        }
    }

    #[test]
    fn streams_page_empty() {
        let body =
            page_streams(&id("N7LEM"), &[], Timestamp::constant(1_700_000_000, 0)).into_string();
        assert!(body.contains("Streams (0)"));
        assert!(body.contains("(none)"));
    }

    #[test]
    fn a_stream_row_names_the_caller_the_service_how_it_arrived_and_how_long_ago() {
        let session = Session {
            number: Number::new(3).unwrap(),
            caller: "W1AW".parse::<Id>().unwrap(),
            protocol: urf::transport::Protocol::Netrom,
            service: "bbs".into(),
            pid: Some(77),
            since: Timestamp::constant(1_700_000_000, 0),
            remote: None,
            port: None,
            doing: None,
            placed: None,
        };
        let body = page_streams(&id("N7LEM"), &[session], Timestamp::constant(1_700_003_725, 0))
            .into_string();
        assert!(
            body.contains("<td>W1AW</td><td>bbs</td><td>NET/ROM</td><td>01:02:05</td>"),
            "{body}"
        );
    }

    #[test]
    fn mail_page_empty() {
        let body = page_mail(&id("N7LEM"), &LATIN_1, &[]).into_string();
        assert!(body.contains("(no messages)"));
    }

    #[test]
    fn a_mail_row_is_the_headers_id_type_addresses_subject_and_status() {
        let personal = header(42, message::Type::Personal, "N7LEM", "W1AW", "Test");
        let mut bulletin = header(99, message::Type::Bulletin, "N7LEM", "ALL", "DX Bulletin");
        bulletin.forwarded_at = Some(Timestamp::constant(1_700_000_000, 0));
        let body = page_mail(&id("N7LEM"), &LATIN_1, &[&personal, &bulletin]).into_string();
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
    fn a_subject_that_is_not_utf_8_is_shown_in_the_configured_character_set() {
        let mut french = header(7, message::Type::Bulletin, "N7LEM", "ALL", "");
        french.subject = b"Tr\xE8s bien".into();
        let page = |charset| page_mail(&id("N7LEM"), charset, &[&french]).into_string();
        let latin_1 = page(&LATIN_1);
        assert!(latin_1.contains("<td>Très bien</td>"), "{latin_1}");
        let koi8_r = page(&"koi8-r".parse().unwrap());
        assert!(koi8_r.contains("<td>TrХs bien</td>"), "{koi8_r}");
        french.subject = "Très bien".into();
        let utf_8 = page_mail(&id("N7LEM"), &LATIN_1, &[&french]).into_string();
        assert!(utf_8.contains("<td>Très bien</td>"), "{utf_8}");
    }

    #[test]
    fn what_a_user_says_of_themselves_is_shown_in_the_configured_character_set() {
        let mut record = wp::Record::new(wp::callsign("W1AW").unwrap());
        record.name = b"Ren\xE9".into();
        record.first_qth = b"M\xFCnchen".into();
        let page = page_wp(&id("N7LEM"), &LATIN_1, &[record]).into_string();
        assert!(page.contains("<td>René</td><td>München</td>"), "{page}");
        let mut profile =
            profile::Profile::new(&who("N7LEM"), Timestamp::constant(1_700_000_000, 0));
        profile.name = b"Ren\xE9".into();
        profile.qth = b"M\xFCnchen".into();
        profile.zip = b"\xFC8".into();
        let page = page_profiles(&id("N7LEM"), &LATIN_1, &[profile]).into_string();
        assert!(
            page.contains("<td>René</td><td></td><td></td><td>München</td><td>ü8</td>"),
            "{page}"
        );
    }

    #[test]
    fn a_home_bbs_that_is_not_utf_8_is_shown_in_the_configured_character_set() {
        let mut record = wp::Record::new(wp::callsign("W1AW").unwrap());
        record.first_homebbs = message::At::new(b"M\xDCLLER");
        let page = page_wp(&id("N7LEM"), &LATIN_1, &[record]).into_string();
        assert!(page.contains("<td>MÜLLER</td>"), "{page}");
        let mut profile =
            profile::Profile::new(&who("N7LEM"), Timestamp::constant(1_700_000_000, 0));
        profile.homebbs = message::At::new(b"M\xDCLLER");
        let page = page_profiles(&id("N7LEM"), &LATIN_1, &[profile]).into_string();
        assert!(page.contains("<td>MÜLLER</td>"), "{page}");
    }

    #[test]
    fn mail_page_escapes_html() {
        let hostile = header(1, message::Type::Personal, "<script>", "W1AW", "Normal");
        let body = page_mail(&id("N7LEM"), &LATIN_1, &[&hostile]).into_string();
        assert!(body.contains("<td>&lt;SCRIPT&gt;</td>"), "{body}");
        assert!(!body.contains("<script>"));
    }

    #[test]
    fn profiles_page_empty() {
        let body = page_profiles(&id("N7LEM"), &LATIN_1, &[]).into_string();
        assert!(body.contains("(no profiles)"));
    }

    #[test]
    fn chat_topics_disabled() {
        let body = page_chat_topics(&id("N7LEM"), &Charset::default(), None).into_string();
        assert!(body.contains("not enabled"));
    }

    #[test]
    fn chat_messages_has_send_form() {
        let body =
            page_chat_messages(&id("N7LEM"), &Charset::default(), &Topic::default(), Some(&[]))
                .into_string();
        assert!(body.contains("Send Message"));
        assert!(body.contains("/chat/send"));
        assert!(body.contains("name=\"text\""), "{body}");
        assert!(!body.contains("callsign"), "the sender is who logged in: {body}");
    }

    #[test]
    fn aprs_overview_empty() {
        let body = page_aprs_overview(&id("N7LEM"), &Charset::default(), &[]).into_string();
        assert!(body.contains("(no stations)"));
    }

    #[test]
    fn monitor_empty() {
        let body = page_monitor(&id("N7LEM"), &[]).into_string();
        assert!(body.contains("(no frames captured)"));
    }

    #[test]
    fn index_page_says_what_packetd_is_doing() {
        let attached =
            page_index(&n7lem(), Some(&test_alias()), 0, Ok(&Status::default())).into_string();
        assert!(attached.contains("attached: 0 listener(s), 0 circuit(s)"), "{attached}");
        let unreachable = page_index(
            &n7lem(),
            Some(&test_alias()),
            0,
            Err(&ProtocolError::Failed("connection refused".into())),
        )
        .into_string();
        assert!(unreachable.contains("out of reach: connection refused"), "{unreachable}");
    }

    #[test]
    fn index_page_renders_all_counters() {
        let body = page_index(&n7lem(), Some(&test_alias()), 7, Err(&ProtocolError::NotConfigured))
            .into_string();
        assert!(body.contains("N7LEM"), "callsign");
        assert!(body.contains("TEST"), "alias");
        assert!(body.contains(">7<"), "sessions count");
        assert!(body.contains("Sessions"), "Sessions label");
        assert!(body.contains("not attached"), "packetd absence is stated");
        assert!(body.contains("<p>webd 0.1.0</p>"), "{body}");
        assert!(!body.contains("usrv"), "{body}");
    }

    #[test]
    fn stats_page_names_the_version_uptime_sessions_and_packetd() {
        let body = page_stats(
            &n7lem(),
            Some(&test_alias()),
            std::time::Duration::from_secs(3600),
            6,
            Ok(&Status::default()),
        )
        .into_string();
        assert!(body.contains("<tr><td>Station</td><td>N7LEM (TEST)</td></tr>"), "{body}");
        assert!(body.contains("<tr><td>Version</td><td>webd 0.1.0</td></tr>"), "{body}");
        assert!(body.contains("<tr><td>Uptime</td><td>1h</td></tr>"), "{body}");
        assert!(body.contains("<tr><td>Sessions</td><td>6</td></tr>"), "{body}");
        assert!(
            body.contains(
                "<tr><td>packetd</td><td>attached: 0 listener(s), 0 circuit(s)</td></tr>"
            ),
            "{body}"
        );
    }

    #[test]
    fn mheard_empty() {
        let body =
            page_mheard(&id("N7LEM"), &[], Timestamp::constant(1_700_000_000, 0)).into_string();
        assert!(body.contains("(none)"));
    }

    #[test]
    fn an_mheard_row_counts_the_frames_and_says_how_long_ago_and_via_whom() {
        let direct = Entry { count: 3, ..entry("W1AW", "vhf1") };
        let digipeated =
            Entry { digis: vec!["VK2RZB".parse::<Id>().unwrap()], ..entry("VK2RZA", "vhf0") };
        let entries = [direct, digipeated];

        let body = page_mheard(&id("N7LEM"), &entries, Timestamp::constant(1_700_003_725, 0))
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
        record.first_homebbs = message::At::new("W1AW-5");
        record.name = "ARRL HQ".into();
        record.first_qth = "Newington".into();
        record.seen_count = 42;
        let body = page_wp(&id("N7LEM"), &LATIN_1, &[record]).into_string();
        assert!(body.contains("1 records"), "{body}");
        assert!(
            body.contains("<tr><td>W1AW</td><td>U</td><td>W1AW-5</td><td>ARRL HQ</td><td>Newington</td><td>42</td></tr>"),
            "{body}"
        );
    }

    #[test]
    fn a_profile_row_is_the_call_name_home_bbs_hierarchical_address_qth_and_zip() {
        let mut profile =
            profile::Profile::new(&who("N7LEM"), Timestamp::constant(1_700_000_000, 0));
        profile.name = "Dan".into();
        profile.homebbs = message::At::new("N7LEM-5");
        profile.hier = urf_mail::ha::Bbs::new("N7LEM.#WWA.WA.USA.NOAM");
        profile.qth = "Portland".into();
        profile.zip = "97201".into();
        let body = page_profiles(&id("N7LEM"), &LATIN_1, &[profile]).into_string();
        assert!(body.contains("1 profiles"), "{body}");
        assert!(
            body.contains(
                "<tr><td>N7LEM</td><td>Dan</td><td>N7LEM-5</td><td>N7LEM.#WWA.WA.USA.NOAM</td>\
                 <td>Portland</td><td>97201</td></tr>"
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
        let body = page_aprs_overview(&id("N7LEM"), &Charset::default(), &stations).into_string();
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
    fn an_aprs_overview_shows_a_comment_that_is_not_utf_8_in_the_stations_character_set() {
        let stations = [aprs_station("W1AW-9", None, b"caf\xE9")];
        let body = page_aprs_overview(&id("N7LEM"), &Charset::default(), &stations).into_string();
        assert!(body.contains("<td>udp0</td><td>caf\u{e9}</td></tr>"), "{body}");
    }

    #[test]
    fn a_monitor_row_is_the_frames_port_direction_type_and_text() {
        let frame = DecodedFrame {
            frame_type: "I".into(),
            body: String::new(),
            full_text: "W1AW>N7LEM [P/F]".into(),
            port: "vhf0".parse::<urf::port::Name>().unwrap(),
            direction: Direction::Received,
        };
        let body = page_monitor(&id("N7LEM"), &[frame]).into_string();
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
        let body = page_chat_topics(&id("N7LEM"), &Charset::default(), Some(&topics)).into_string();
        assert!(body.contains("4 users in 2 topics"), "summary");
        assert!(body.contains("href=\"/chat/messages?topic=General\">General<"), "the lobby");
        assert!(body.contains(">3<"), "user count");
        assert!(body.contains("href=\"/chat/messages?topic=DX\">DX<"), "second topic");
    }

    #[test]
    fn a_topic_that_is_not_utf_8_is_shown_in_the_mail_character_set_and_linked_by_its_octets() {
        let topics = [(Topic::new(b"Fran\xE7ais"), 1), (Topic::new("R&D 50%"), 1)];
        let body = page_chat_topics(&id("N7LEM"), &Charset::default(), Some(&topics)).into_string();
        assert!(body.contains("href=\"/chat/messages?topic=Fran%25E7ais\">Français<"), "{body}");
        assert!(
            body.contains("href=\"/chat/messages?topic=R%26D+50%2525\">R&amp;D 50%<"),
            "{body}"
        );
        let body = page_chat_messages(&id("N7LEM"), &Charset::default(), &topics[0].0, Some(&[]))
            .into_string();
        assert!(body.contains("Chat &mdash; Français"), "{body}");
        assert!(body.contains("name=\"topic\" value=\"Fran%E7ais\""), "{body}");
    }

    #[test]
    fn chat_messages_are_shown_oldest_first() {
        let said = |minute: i64, text: &[u8]| Down {
            at: Timestamp::constant(1_700_000_000 + minute * 60, 0),
            origin: chatd_client::conference::Node::Here,
            sequence: 1,
            event: Event::Said {
                topic: chatd_client::conference::Topic::Chat(Topic::new("DX")),
                from: chatd_client::conference::Member {
                    callsign: "N7LEM".into(),
                    node: chatd_client::conference::Node::Here,
                    attributes: chatd_client::conference::Attributes::default(),
                },
                kind: chatd_client::conference::Kind::Line,
                text: text.into(),
                to: None,
            },
        };
        let msgs = [said(0, b"Tr\xE8s bien"), said(1, "grüße".as_bytes())];
        let body =
            page_chat_messages(&id("N7LEM"), &Charset::default(), &Topic::new("DX"), Some(&msgs))
                .into_string();
        assert!(
            body.contains(
                "<tr><td>22:13 N7LEM: Très bien</td></tr><tr><td>22:14 N7LEM: grüße</td></tr>"
            ),
            "{body}"
        );
        assert!(body.contains("Chat &mdash; DX"), "topic in header");
        assert!(body.contains("name=\"topic\" value=\"DX\""), "topic in the send form");
    }

    #[test]
    fn the_users_page_lists_each_session_by_caller_protocol_service_and_process() {
        let session = Session {
            number: Number::new(1).unwrap(),
            caller: "VK2DOT-7".parse::<Id>().unwrap(),
            protocol: urf::transport::Protocol::Rose,
            service: "node".into(),
            pid: Some(4242),
            since: Timestamp::constant(1_700_000_000, 0),
            remote: None,
            port: None,
            doing: None,
            placed: None,
        };
        let body = page_users(&id("N7LEM"), &[session]).into_string();
        assert!(
            body.contains("<tr><td>VK2DOT-7</td><td>ROSE</td><td>node</td><td>4242</td></tr>"),
            "{body}"
        );
    }
}
