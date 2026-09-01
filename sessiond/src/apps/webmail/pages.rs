// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! HTML page generators for the WebMail interface.
//!
//! All functions are pure: they take data and return `Markup`.
//! Uses maud compile-time templates with automatic escaping.

use maud::{DOCTYPE, Markup, PreEscaped, html};

use crate::apps::http::style;

/// A mail message header for display in the WebMail UI.
///
/// Constructed from `MessageHeader` in the route handlers; this decouples
/// the page generators from the message store types.
#[derive(Debug, Clone)]
pub struct MailHeader {
    pub id: u32,
    pub msg_type: String,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub status: String,
    pub date: String,
}

/// Module-specific CSS rules for WebMail pages.
const EXTRA_CSS: &str = r#"
table { width: 100%; }
form { margin: 10px 0; }
label { display: block; margin: 8px 0 2px; font-weight: bold; }
input[type="text"], input[type="password"] {
    padding: 4px; font-family: monospace; font-size: 14px; width: 300px;
}
textarea { font-family: monospace; font-size: 14px; width: 100%; }
input[type="submit"] {
    margin-top: 10px; padding: 6px 16px; font-size: 14px; cursor: pointer;
}
.error { color: #c00; font-weight: bold; margin: 10px 0; }
.pager { margin: 10px 0; }
.pager a { margin-right: 10px; }
.msg-body { white-space: pre-wrap; background: #fff; padding: 10px;
    border: 1px solid #ccc; margin: 10px 0; font-family: monospace; }
.attachments { margin: 10px 0; }
.attachments a { display: block; margin: 2px 0; }
"#;

/// Navigation bar for authenticated webmail pages.
fn webmail_nav(node_id: &str) -> Markup {
    html! {
        div.nav {
            strong { (node_id) " WebMail" }
            " | "
            a href="/webmail/list" { "Inbox" }
            a href="/webmail/compose" { "Compose" }
            a href="/" { "Back to Node" }
            a href="/webmail/logout" { "Logout" }
        }
    }
}

/// Wrap body content in a full WebMail HTML page.
fn page(title: &str, node_id: &str, body: Markup) -> Markup {
    page_with_refresh(title, node_id, body, false)
}

/// Wrap body content with optional auto-refresh meta tag (5-minute interval).
fn page_with_refresh(title: &str, node_id: &str, body: Markup, auto_refresh: bool) -> Markup {
    html! {
        (DOCTYPE)
        html {
            head {
                title { (node_id) " - WebMail - " (title) }
                @if auto_refresh {
                    meta http-equiv="refresh" content="300";
                }
                style { (PreEscaped(style::BASE_CSS)) (PreEscaped(EXTRA_CSS)) }
                script src="https://unpkg.com/htmx.org@2.0.4"
                    integrity="sha384-HGfztofotfshcF7+8n44JQL2oJmowVChPTg48S+jvZoztPfvwD79OC/LTtG6dMp+"
                    crossorigin="anonymous" {}
            }
            body {
                (webmail_nav(node_id))
                (body)
                script src="/webmail/webscript.js" {}
            }
        }
    }
}

/// Login page with callsign and password fields.
pub fn page_login(node_id: &str, error: Option<&str>) -> Markup {
    html! {
        (DOCTYPE)
        html {
            head {
                title { (node_id) " - WebMail Login" }
                style { (PreEscaped(style::BASE_CSS)) (PreEscaped(EXTRA_CSS)) }
            }
            body {
                div.nav {
                    strong { (node_id) " WebMail" }
                    " | "
                    a href="/" { "Back to Node" }
                }
                h2 { "WebMail Login" }
                @if let Some(msg) = error {
                    p.error { (msg) }
                }
                form method="POST" action="/webmail/login" {
                    label { "station::Id:" }
                    input type="text" name="call" required autofocus;
                    label { "Password:" }
                    input type="password" name="password" required;
                    br;
                    input type="submit" value="Login";
                }
            }
        }
    }
}

/// Paginated message list page.
///
/// `headers` is the slice of messages to show on this page.
/// `page_num` is the current page number (1-based).
/// `total` is the total number of pages.
/// `filter` is the current search/filter string (shown in the UI).
/// `type_filter` is the current type filter (B/P/T/Mine/toMe/fromMe or empty for all).
pub fn page_list(
    node_id: &str,
    headers: &[MailHeader],
    page_num: u32,
    total: u32,
    filter: &str,
    type_filter: &str,
) -> Markup {
    let body = html! {
        h2 { "Messages" }
        div id="message-list" {
            (list_content(headers, page_num, total, filter, type_filter))
        }
    };

    page_with_refresh("Messages", node_id, body, true)
}

/// List content partial: type tabs, filter, table, and pager.
///
/// Returned as the full page body on initial load, and as an htmx
/// partial on subsequent requests (swapped into `#message-list`).
pub fn list_content(
    headers: &[MailHeader],
    page_num: u32,
    total: u32,
    filter: &str,
    type_filter: &str,
) -> Markup {
    let type_tabs: &[(&str, &str)] = &[
        ("", "All"),
        ("P", "Personal"),
        ("B", "Bulletins"),
        ("T", "Traffic"),
        ("Mine", "Mine"),
        ("toMe", "To Me"),
        ("fromMe", "From Me"),
    ];

    html! {
        div.type-tabs style="margin:8px 0;" {
            @for (val, label) in type_tabs {
                @if *val == type_filter {
                    strong { "[" (label) "]" }
                    " "
                } @else {
                    a href=(format!("/webmail/list?type={}&filter={}", val, filter))
                        hx-get=(format!("/webmail/list?type={}&filter={}", val, filter))
                        hx-target="#message-list"
                        hx-push-url="true" { (label) }
                    " "
                }
            }
        }
        form method="GET" action="/webmail/list"
            hx-get="/webmail/list"
            hx-target="#message-list"
            hx-push-url="true" {
            input type="hidden" name="type" value=(type_filter);
            input type="text" name="filter" value=(filter) placeholder="Filter by call...";
            input type="submit" value="Filter";
        }
        table {
            tr {
                th { "ID" } th { "Type" } th { "Status" } th { "From" }
                th { "To" } th { "Subject" } th { "Date" } th {}
            }
            @if headers.is_empty() {
                tr { td colspan="8" { "(no messages)" } }
            } @else {
                @for h in headers {
                    tr id=(format!("msg-{}", h.id)) {
                        td { a href=(format!("/webmail/read/{}", h.id)) { (h.id) } }
                        td { (h.msg_type) }
                        td { (h.status) }
                        td { (h.from) }
                        td { (h.to) }
                        td { a href=(format!("/webmail/read/{}", h.id)) { (h.subject) } }
                        td { (h.date) }
                        td {
                            button hx-post=(format!("/webmail/delete/{}", h.id))
                                hx-target=(format!("#msg-{}", h.id))
                                hx-swap="outerHTML"
                                hx-confirm=(format!("Delete message #{}?", h.id))
                                style="font-size:12px;cursor:pointer;" { "Del" }
                        }
                    }
                }
            }
        }
        @if total > 1 {
            div.pager {
                @if page_num > 1 {
                    a href=(format!("/webmail/list?page={}&filter={}&type={}", page_num - 1, filter, type_filter))
                        hx-get=(format!("/webmail/list?page={}&filter={}&type={}", page_num - 1, filter, type_filter))
                        hx-target="#message-list"
                        hx-push-url="true" {
                        "Previous"
                    }
                }
                (format!(" Page {} of {} ", page_num, total))
                @if page_num < total {
                    a href=(format!("/webmail/list?page={}&filter={}&type={}", page_num + 1, filter, type_filter))
                        hx-get=(format!("/webmail/list?page={}&filter={}&type={}", page_num + 1, filter, type_filter))
                        hx-target="#message-list"
                        hx-push-url="true" {
                        "Next"
                    }
                }
            }
        }
    }
}

/// Message reading page with optional prev/next navigation.
pub fn page_read(node_id: &str, header: &MailHeader, body: &str, attachments: &[String]) -> Markup {
    page_read_with_nav(node_id, header, body, attachments, None, None)
}

/// Message reading page with prev/next navigation links.
pub fn page_read_with_nav(
    node_id: &str,
    header: &MailHeader,
    body: &str,
    attachments: &[String],
    prev_id: Option<u32>,
    next_id: Option<u32>,
) -> Markup {
    let confirm_msg = format!("return confirm('Delete message #{}?')", header.id);

    let content = html! {
        h2 { "Message #" (header.id) }
        table {
            tr { td { strong { "From" } } td { (header.from) } }
            tr { td { strong { "To" } } td { (header.to) } }
            tr { td { strong { "Subject" } } td { (header.subject) } }
            tr { td { strong { "Type" } } td { (header.msg_type) } }
            tr { td { strong { "Status" } } td { (header.status) } }
            tr { td { strong { "Date" } } td { (header.date) } }
        }
        div.msg-body { (body) }
        @if !attachments.is_empty() {
            div.attachments {
                h3 { "Attachments" }
                @for (i, name) in attachments.iter().enumerate() {
                    a href=(format!("/webmail/attachment/{}/{}", header.id, i)) { (name) }
                }
            }
        }
        @if let Some(pid) = prev_id {
            a href=(format!("/webmail/read/{}", pid)) {
                (PreEscaped("&#x25C0;")) " Previous"
            }
            " | "
        }
        a href=(format!("/webmail/reply/{}", header.id)) { "Reply" }
        " | "
        a href=(format!("/webmail/forward/{}", header.id)) { "Forward" }
        " | "
        a href=(format!("/webmail/display-text/{}", header.id)) { "Display as Text" }
        " | "
        form method="POST" action=(format!("/webmail/delete/{}", header.id)) style="display:inline" {
            input type="submit" value="Delete" onclick=(PreEscaped(&confirm_msg));
        }
        " | "
        a href="/webmail/list" { "Back to list" }
        @if let Some(nid) = next_id {
            " | "
            a href=(format!("/webmail/read/{}", nid)) {
                "Next " (PreEscaped("&#x25B6;"))
            }
        }
    };

    page("Read Message", node_id, content)
}

/// Compose / reply page.
///
/// If `reply_id` is set, the form includes a hidden field to track the original message.
/// `msg_type` is one of "P", "B", "T" (Personal, Bulletin, Traffic).
/// `bid` is the Bulletin ID for B-type messages.
pub fn page_compose(
    node_id: &str,
    to: &str,
    subject: &str,
    body: &str,
    reply_id: Option<u32>,
) -> Markup {
    page_compose_with_type(node_id, to, subject, body, reply_id, "P", "")
}

/// Extended compose page with message type and BID fields.
pub fn page_compose_with_type(
    node_id: &str,
    to: &str,
    subject: &str,
    body: &str,
    reply_id: Option<u32>,
    msg_type: &str,
    bid: &str,
) -> Markup {
    let content = html! {
        h2 { "Compose Message" }
        form method="POST" action="/webmail/compose" enctype="multipart/form-data" {
            @if let Some(id) = reply_id {
                input type="hidden" name="reply_id" value=(id);
            }
            label { "Type:" }
            select name="msg_type" {
                option value="P" selected[msg_type == "P"] { "Personal" }
                option value="B" selected[msg_type == "B"] { "Bulletin" }
                option value="T" selected[msg_type == "T"] { "NTS Traffic" }
            }
            label { "To:" }
            input type="text" name="to" value=(to) required;
            label { "Subject:" }
            input type="text" name="subject" value=(subject);
            label { "BID (for bulletins):" }
            input type="text" name="bid" value=(bid);
            label { "Body:" }
            textarea name="body" rows="15" cols="80" { (body) }
            label { "Attachments:" }
            input type="file" name="attachment" multiple;
            br;
            input type="submit" value="Send";
        }
        a href="/webmail/list" { "Cancel" }
    };

    page("Compose", node_id, content)
}

/// Error page.
pub fn page_error(node_id: &str, msg: &str) -> Markup {
    let body = html! {
        h2 { "Error" }
        p.error { (msg) }
        a href="/webmail/list" { "Back to list" }
    };
    page("Error", node_id, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_page_contains_form() {
        let html = page_login("N7LEM", None).into_string();
        assert!(html.contains("WebMail Login"));
        assert!(html.contains("<form"));
        assert!(html.contains("name=\"call\""));
        assert!(html.contains("name=\"password\""));
        assert!(html.contains("N7LEM"));
    }

    #[test]
    fn login_page_shows_error() {
        let html = page_login("N7LEM", Some("Bad password")).into_string();
        assert!(html.contains("Bad password"));
        assert!(html.contains("class=\"error\""));
    }

    #[test]
    fn list_page_empty() {
        let html = page_list("N7LEM", &[], 1, 1, "", "").into_string();
        assert!(html.contains("(no messages)"));
        assert!(html.contains("Messages"));
    }

    #[test]
    fn list_page_with_messages() {
        let headers = vec![
            MailHeader {
                id: 1,
                msg_type: "P".into(),
                from: "N7LEM".into(),
                to: "VK2DOT".into(),
                subject: "Hello".into(),
                status: "N".into(),
                date: "2024-01-15".into(),
            },
            MailHeader {
                id: 2,
                msg_type: "B".into(),
                from: "W1AW".into(),
                to: "WX".into(),
                subject: "Weather".into(),
                status: "F".into(),
                date: "2024-01-16".into(),
            },
        ];
        let html = page_list("N7LEM", &headers, 1, 1, "", "").into_string();
        assert!(html.contains("N7LEM"));
        assert!(html.contains("VK2DOT"));
        assert!(html.contains("Hello"));
        assert!(html.contains("/webmail/read/1"));
        assert!(html.contains("Weather"));
    }

    #[test]
    fn list_page_pagination() {
        let html = page_list("N7LEM", &[], 2, 5, "", "").into_string();
        assert!(html.contains("Page 2 of 5"));
        assert!(html.contains("Previous"));
        assert!(html.contains("Next"));
    }

    #[test]
    fn list_page_first_page_no_previous() {
        let html = page_list("N7LEM", &[], 1, 3, "", "").into_string();
        assert!(!html.contains("Previous"));
        assert!(html.contains("Next"));
    }

    #[test]
    fn list_page_last_page_no_next() {
        let html = page_list("N7LEM", &[], 3, 3, "", "").into_string();
        assert!(html.contains("Previous"));
        assert!(!html.contains("Next"));
    }

    #[test]
    fn read_page_shows_header() {
        let header = MailHeader {
            id: 42,
            msg_type: "P".into(),
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            subject: "Test Subject".into(),
            status: "N".into(),
            date: "2024-01-15".into(),
        };
        let html = page_read("N7LEM", &header, "Hello, world!", &[]).into_string();
        assert!(html.contains("Message #42"));
        assert!(html.contains("Test Subject"));
        assert!(html.contains("Hello, world!"));
        assert!(html.contains("/webmail/reply/42"));
    }

    #[test]
    fn read_page_with_attachments() {
        let header = MailHeader {
            id: 10,
            msg_type: "P".into(),
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            subject: "With file".into(),
            status: "N".into(),
            date: "2024-01-15".into(),
        };
        let attachments = vec!["document.pdf".to_string(), "photo.jpg".to_string()];
        let html = page_read("N7LEM", &header, "body text", &attachments).into_string();
        assert!(html.contains("Attachments"));
        assert!(html.contains("document.pdf"));
        assert!(html.contains("photo.jpg"));
        assert!(html.contains("/webmail/attachment/10/0"));
        assert!(html.contains("/webmail/attachment/10/1"));
    }

    #[test]
    fn compose_page_empty() {
        let html = page_compose("N7LEM", "", "", "", None).into_string();
        assert!(html.contains("Compose Message"));
        assert!(html.contains("name=\"to\""));
        assert!(html.contains("name=\"subject\""));
        assert!(html.contains("name=\"body\""));
        assert!(html.contains("name=\"msg_type\""));
        assert!(html.contains("type=\"file\""));
        assert!(html.contains("multipart/form-data"));
    }

    #[test]
    fn compose_page_reply_prefilled() {
        let html =
            page_compose("N7LEM", "VK2DOT", "Re: Hello", "quoted text", Some(5)).into_string();
        assert!(html.contains("value=\"VK2DOT\""));
        assert!(html.contains("value=\"Re: Hello\""));
        assert!(html.contains("quoted text"));
        assert!(html.contains("name=\"reply_id\" value=\"5\""));
    }

    #[test]
    fn error_page_shows_message() {
        let html = page_error("N7LEM", "Something went wrong").into_string();
        assert!(html.contains("Something went wrong"));
        assert!(html.contains("Error"));
        assert!(html.contains("class=\"error\""));
    }

    #[test]
    fn compose_page_with_type_and_bid() {
        let html = page_compose_with_type("N7LEM", "WX", "Bulletin", "", None, "B", "N7LEM_WX001")
            .into_string();
        assert!(html.contains("selected>Bulletin"));
        assert!(html.contains("name=\"msg_type\""));
        assert!(html.contains("N7LEM_WX001"));
        assert!(html.contains("name=\"bid\""));
    }

    #[test]
    fn read_page_with_nav_links() {
        let header = MailHeader {
            id: 42,
            msg_type: "P".into(),
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            subject: "Test".into(),
            status: "N".into(),
            date: "2024-01-15".into(),
        };
        let html =
            page_read_with_nav("N7LEM", &header, "body", &[], Some(41), Some(43)).into_string();
        assert!(html.contains("/webmail/read/41"));
        assert!(html.contains("/webmail/read/43"));
        assert!(html.contains("Previous"));
        assert!(html.contains("Next"));
    }

    #[test]
    fn read_page_no_prev_link() {
        let header = MailHeader {
            id: 1,
            msg_type: "P".into(),
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            subject: "First".into(),
            status: "N".into(),
            date: "2024-01-15".into(),
        };
        let html = page_read_with_nav("N7LEM", &header, "body", &[], None, Some(2)).into_string();
        assert!(!html.contains("Previous"));
        assert!(html.contains("Next"));
    }

    #[test]
    fn read_page_delete_confirm() {
        let header = MailHeader {
            id: 99,
            msg_type: "P".into(),
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            subject: "Del test".into(),
            status: "N".into(),
            date: "2024-01-15".into(),
        };
        let html = page_read("N7LEM", &header, "body", &[]).into_string();
        assert!(html.contains("confirm("));
        assert!(html.contains("Delete message #99"));
    }

    #[test]
    fn html_escaping_in_pages() {
        let header = MailHeader {
            id: 1,
            msg_type: "P".into(),
            from: "<script>alert('xss')</script>".into(),
            to: "A&B".into(),
            subject: "Test\"subject".into(),
            status: "N".into(),
            date: "2024-01-15".into(),
        };
        let html = page_read("N7LEM", &header, "<b>bold</b>", &[]).into_string();
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains("A&amp;B"));
        assert!(html.contains("Test&quot;subject"));
        assert!(html.contains("&lt;b&gt;bold&lt;/b&gt;"));
    }

    #[test]
    fn list_page_type_filter_tabs() {
        let html = page_list("N7LEM", &[], 1, 1, "", "B").into_string();
        assert!(html.contains("<strong>[Bulletins]</strong>"));
        assert!(html.contains(">All</a>"));
        assert!(html.contains(">Personal</a>"));
    }

    #[test]
    fn list_page_type_filter_all_selected() {
        let html = page_list("N7LEM", &[], 1, 1, "", "").into_string();
        assert!(html.contains("<strong>[All]</strong>"));
        assert!(html.contains(">Bulletins</a>"));
        assert!(html.contains(">Personal</a>"));
    }

    #[test]
    fn list_page_preserves_type_in_pager() {
        let html = page_list("N7LEM", &[], 2, 5, "", "P").into_string();
        assert!(html.contains("type=P"));
    }

    #[test]
    fn list_page_preserves_type_in_filter_form() {
        let html = page_list("N7LEM", &[], 1, 1, "", "Mine").into_string();
        assert!(html.contains("name=\"type\" value=\"Mine\""));
    }

    #[test]
    fn webscript_js_included() {
        let html = page_list("N7LEM", &[], 1, 1, "", "").into_string();
        assert!(html.contains("webscript.js"));
    }

    #[test]
    fn compose_page_has_file_input() {
        let html = page_compose("N7LEM", "", "", "", None).into_string();
        assert!(html.contains("type=\"file\""));
        assert!(html.contains("multipart/form-data"));
        assert!(html.contains("multiple"));
    }

    #[test]
    fn read_page_has_forward_link() {
        let header = MailHeader {
            id: 42,
            msg_type: "P".into(),
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            subject: "Test".into(),
            status: "N".into(),
            date: "2024-01-15".into(),
        };
        let html = page_read("N7LEM", &header, "body", &[]).into_string();
        assert!(html.contains("/webmail/forward/42"));
        assert!(html.contains("Forward"));
    }

    #[test]
    fn read_page_has_display_text_link() {
        let header = MailHeader {
            id: 42,
            msg_type: "P".into(),
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            subject: "Test".into(),
            status: "N".into(),
            date: "2024-01-15".into(),
        };
        let html = page_read("N7LEM", &header, "body", &[]).into_string();
        assert!(html.contains("/webmail/display-text/42"));
        assert!(html.contains("Display as Text"));
    }

    #[test]
    fn list_page_has_auto_refresh_meta() {
        let html = page_list("N7LEM", &[], 1, 1, "", "").into_string();
        assert!(html.contains("http-equiv=\"refresh\""));
        assert!(html.contains("content=\"300\""));
    }

    #[test]
    fn list_page_includes_htmx() {
        let html = page_list("N7LEM", &[], 1, 1, "", "").into_string();
        assert!(html.contains("htmx.org"));
    }

    #[test]
    fn list_page_has_htmx_attributes() {
        let html = page_list("N7LEM", &[], 2, 5, "N7LEM", "P").into_string();
        assert!(html.contains("hx-get="));
        assert!(html.contains("hx-target=\"#message-list\""));
        assert!(html.contains("hx-push-url=\"true\""));
    }

    #[test]
    fn list_content_is_partial() {
        let html = list_content(&[], 1, 1, "", "").into_string();
        // Partial: no DOCTYPE, no <html>, no <head>
        assert!(!html.contains("<!DOCTYPE"));
        assert!(!html.contains("<html>"));
        // But contains the table
        assert!(html.contains("<table>"));
        assert!(html.contains("(no messages)"));
    }

    #[test]
    fn list_content_has_inline_delete() {
        let headers = vec![MailHeader {
            id: 7,
            msg_type: "P".into(),
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            subject: "Test".into(),
            status: "N".into(),
            date: "2024-01-15".into(),
        }];
        let html = list_content(&headers, 1, 1, "", "").into_string();
        assert!(html.contains("hx-post=\"/webmail/delete/7\""));
        assert!(html.contains("hx-confirm="));
        assert!(html.contains("id=\"msg-7\""));
    }
}
