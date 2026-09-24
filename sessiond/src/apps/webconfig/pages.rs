// SPDX-License-Identifier: MIT

//! HTML page generators for the web config interface.
//!
//! Each function returns a `maud::Markup` value rendered via compile-time maud templates.
//! Escaping is handled automatically by maud.

use tokio::time::Instant;

use maud::{Markup, PreEscaped, html};

use crate::apps::http::layout;
use crate::chat::types::User;
use crate::core::services::chat::LinkInfo;
use crate::types::station;

/// Module-specific CSS rules for config pages.
const EXTRA_CSS: &str = r#"
form label { display: inline-block; width: 220px; font-weight: bold; }
form input[type="text"], form input[type="number"] {
    width: 300px; padding: 2px 4px; font-family: monospace;
}
form textarea { width: 500px; font-family: monospace; padding: 4px; }
form input[type="submit"] {
    margin-top: 10px; padding: 4px 16px; font-family: monospace; cursor: pointer;
}
.field { margin: 4px 0; }
.section { margin: 16px 0; padding: 10px; background: #e8e8e8; border: 1px solid #ccc; }
.section h3 { margin: 0 0 8px 0; color: #444; }
"#;

/// Navigation bar for config pages.
fn config_nav(node_id: &station::Id) -> Markup {
    html! {
        div.nav {
            strong { (node_id) " Config" }
            " | "
            a href="/" { "Home" }
            a href="/config/" { "Config Index" }
            a href="/config/chat/status" { "Chat Status" }
            a href="/config/editor" { "Editor" }
        }
    }
}

/// Wrap body content in a config HTML page using the shared layout.
fn config_page(title: &str, node_id: &station::Id, body: &Markup) -> Markup {
    layout::base_page(title, node_id, &config_nav(node_id), EXTRA_CSS, body)
}

// -- Page generators --

/// Config index page with links to sub-sections.
pub(crate) fn page_config_index(node_id: &station::Id) -> Markup {
    let body = html! {
        h2 { "Configuration" }
        ul {
            li { a href="/config/editor" { "Edit configuration (KDL)" } }
            li { a href="/config/chat/status" { "Chat status" } }
        }
        p { "Changes take effect after a restart." }
    };
    layout::page("Config", node_id, &body)
}

// -- Chat status page --

/// Chat status page -- shows users, links, local stream count (auto-refreshes every 10s).
pub(crate) fn page_chat_status(
    node_id: &station::Id,
    users: &[User],
    links: &[LinkInfo],
    local_count: usize,
    now: Instant,
) -> Markup {
    let body = html! {
        h2 { "Chat Status" }
        p { (local_count) " local stream(s)" }
        div.section {
            h3 { "Users" }
            table {
                tr { th { "Callsign" } th { "Node" } th { "Name" } th { "Topic" } th { "Idle" } th { "QTH" } }
                @if users.is_empty() {
                    tr { td colspan="6" { "(no users connected)" } }
                } @else {
                    @for u in users {
                        tr {
                            td { (u.id) }
                            td { (u.node) }
                            td { (u.name) }
                            td { (u.topic) }
                            td { (now.duration_since(u.time_connected).as_secs()) "s" }
                            td { (u.qth) }
                        }
                    }
                }
            }
        }
        div.section {
            h3 { "Links" }
            table {
                tr { th { "Callsign" } th { "State" } }
                @if links.is_empty() {
                    tr { td colspan="2" { "(no links configured)" } }
                } @else {
                    @for l in links {
                        @let state = match (l.state.is_linked(), l.rtt) {
                            (true, Some(rtt)) => format!("Open RTT {rtt}"),
                            (true, None) => "Open".to_string(),
                            (false, _) => l.state.name().to_string(),
                        };
                        tr {
                            td { (l.node_id) }
                            td { (state) }
                        }
                    }
                }
            }
        }
        form method="POST" action="/config/chat/status" {
            label { "Disconnect User ID:" }
            input type="number" name="user_id" min="0";
            input type="submit" value="Disconnect";
        }
        script { (PreEscaped("setTimeout(function() { location.reload(true); }, 10000);")) }
    };
    config_page("Chat Status", node_id, &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::test_call;
    use std::time::Duration;

    use crate::chat::message::Topic;
    use crate::chat::types::{Life, Linked, Preferences};
    use crate::types::station::Id;

    fn user(id: &str, name: &str, qth: &str, connected: Instant) -> User {
        User {
            id: Id::parse(id).unwrap(),
            name: name.into(),
            qth: qth.into(),
            node: Id::parse("RAZOR").unwrap(),
            topic: Topic::new("general"),
            prefs: Preferences::default(),
            time_connected: connected,
            local: None,
        }
    }

    fn link(state: Life, rtt: Option<u32>) -> LinkInfo {
        LinkInfo { state, node_id: Id::parse("VK2DOT").unwrap(), rtt }
    }

    #[test]
    fn config_index_links_editor_and_chat_status() {
        let html = page_config_index(&test_call()).into_string();
        assert!(html.contains("/config/editor"));
        assert!(html.contains("/config/chat/status"));
        assert!(html.contains("restart"));
    }

    #[test]
    fn a_chat_user_row_names_the_station_node_name_topic_idle_time_and_qth() {
        let now = Instant::now();
        let users = [user("N7LEM", "John", "Portland", now - Duration::from_secs(42))];
        let html = page_chat_status(&station::Id::parse("N7LEM-5").unwrap(), &users, &[], 3, now)
            .into_string();
        assert!(
            html.contains("<tr><td>N7LEM</td><td>RAZOR</td><td>John</td><td>general</td><td>42s</td><td>Portland</td></tr>"),
            "{html}"
        );
        assert!(html.contains("3 local stream(s)"));
        assert!(html.contains("Chat Status"));
    }

    #[test]
    fn a_chat_link_row_says_open_with_its_round_trip_or_its_state() {
        let links = [
            link(Life::Linked(Linked), Some(7)),
            link(Life::Linked(Linked), None),
            link(Life::idle(), None),
        ];
        let html = page_chat_status(&test_call(), &[], &links, 0, Instant::now()).into_string();
        assert!(html.contains("<tr><td>VK2DOT</td><td>Open RTT 7</td></tr>"), "{html}");
        assert!(html.contains("<tr><td>VK2DOT</td><td>Open</td></tr>"), "{html}");
        assert!(html.contains("<tr><td>VK2DOT</td><td>Idle</td></tr>"), "{html}");
    }

    #[test]
    fn chat_status_page_auto_refresh() {
        let html = page_chat_status(&test_call(), &[], &[], 0, Instant::now()).into_string();
        assert!(html.contains("setTimeout"));
        assert!(html.contains("10000"));
        assert!(html.contains("reload"));
    }

    #[test]
    fn chat_status_page_disconnect_form() {
        let html = page_chat_status(&test_call(), &[], &[], 0, Instant::now()).into_string();
        assert!(html.contains("Disconnect"));
        assert!(html.contains("user_id"));
        assert!(html.contains("POST"));
        assert!(html.contains("/config/chat/status"));
    }

    #[test]
    fn chat_status_empty_tables() {
        let html = page_chat_status(&test_call(), &[], &[], 0, Instant::now()).into_string();
        assert!(html.contains("no users connected"));
        assert!(html.contains("no links configured"));
        assert!(html.contains("0 local stream(s)"));
    }

    #[test]
    fn chat_status_escapes_user_input() {
        let now = Instant::now();
        let users = [user("N7LEM", "Name&bad", "", now)];
        let html = page_chat_status(&test_call(), &users, &[], 0, now).into_string();
        assert!(html.contains("Name&amp;bad"));
    }
}
