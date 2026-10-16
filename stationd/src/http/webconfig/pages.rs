// SPDX-License-Identifier: ISC

//! HTML page generators for the web config interface.
//!
//! Each function returns a `maud::Markup` value rendered via compile-time maud templates.
//! Escaping is handled automatically by maud.

use maud::{Markup, PreEscaped, html};

use crate::chat::types::{Life, User, Via};
use crate::http::layout;
use urf::types::station;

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

pub(crate) fn page_chat_status(
    node_id: &station::Id,
    users: &[User],
    links: &[(station::Id, Life)],
) -> Markup {
    let local = users.iter().filter(|u| u.via == Via::Local).count();
    let body = html! {
        h2 { "Chat Status" }
        p { (local) " local user(s)" }
        div.section {
            h3 { "Users" }
            table {
                tr { th { "Callsign" } th { "Node" } th { "Name" } th { "Topic" } th { "QTH" } }
                @if users.is_empty() {
                    tr { td colspan="5" { "(no users connected)" } }
                } @else {
                    @for u in users {
                        tr {
                            td { (u.id) }
                            td { (u.node) }
                            td { (u.name) }
                            td { (u.topic) }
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
                    @for (node, state) in links {
                        @let state = if state.is_linked() { "Open" } else { state.name() };
                        tr {
                            td { (node) }
                            td { (state) }
                        }
                    }
                }
            }
        }
        script { (PreEscaped("setTimeout(function() { location.reload(true); }, 10000);")) }
    };
    config_page("Chat Status", node_id, &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::test_util::test_call;

    use crate::chat::types::{LinkId, Linked};
    use urf::chat::message::Topic;
    use urf::types::station::Id;

    fn user(id: &str, name: &str, qth: &str, via: Via) -> User {
        User {
            id: Id::parse(id).unwrap(),
            name: name.into(),
            qth: qth.into(),
            node: Id::parse("RAZOR").unwrap(),
            topic: Topic::new("general"),
            via,
        }
    }

    #[test]
    fn config_index_links_editor_and_chat_status() {
        let html = page_config_index(&test_call()).into_string();
        assert!(html.contains("/config/editor"));
        assert!(html.contains("/config/chat/status"));
        assert!(html.contains("restart"));
    }

    #[test]
    fn a_chat_user_row_names_the_station_node_name_topic_and_qth() {
        let users = [
            user("N7LEM", "John", "Portland", Via::Link(LinkId(0))),
            user("KZ2X", "Dan", "", Via::Local),
        ];
        let html =
            page_chat_status(&station::Id::parse("N7LEM-5").unwrap(), &users, &[]).into_string();
        assert!(
            html.contains(
                "<tr><td>N7LEM</td><td>RAZOR</td><td>John</td><td>general</td><td>Portland</td></tr>"
            ),
            "{html}"
        );
        assert!(html.contains("1 local user(s)"), "{html}");
    }

    #[test]
    fn a_chat_link_row_says_open_or_its_state() {
        let vk2dot = Id::parse("VK2DOT").unwrap();
        let links = [(vk2dot, Life::Linked(Linked)), (vk2dot, Life::idle())];
        let html = page_chat_status(&test_call(), &[], &links).into_string();
        assert!(html.contains("<tr><td>VK2DOT</td><td>Open</td></tr>"), "{html}");
        assert!(html.contains("<tr><td>VK2DOT</td><td>Idle</td></tr>"), "{html}");
    }

    #[test]
    fn chat_status_page_auto_refresh() {
        let html = page_chat_status(&test_call(), &[], &[]).into_string();
        assert!(html.contains("setTimeout(function() { location.reload(true); }, 10000);"));
    }

    #[test]
    fn chat_status_empty_tables() {
        let html = page_chat_status(&test_call(), &[], &[]).into_string();
        assert!(html.contains("no users connected"));
        assert!(html.contains("no links configured"));
        assert!(html.contains("0 local user(s)"));
    }

    #[test]
    fn chat_status_escapes_user_input() {
        let users = [user("N7LEM", "Name&bad", "", Via::Local)];
        let html = page_chat_status(&test_call(), &users, &[]).into_string();
        assert!(html.contains("Name&amp;bad"));
    }
}
