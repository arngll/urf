// SPDX-License-Identifier: MIT

//! HTML page generators for the web config interface.
//!
//! Each function takes a View struct with just the fields needed for display,
//! and returns a `maud::Markup` value rendered via compile-time maud templates.
//! Escaping is handled automatically by maud.

use maud::{Markup, PreEscaped, html};

use crate::apps::http::layout;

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
fn config_nav(node_id: &str) -> Markup {
    html! {
        div.nav {
            strong { (node_id) " Config" }
            " | "
            a href="/" { "Home" }
            a href="/config/" { "Config Index" }
            a href="/config/node" { "Node" }
            a href="/config/bbs" { "BBS/Mail" }
            a href="/config/chat" { "Chat" }
            a href="/config/chat/status" { "Chat Status" }
            a href="/config/beacon" { "Beacon" }
            a href="/config/editor" { "Editor" }
        }
    }
}

/// Wrap body content in a config HTML page using the shared layout.
fn config_page(title: &str, node_id: &str, body: Markup) -> Markup {
    layout::base_page(title, node_id, config_nav(node_id), EXTRA_CSS, body)
}

// -- Page generators --

/// Config index page with links to sub-sections.
pub fn page_config_index(node_id: &str) -> Markup {
    let body = html! {
        h2 { "Configuration" }
        ul {
            li { a href="/config/editor" { "Edit configuration (KDL)" } }
            li { a href="/config/chat/status" { "Chat status" } }
        }
        p { "Changes take effect after a restart." }
    };
    layout::page("Config", node_id, body)
}

// -- Chat status page --

/// View data for a connected chat user.
pub struct ChatStatusUser {
    pub id: String,
    pub name: String,
    pub node: String,
    pub topic: String,
    pub idle_secs: u64,
    pub qth: String,
}

/// View data for a chat link.
pub struct ChatStatusLink {
    pub id: String,
    pub state: String,
}

/// Chat status page -- shows users, links, local stream count (auto-refreshes every 10s).
pub fn page_chat_status(
    node_id: &str,
    users: &[ChatStatusUser],
    links: &[ChatStatusLink],
    local_count: usize,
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
                            td { (u.idle_secs) "s" }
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
                        tr {
                            td { (l.id) }
                            td { (l.state) }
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
    config_page("Chat Status", node_id, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_index_links_editor_and_chat_status() {
        let html = page_config_index("N7LEM").into_string();
        assert!(html.contains("/config/editor"));
        assert!(html.contains("/config/chat/status"));
        assert!(html.contains("restart"));
    }

    #[test]
    fn chat_status_page_shows_users_and_links() {
        let users = vec![ChatStatusUser {
            id: "N7LEM".into(),
            name: "John".into(),
            node: "RAZOR".into(),
            topic: "general".into(),
            idle_secs: 42,
            qth: "Portland".into(),
        }];
        let links = vec![ChatStatusLink { id: "VK2DOT".into(), state: "Open".into() }];
        let html = page_chat_status("N7LEM-5", &users, &links, 3).into_string();
        assert!(html.contains("N7LEM"));
        assert!(html.contains("John"));
        assert!(html.contains("RAZOR"));
        assert!(html.contains("general"));
        assert!(html.contains("42s"));
        assert!(html.contains("Portland"));
        assert!(html.contains("VK2DOT"));
        assert!(html.contains("Open"));
        assert!(html.contains("3 local stream(s)"));
        assert!(html.contains("Chat Status"));
    }

    #[test]
    fn chat_status_page_auto_refresh() {
        let html = page_chat_status("N7LEM", &[], &[], 0).into_string();
        assert!(html.contains("setTimeout"));
        assert!(html.contains("10000"));
        assert!(html.contains("reload"));
    }

    #[test]
    fn chat_status_page_disconnect_form() {
        let html = page_chat_status("N7LEM", &[], &[], 0).into_string();
        assert!(html.contains("Disconnect"));
        assert!(html.contains("user_id"));
        assert!(html.contains("POST"));
        assert!(html.contains("/config/chat/status"));
    }

    #[test]
    fn chat_status_empty_tables() {
        let html = page_chat_status("N7LEM", &[], &[], 0).into_string();
        assert!(html.contains("no users connected"));
        assert!(html.contains("no links configured"));
        assert!(html.contains("0 local stream(s)"));
    }

    #[test]
    fn chat_status_escapes_user_input() {
        let users = vec![ChatStatusUser {
            id: "CALL<xss>".into(),
            name: "Name&bad".into(),
            node: "NODE".into(),
            topic: "".into(),
            idle_secs: 0,
            qth: "".into(),
        }];
        let html = page_chat_status("N7LEM", &users, &[], 0).into_string();
        assert!(html.contains("CALL&lt;xss&gt;"));
        assert!(html.contains("Name&amp;bad"));
        assert!(!html.contains("<xss>"));
    }
}
