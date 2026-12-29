// SPDX-License-Identifier: ISC

//! HTML page generators for the web config interface.
//!
//! Each function returns a [`maud::Html`] value.  The pages are maud
//! templates, which escape what is put into them.

use std::io;
use std::path::Path;

use maud::{Html, html};

use crate::layout;
use chatd_client::chat::{User, Via};
use chatd_client::conference::ChatLink;
use internet_utils::rfc822::decoded;
use urf::station;
use urf_mail::charset::Charset;

/// Module-specific CSS rules for config pages.
const EXTRA_CSS: &str = r"
pre { background: #fff; border: 1px solid #ccc; padding: 10px; overflow-x: auto; font-size: 13px; }
.err { padding: 8px; margin: 8px 0; border: 1px solid #900; background: #fdd; }
.section { margin: 16px 0; padding: 10px; background: #e8e8e8; border: 1px solid #ccc; }
.section h3 { margin: 0 0 8px 0; color: #444; }
";

/// Navigation bar for config pages.
fn config_nav(node_id: &station::Id) -> Html {
    html! {
        div.nav {
            strong { (node_id) " Config" }
            " | "
            a href="/" { "Home" }
            a href="/config/" { "Config Index" }
            a href="/config/chat/status" { "Chat Status" }
            a href="/config/file" { "Configuration File" }
        }
    }
}

/// Wrap body content in a config HTML page using the shared layout.
fn config_page(title: &str, node_id: &station::Id, body: &Html) -> Html {
    layout::base_page(title, node_id, &config_nav(node_id), EXTRA_CSS, body)
}

// -- Page generators --

/// Config index page with links to sub-sections.
pub(crate) fn page_config_index(node_id: &station::Id) -> Html {
    let body = html! {
        h2 { "Configuration" }
        ul {
            li { a href="/config/file" { "Configuration file" } }
            li { a href="/config/chat/status" { "Chat status" } }
        }
    };
    layout::page("Config", node_id, &body)
}

// -- Configuration file page --

pub(crate) fn page_config_file(
    node_id: &station::Id,
    path: &Path,
    text: &io::Result<String>,
) -> Html {
    let body = html! {
        h2 { "Configuration File" }
        p { "File: " code { (path.display()) } }
        p { "To change the configuration, edit this file as root and restart the station." }
        @match text {
            Ok(text) => pre { (text) },
            Err(e) => div.err { "The file cannot be read: " (e) },
        }
    };
    config_page("Configuration File", node_id, &body)
}

// -- Chat status page --

pub(crate) fn page_chat_status(
    node_id: &station::Id,
    charset: &Charset,
    users: &[User],
    links: &[ChatLink],
) -> Html {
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
                            td { (decoded(&u.name, charset)) }
                            td { (decoded(u.topic.as_bstr(), charset)) }
                            td { (decoded(&u.qth, charset)) }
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
                    @for link in links {
                        @let state = if link.life.is_linked() { "Open" } else { link.life.name() };
                        tr {
                            td { (link.id) }
                            td { (state) }
                        }
                    }
                }
            }
        }
        script { (Html::from_already_escaped_const("setTimeout(function() { location.reload(true); }, 10000);")) }
    };
    config_page("Chat Status", node_id, &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::station::Id;
    use urf::station::testing::id;

    use chatd_client::chat::{Life, LinkId, Topic};

    fn user(id: &str, name: &str, qth: &str, via: Via) -> User {
        User {
            id: id.parse::<Id>().unwrap(),
            name: name.into(),
            qth: qth.into(),
            node: "RAZOR".parse::<Id>().unwrap(),
            topic: Topic::new("general"),
            via,
        }
    }

    #[test]
    fn config_index_links_configuration_file_and_chat_status() {
        let html = page_config_index(&id("N7LEM")).into_string();
        let (_, shown) = html.split_once("<h2>").unwrap();
        assert_eq!(
            shown,
            "Configuration</h2><ul><li><a href=\"/config/file\">Configuration file</a></li>\
             <li><a href=\"/config/chat/status\">Chat status</a></li></ul></body></html>"
        );
    }

    #[test]
    fn a_chat_user_row_names_the_station_node_name_topic_and_qth() {
        let users = [
            user("N7LEM", "John", "Portland", Via::Link(LinkId(0))),
            user("KZ2X", "Dan", "", Via::Local),
        ];
        let html = page_chat_status(&id("N7LEM-5"), &Charset::default(), &users, &[]).into_string();
        assert!(
            html.contains(
                "<tr><td>N7LEM</td><td>RAZOR</td><td>John</td><td>general</td><td>Portland</td></tr>"
            ),
            "{html}"
        );
        assert!(html.contains("1 local user(s)"), "{html}");
    }

    #[test]
    fn a_chat_users_name_topic_and_qth_are_shown_in_the_mail_character_set() {
        let andre = User {
            name: b"Andr\xE9".into(),
            topic: Topic::new(b"Fran\xE7ais"),
            qth: b"Li\xE8ge".into(),
            ..user("N7LEM", "", "", Via::Local)
        };
        let html = page_chat_status(&id("N7LEM"), &Charset::default(), &[andre], &[]).into_string();
        assert!(html.contains("<td>André</td><td>Français</td><td>Liège</td>"), "{html}");
    }

    #[test]
    fn a_chat_link_row_says_open_or_its_state() {
        let vk2dot = "VK2DOT".parse::<Id>().unwrap();
        let links =
            [Life::Linked, Life::Idle].map(|life| ChatLink { id: vk2dot, alias: None, life });
        let html = page_chat_status(&id("N7LEM"), &Charset::default(), &[], &links).into_string();
        assert!(html.contains("<tr><td>VK2DOT</td><td>Open</td></tr>"), "{html}");
        assert!(html.contains("<tr><td>VK2DOT</td><td>Idle</td></tr>"), "{html}");
    }

    #[test]
    fn chat_status_page_auto_refresh() {
        let html = page_chat_status(&id("N7LEM"), &Charset::default(), &[], &[]).into_string();
        assert!(html.contains("setTimeout(function() { location.reload(true); }, 10000);"));
    }

    #[test]
    fn chat_status_empty_tables() {
        let html = page_chat_status(&id("N7LEM"), &Charset::default(), &[], &[]).into_string();
        assert!(html.contains("no users connected"));
        assert!(html.contains("no links configured"));
        assert!(html.contains("0 local user(s)"));
    }

    #[test]
    fn chat_status_escapes_user_input() {
        let users = [user("N7LEM", "Name&bad", "", Via::Local)];
        let html = page_chat_status(&id("N7LEM"), &Charset::default(), &users, &[]).into_string();
        assert!(html.contains("Name&amp;bad"));
    }
}
