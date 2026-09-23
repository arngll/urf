// SPDX-License-Identifier: MIT

//! HTML page generators for the mail admin interface.
//!
//! Each function takes a View struct with just the fields needed for display,
//! and returns a `Markup` value rendered by maud's compile-time templates
//! with automatic escaping.

use std::time::Duration;

use maud::{Markup, html};

use crate::apps::http::layout;
use crate::types::message;

/// Module-specific CSS rules for mail admin pages.
const EXTRA_CSS: &str = r#"
form label { display: inline-block; width: 220px; font-weight: bold; }
form input[type="text"], form input[type="number"], form input[type="password"] {
    width: 300px; padding: 2px 4px; font-family: monospace;
}
form textarea { width: 600px; font-family: monospace; padding: 4px; }
form input[type="submit"] {
    margin-top: 10px; padding: 4px 16px; font-family: monospace; cursor: pointer;
}
.field { margin: 4px 0; }
.section { margin: 16px 0; padding: 10px; background: #e8e8e8; border: 1px solid #ccc; }
.section h3 { margin: 0 0 8px 0; color: #444; }
.msg-killed { color: #999; text-decoration: line-through; }
.msg-held { color: #cc6600; }
.btn-danger { background: #cc3333; color: white; border: none; padding: 4px 12px; cursor: pointer; }
.btn-danger:hover { background: #aa2222; }
"#;

/// Navigation bar for mail admin pages.
fn mail_nav(bbs_id: &str) -> Markup {
    html! {
        div.nav {
            strong { (bbs_id) " Mail Admin" }
            " | "
            a href="/" { "Node Home" }
            a href="/mail-admin/" { "Mail Index" }
            a href="/mail-admin/status" { "Status" }
            a href="/mail-admin/msgs" { "Messages" }
            a href="/mail-admin/users" { "Users" }
            a href="/mail-admin/fwd" { "Forwarding" }
            a href="/mail-admin/wp" { "White Pages" }
            a href="/mail-admin/hk" { "Housekeeping" }
            a href="/mail-admin/welcome" { "Welcome Msg" }
        }
    }
}

/// Wrap body content in a mail admin HTML page.
fn mail_page(title: &str, bbs_id: &str, body: &Markup) -> Markup {
    layout::base_page(&format!("Mail Admin: {title}"), bbs_id, &mail_nav(bbs_id), EXTRA_CSS, body)
}

/// Mail admin index page.
pub(crate) fn page_index(
    bbs_id: &str,
    msg_count: usize,
    user_count: usize,
    next_id: message::Id,
) -> Markup {
    let body = html! {
        h2 { "Mail Administration" }
        table {
            tr { td { "BBS Callsign" } td { (bbs_id) } }
            tr { td { "Messages" } td { (msg_count) } }
            tr { td { "User Profiles" } td { (user_count) } }
            tr {
                td { "Next Message Number" }
                td {
                    form method="post" action="/mail-admin/next" {
                        input type="number" name="next" value=(next_id.0) min=(next_id.0 + 1);
                        input type="submit" value="Set";
                    }
                }
            }
        }
        h3 { "Administration" }
        ul {
            li { a href="/mail-admin/status" { "Status" } " — Active sessions, queue lengths" }
            li { a href="/mail-admin/msgs" { "Messages" } " — Browse, edit, kill messages" }
            li { a href="/mail-admin/users" { "Users" } " — User profile management" }
            li { a href="/mail-admin/fwd" { "Forwarding" } " — Forward partner configuration" }
            li { a href="/mail-admin/wp" { "White Pages" } " — WP record management" }
            li { a href="/mail-admin/hk" { "Housekeeping" } " — Message lifetime settings" }
            li { a href="/mail-admin/welcome" { "Welcome Message" } " — Edit BBS welcome text" }
        }
    };
    mail_page("Index", bbs_id, &body)
}

/// Status page.
pub(crate) fn page_status(
    bbs_id: &str,
    msg_count: usize,
    fwd_partner_count: usize,
    fwd_queues: &[(crate::types::station::Id, usize)],
) -> Markup {
    let body = html! {
        h2 { "Mail Status" }
        table {
            tr { td { "Total Messages" } td { (msg_count) } }
            tr { td { "Forwarding Partners" } td { (fwd_partner_count) } }
        }
        div.section {
            h3 { "Forwarding Queues" }
            @if fwd_queues.is_empty() {
                p { "No messages queued for forwarding." }
            } @else {
                table {
                    tr { th { "Partner" } th { "Waiting" } }
                    @for (id, waiting) in fwd_queues {
                        tr { td { (id) } td { (waiting) } }
                    }
                }
            }
        }
    };
    mail_page("Status", bbs_id, &body)
}

/// Message list entry.
pub(crate) struct MsgListEntry {
    pub id: u32,
    pub msg_type: String,
    pub status: String,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub size: usize,
    pub created: String,
    pub is_killed: bool,
    pub is_held: bool,
}

fn pager(page_num: usize, total_pages: usize, filter: &str) -> Markup {
    html! {
        @if total_pages > 1 {
            p {
                @if page_num > 1 {
                    a href=(format!("/mail-admin/msgs?page={}&filter={}", page_num - 1, filter)) { "Prev" }
                    " "
                }
                "Page " (page_num) " of " (total_pages) " "
                @if page_num < total_pages {
                    a href=(format!("/mail-admin/msgs?page={}&filter={}", page_num + 1, filter)) { "Next" }
                }
            }
        }
    }
}

/// Message list page.
pub(crate) fn page_msg_list(
    bbs_id: &str,
    messages: &[MsgListEntry],
    total: usize,
    page_num: usize,
    page_size: usize,
    filter: &str,
) -> Markup {
    let total_pages = total.div_ceil(page_size);
    let body = html! {
        h2 { "Messages (" (total) ")" }
        form method="get" action="/mail-admin/msgs" {
            label { "Filter (FROM/TO/BID):" }
            input type="text" name="filter" value=(filter);
            input type="submit" value="Filter";
            " " a href="/mail-admin/msgs" { "Clear" }
        }
        (pager(page_num, total_pages, filter))
        table {
            tr { th { "ID" } th { "Type" } th { "Status" } th { "From" } th { "To" } th { "Subject" } th { "Size" } th { "Created" } }
            @if messages.is_empty() {
                tr { td colspan="8" { "(no messages)" } }
            } @else {
                @for m in messages {
                    @let class = if m.is_killed { "msg-killed" } else if m.is_held { "msg-held" } else { "" };
                    tr class=(class) {
                        td { a href=(format!("/mail-admin/msg/{}", m.id)) { (m.id) } }
                        td { (m.msg_type) }
                        td { (m.status) }
                        td { (m.from) }
                        td { (m.to) }
                        td { (m.subject) }
                        td { (m.size) }
                        td { (m.created) }
                    }
                }
            }
        }
        (pager(page_num, total_pages, filter))
    };
    mail_page("Messages", bbs_id, &body)
}

/// Message detail.
pub(crate) struct MsgDetail {
    pub id: u32,
    pub msg_type: String,
    pub status: String,
    pub from: String,
    pub to: String,
    pub at: String,
    pub bid: String,
    pub subject: String,
    pub size: usize,
    pub created: String,
    pub body: String,
    pub attachments: Vec<crate::types::message::Attachment>,
}

/// Message detail page.
pub(crate) fn page_msg_detail(bbs_id: &str, msg: &MsgDetail) -> Markup {
    let body = html! {
        h2 { "Message " (msg.id) }
        table {
            tr { td { "ID" } td { (msg.id) } }
            tr { td { "Type" } td { (msg.msg_type) } }
            tr { td { "Status" } td { (msg.status) } }
            tr { td { "From" } td { (msg.from) } }
            tr { td { "To" } td { (msg.to) } }
            tr { td { "@" } td { (msg.at) } }
            tr { td { "BID" } td { (msg.bid) } }
            tr { td { "Subject" } td { (msg.subject) } }
            tr { td { "Size" } td { (msg.size) } }
            tr { td { "Created" } td { (msg.created) } }
        }
        div.section {
            h3 { "Body" }
            pre { (msg.body) }
        }
        @if !msg.attachments.is_empty() {
            h3 { "Attachments" }
            ul {
                @for (idx, attachment) in msg.attachments.iter().enumerate() {
                    li {
                        a href=(format!("/mail-admin/msg/{}/attachment/{}", msg.id, idx)) { (attachment.name) }
                        " (" (attachment.size) " bytes)"
                    }
                }
            }
        }
        form method="post" action=(format!("/mail-admin/msg/{}/action", msg.id)) style="display:inline" {
            input type="hidden" name="action" value="kill";
            input type="submit" class="btn-danger" value="Kill Message";
        }
        " "
        form method="post" action=(format!("/mail-admin/msg/{}/action", msg.id)) style="display:inline" {
            input type="hidden" name="action" value="hold";
            input type="submit" value="Hold";
        }
        " "
        form method="post" action=(format!("/mail-admin/msg/{}/action", msg.id)) style="display:inline" {
            input type="hidden" name="action" value="unhold";
            input type="submit" value="Unhold";
        }
        " "
        a href=(format!("/mail-admin/msg/{}/download", msg.id)) { "Download as Text" }
        p { a href="/mail-admin/msgs" { "Back to Messages" } }
    };
    mail_page("Message Detail", bbs_id, &body)
}

/// User list entry.
pub(crate) struct UserListEntry {
    pub call: String,
    pub name: String,
    pub homebbs: String,
    pub last_connected: String,
}

/// User list page.
pub(crate) fn page_user_list(bbs_id: &str, users: &[UserListEntry]) -> Markup {
    let body = html! {
        h2 { "Users (" (users.len()) ")" }
        table {
            tr { th { "Callsign" } th { "Name" } th { "HomeBBS" } th { "Last Connected" } }
            @if users.is_empty() {
                tr { td colspan="4" { "(no users)" } }
            } @else {
                @for u in users {
                    tr {
                        td { a href=(format!("/mail-admin/user/{}", u.call)) { (u.call) } }
                        td { (u.name) }
                        td { (u.homebbs) }
                        td { (u.last_connected) }
                    }
                }
            }
        }
    };
    mail_page("Users", bbs_id, &body)
}

/// User detail.
pub(crate) struct UserDetail {
    pub call: String,
    pub name: String,
    pub homebbs: String,
    pub qth: String,
    pub zip: String,
    pub page_len: u16,
    pub is_sysop: bool,
    pub is_expert: bool,
    pub last_connected: String,
    pub last_listed: u32,
    pub disabled: bool,
    pub key_only: bool,
    pub ssh_keys: String,
}

/// User detail/edit page.
pub(crate) fn page_user_detail(bbs_id: &str, user: &UserDetail) -> Markup {
    let body = html! {
        h2 { "User: " (user.call) }
        form method="post" action=(format!("/mail-admin/user/{}", user.call)) {
            div.section {
                h3 { "Profile" }
                div.field { label { "Callsign:" } (user.call) " (read only)" }
                div.field { label { "Name:" } input type="text" name="name" value=(user.name); }
                div.field { label { "Home BBS:" } input type="text" name="homebbs" value=(user.homebbs); }
                div.field { label { "QTH:" } input type="text" name="qth" value=(user.qth); }
                div.field { label { "ZIP:" } input type="text" name="zip" value=(user.zip); }
                div.field { label { "Page Length:" } input type="number" name="page_len" value=(user.page_len); }
                div.field { label { "Last Listed:" } input type="number" name="last_listed" value=(user.last_listed); }
            }
            div.section {
                h3 { "Settings" }
                div.field { label { "Sysop:" } input type="checkbox" name="sysop" value="1" checked[user.is_sysop]; }
                div.field { label { "Expert:" } input type="checkbox" name="expert" value="1" checked[user.is_expert]; }
                div.field { label { "Disabled:" } input type="checkbox" name="disabled" value="1" checked[user.disabled]; }
                div.field { label { "Key only:" } input type="checkbox" name="key_only" value="1" checked[user.key_only]; }
            }
            div.section {
                h3 { "SSH keys" }
                textarea name="ssh_keys" rows="4" cols="72" { (user.ssh_keys) }
            }
            div.section {
                h3 { "Password" }
                div.field { label { "New Password:" } input type="password" name="password"; }
                p { "(Leave blank to keep current password)" }
            }
            input type="submit" value="Save User";
        }
        p { "Last Connected: " (user.last_connected) }
        p { a href="/mail-admin/users" { "Back to Users" } }
    };
    mail_page("User Detail", bbs_id, &body)
}

/// Forwarding partner list entry.
pub(crate) struct FwdPartnerEntry {
    pub id: String,
    pub queue_len: usize,
    pub interval: Option<Duration>,
    pub enabled: bool,
}

/// Forwarding overview page.
pub(crate) fn page_fwd_list(bbs_id: &str, partners: &[FwdPartnerEntry]) -> Markup {
    let body = html! {
        h2 { "Forwarding Partners (" (partners.len()) ")" }
        table {
            tr { th { "Callsign" } th { "Queue" } th { "Interval" } th { "Enabled" } }
            @if partners.is_empty() {
                tr { td colspan="4" { "(no forwarding partners)" } }
            } @else {
                @for p in partners {
                    tr {
                        td { a href=(format!("/mail-admin/fwd/{}", p.id)) { (p.id) } }
                        td { (p.queue_len) }
                        td { (timer(p.interval)) }
                        td { @if p.enabled { "Yes" } @else { "No" } }
                    }
                }
            }
        }
    };
    mail_page("Forwarding", bbs_id, &body)
}

fn timer(interval: Option<Duration>) -> String {
    match interval {
        Some(interval) => crate::types::duration::friendly(interval),
        None => "none".to_owned(),
    }
}

/// Forwarding partner detail.
pub(crate) struct FwdPartnerDetail {
    pub id: String,
    pub to_calls: String,
    pub at_calls: String,
    pub ha_patterns: String,
    pub fwd_interval: Option<Duration>,
    pub max_block_size: usize,
    pub allow_b1: bool,
    pub reverse: bool,
    pub personal_only: bool,
    pub connect_script: String,
    pub queue_len: usize,
}

/// Forwarding partner detail page.
pub(crate) fn page_fwd_detail(bbs_id: &str, p: &FwdPartnerDetail) -> Markup {
    let body = html! {
        h2 { "Forward Partner: " (p.id) }
        div.section {
            h3 { "Routing" }
            div.field { label { "TO Calls:" } span { (p.to_calls) } }
            div.field { label { "AT Calls:" } span { (p.at_calls) } }
            div.field { label { "HA Patterns:" } span { (p.ha_patterns) } }
        }
        div.section {
            h3 { "Settings" }
            div.field { label { "Interval:" } span { (timer(p.fwd_interval)) } }
            div.field { label { "Max Block Size:" } span { (p.max_block_size) } }
            div.field { label { "Allow B1 (LZH):" } span { (p.allow_b1) } }
            div.field { label { "Reverse Forward:" } span { (p.reverse) } }
            div.field { label { "Personal Only:" } span { (p.personal_only) } }
        }
        div.section {
            h3 { "Connect Script" }
            pre { (p.connect_script) }
        }
        p { "Queue Length: " (p.queue_len) }
        p { a href="/mail-admin/fwd" { "Back to Forwarding" } }
    };
    mail_page("Forward Detail", bbs_id, &body)
}

/// White Pages list entry.
pub(crate) struct WpListEntry {
    pub call: String,
    pub wp_type: String,
    pub homebbs: String,
    pub name: String,
    pub qth: String,
    pub seen_count: u16,
}

/// White Pages management page.
pub(crate) fn page_wp_list(bbs_id: &str, records: &[WpListEntry]) -> Markup {
    let body = html! {
        h2 { "White Pages (" (records.len()) ")" }
        table {
            tr { th { "Callsign" } th { "Type" } th { "HomeBBS" } th { "Name" } th { "QTH" } th { "Seen" } }
            @if records.is_empty() {
                tr { td colspan="6" { "(no records)" } }
            } @else {
                @for r in records {
                    tr {
                        td { a href=(format!("/mail-admin/wp/{}", r.call)) { (r.call) } }
                        td { (r.wp_type) }
                        td { (r.homebbs) }
                        td { (r.name) }
                        td { (r.qth) }
                        td { (r.seen_count) }
                    }
                }
            }
        }
    };
    mail_page("White Pages", bbs_id, &body)
}

/// WP detail.
pub(crate) struct WpDetail {
    pub call: String,
    pub wp_type: String,
    pub first_homebbs: String,
    pub second_homebbs: String,
    pub name: String,
    pub first_qth: String,
    pub second_qth: String,
    pub first_zip: String,
    pub second_zip: String,
    pub seen_count: u16,
    pub last_modified: String,
    pub last_seen: String,
}

/// WP detail page.
pub(crate) fn page_wp_detail(bbs_id: &str, wp: &WpDetail) -> Markup {
    let body = html! {
        h2 { "WP: " (wp.call) }
        table {
            tr { td { "Callsign" } td { (wp.call) } }
            tr { td { "Type" } td { (wp.wp_type) } }
            tr { td { "Name" } td { (wp.name) } }
            tr { td { "Primary HomeBBS" } td { (wp.first_homebbs) } }
            tr { td { "Secondary HomeBBS" } td { (wp.second_homebbs) } }
            tr { td { "Primary QTH" } td { (wp.first_qth) } }
            tr { td { "Secondary QTH" } td { (wp.second_qth) } }
            tr { td { "Primary ZIP" } td { (wp.first_zip) } }
            tr { td { "Secondary ZIP" } td { (wp.second_zip) } }
            tr { td { "Seen Count" } td { (wp.seen_count) } }
            tr { td { "Last Modified" } td { (wp.last_modified) } }
            tr { td { "Last Seen" } td { (wp.last_seen) } }
        }
        p { a href="/mail-admin/wp" { "Back to White Pages" } }
    };
    mail_page("WP Detail", bbs_id, &body)
}

/// Housekeeping config.
pub(crate) struct HkConfig {
    pub personal_read: u64,
    pub personal_unread: u64,
    pub personal_fwd: u64,
    pub personal_not_fwd: u64,
    pub bulletin_fwd: u64,
    pub bulletin_not_fwd: u64,
    pub traffic_delivered: u64,
    pub traffic_fwd: u64,
    pub traffic_unfwd: u64,
    pub bid_lifetime: u64,
    pub maint_interval: Option<std::time::Duration>,
}

/// Housekeeping config page.
pub(crate) fn page_housekeeping(bbs_id: &str, hk: &HkConfig) -> Markup {
    let body = html! {
        h2 { "Housekeeping Configuration" }
        div.section {
            h3 { "Personal Message Lifetimes (days)" }
            div.field { label { "Read:" } span { (hk.personal_read) } }
            div.field { label { "Unread:" } span { (hk.personal_unread) } }
            div.field { label { "Forwarded:" } span { (hk.personal_fwd) } }
            div.field { label { "Not Forwarded:" } span { (hk.personal_not_fwd) } }
        }
        div.section {
            h3 { "Bulletin Lifetimes (days)" }
            div.field { label { "Forwarded:" } span { (hk.bulletin_fwd) } }
            div.field { label { "Not Forwarded:" } span { (hk.bulletin_not_fwd) } }
        }
        div.section {
            h3 { "NTS Traffic Lifetimes (days)" }
            div.field { label { "Delivered:" } span { (hk.traffic_delivered) } }
            div.field { label { "Forwarded:" } span { (hk.traffic_fwd) } }
            div.field { label { "Unforwarded:" } span { (hk.traffic_unfwd) } }
        }
        div.section {
            h3 { "Other" }
            div.field { label { "BID Lifetime (days):" } span { (hk.bid_lifetime) } }
            div.field { label { "Maint Interval:" }
                @if let Some(d) = hk.maint_interval {
                    span { (crate::types::duration::friendly(d)) }
                } @else {
                    span { "(disabled)" }
                }
            }
        }
    };
    mail_page("Housekeeping", bbs_id, &body)
}

/// Welcome message editor page.
pub(crate) fn page_welcome(bbs_id: &str, welcome_text: &str) -> Markup {
    let body = html! {
        h2 { "Welcome Message" }
        form method="post" action="/mail-admin/welcome" {
            textarea name="welcome" rows="12" cols="80" { (welcome_text) }
            br;
            input type="submit" value="Save Welcome Message";
        }
    };
    mail_page("Welcome", bbs_id, &body)
}

/// Confirmation page after saving.
pub(crate) fn page_saved(section: &str, bbs_id: &str) -> Markup {
    let body = html! {
        h2 { "Saved" }
        p { (section) " has been saved." }
        p { a href="/mail-admin/" { "Back to Mail Admin" } }
    };
    mail_page("Saved", bbs_id, &body)
}

pub(crate) fn page_refused(bbs_id: &str, why: &str) -> Markup {
    let body = html! {
        h2 { "Not changed" }
        p { (why) }
        p { a href="/mail-admin/" { "Back to Mail Admin" } }
    };
    mail_page("Not changed", bbs_id, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_shows_the_next_message_number_and_takes_a_new_one() {
        let html = page_index("N7LEM", 0, 0, message::Id(43)).into_string();
        assert!(html.contains(r#"<form method="post" action="/mail-admin/next">"#));
        assert!(html.contains(r#"<input type="number" name="next" value="43" min="44">"#));
    }

    #[test]
    fn index_page_contains_counts() {
        let html = page_index("N7LEM-1", 42, 10, message::Id(1)).into_string();
        assert!(html.contains("<tr><td>BBS Callsign</td><td>N7LEM-1</td></tr>"), "{html}");
        assert!(html.contains("<tr><td>Messages</td><td>42</td></tr>"), "{html}");
        assert!(html.contains("<tr><td>User Profiles</td><td>10</td></tr>"), "{html}");
    }

    #[test]
    fn msg_list_page_empty() {
        let html = page_msg_list("N7LEM", &[], 0, 1, 50, "").into_string();
        assert!(html.contains("(no messages)"));
    }

    #[test]
    fn msg_list_page_with_entries() {
        let entries = vec![MsgListEntry {
            id: 123,
            msg_type: "P".into(),
            status: "N".into(),
            from: "N7LEM".into(),
            to: "W1AW".into(),
            subject: "Test subject".into(),
            size: 256,
            created: "2024-01-01".into(),
            is_killed: false,
            is_held: false,
        }];
        let html = page_msg_list("N7LEM", &entries, 1, 1, 50, "").into_string();
        assert!(
            html.contains(
                "<tr class=\"\"><td><a href=\"/mail-admin/msg/123\">123</a></td><td>P</td><td>N</td>\
                 <td>N7LEM</td><td>W1AW</td><td>Test subject</td><td>256</td><td>2024-01-01</td></tr>"
            ),
            "{html}"
        );
    }

    #[test]
    fn msg_detail_page_has_actions() {
        let msg = MsgDetail {
            id: 42,
            msg_type: "P".into(),
            status: "N".into(),
            from: "N7LEM".into(),
            to: "W1AW".into(),
            at: "NOAM".into(),
            bid: String::new(),
            subject: "Hello".into(),
            size: 100,
            created: "2024-01-01".into(),
            body: "Message body here".into(),
            attachments: vec![],
        };
        let html = page_msg_detail("N7LEM", &msg).into_string();
        for action in ["kill", "hold", "unhold"] {
            assert!(
                html.contains(&format!(
                    "<form method=\"post\" action=\"/mail-admin/msg/42/action\" style=\"display:inline\">\
                     <input type=\"hidden\" name=\"action\" value=\"{action}\">"
                )),
                "{html}"
            );
        }
        assert!(html.contains("<pre>Message body here</pre>"), "{html}");
    }

    #[test]
    fn user_list_page() {
        let users = vec![UserListEntry {
            call: "W1AW".into(),
            name: "ARRL HQ".into(),
            homebbs: "W1AW.CT.USA.NOAM".into(),
            last_connected: "2024-01-01".into(),
        }];
        let html = page_user_list("N7LEM", &users).into_string();
        assert!(
            html.contains(
                "<tr><td><a href=\"/mail-admin/user/W1AW\">W1AW</a></td><td>ARRL HQ</td>\
                 <td>W1AW.CT.USA.NOAM</td><td>2024-01-01</td></tr>"
            ),
            "{html}"
        );
    }

    #[test]
    fn user_detail_page_ticks_the_settings_that_are_set() {
        let user = UserDetail {
            call: "N7LEM".into(),
            name: "John".into(),
            homebbs: "N7LEM.OR.USA.NOAM".into(),
            qth: "Portland".into(),
            zip: "97201".into(),
            page_len: 20,
            is_sysop: true,
            is_expert: false,
            last_connected: "2024-01-15".into(),
            last_listed: 100,
            disabled: false,
            key_only: true,
            ssh_keys: "ssh-ed25519 AAAAC3 n7lem".into(),
        };
        let html = page_user_detail("N7LEM", &user).into_string();
        assert!(html.contains(r#"<input type="checkbox" name="sysop" value="1" checked>"#));
        assert!(html.contains(r#"<input type="checkbox" name="expert" value="1">"#));
        assert!(html.contains(r#"<input type="checkbox" name="disabled" value="1">"#));
        assert!(html.contains(r#"<input type="checkbox" name="key_only" value="1" checked>"#));
        assert!(html.contains(
            r#"<textarea name="ssh_keys" rows="4" cols="72">ssh-ed25519 AAAAC3 n7lem</textarea>"#
        ));
        assert!(html.contains("Portland"));
        assert!(html.contains("97201"));
    }

    #[test]
    fn fwd_list_page() {
        let partners = vec![FwdPartnerEntry {
            id: "W1AW".into(),
            queue_len: 5,
            interval: Some(Duration::from_secs(3600)),
            enabled: true,
        }];
        let html = page_fwd_list("N7LEM", &partners).into_string();
        assert!(
            html.contains(
                "<tr><td><a href=\"/mail-admin/fwd/W1AW\">W1AW</a></td><td>5</td><td>1h</td><td>Yes</td></tr>"
            ),
            "{html}"
        );
    }

    #[test]
    fn housekeeping_page_has_all_fields() {
        let hk = HkConfig {
            personal_read: 30,
            personal_unread: 30,
            personal_fwd: 30,
            personal_not_fwd: 30,
            bulletin_fwd: 7,
            bulletin_not_fwd: 14,
            traffic_delivered: 3,
            traffic_fwd: 7,
            traffic_unfwd: 14,
            bid_lifetime: 60,
            maint_interval: Some(std::time::Duration::from_secs(24 * 3600)),
        };
        let html = page_housekeeping("N7LEM", &hk).into_string();
        assert!(
            html.contains("<div class=\"field\"><label>Read:</label><span>30</span></div>"),
            "{html}"
        );
        assert!(html.contains("<label>BID Lifetime (days):</label><span>60</span>"), "{html}");
        assert!(html.contains("<label>Maint Interval:</label><span>1d</span>"), "{html}");
    }

    #[test]
    fn housekeeping_page_maint_enabled() {
        let hk = HkConfig {
            personal_read: 0,
            personal_unread: 0,
            personal_fwd: 0,
            personal_not_fwd: 0,
            bulletin_fwd: 0,
            bulletin_not_fwd: 0,
            traffic_delivered: 0,
            traffic_fwd: 0,
            traffic_unfwd: 0,
            bid_lifetime: 0,
            maint_interval: Some(std::time::Duration::from_secs(5400)),
        };
        let html = page_housekeeping("N7LEM", &hk).into_string();
        assert!(html.contains("<label>Maint Interval:</label><span>1h 30m</span>"), "{html}");
    }

    #[test]
    fn housekeeping_page_maint_disabled() {
        let hk = HkConfig {
            personal_read: 0,
            personal_unread: 0,
            personal_fwd: 0,
            personal_not_fwd: 0,
            bulletin_fwd: 0,
            bulletin_not_fwd: 0,
            traffic_delivered: 0,
            traffic_fwd: 0,
            traffic_unfwd: 0,
            bid_lifetime: 0,
            maint_interval: None,
        };
        let html = page_housekeeping("N7LEM", &hk).into_string();
        assert!(html.contains("<label>Maint Interval:</label><span>(disabled)</span>"), "{html}");
    }

    #[test]
    fn welcome_page() {
        let html = page_welcome("N7LEM", "Hello & welcome!").into_string();
        assert!(html.contains("Hello &amp; welcome!"));
        assert!(html.contains("Save Welcome Message"));
    }

    #[test]
    fn wp_list_page() {
        let records = vec![WpListEntry {
            call: "VK2DOT".into(),
            wp_type: "User".into(),
            homebbs: "VK2RZA.NSW.AUS.OC".into(),
            name: "Dave".into(),
            qth: "Sydney".into(),
            seen_count: 3,
        }];
        let html = page_wp_list("N7LEM", &records).into_string();
        assert!(
            html.contains(
                "<tr><td><a href=\"/mail-admin/wp/VK2DOT\">VK2DOT</a></td><td>User</td>\
                 <td>VK2RZA.NSW.AUS.OC</td><td>Dave</td><td>Sydney</td><td>3</td></tr>"
            ),
            "{html}"
        );
    }

    #[test]
    fn msg_detail_with_attachments() {
        let msg = MsgDetail {
            id: 10,
            msg_type: "P".into(),
            status: "N".into(),
            from: "N7LEM".into(),
            to: "W1AW".into(),
            at: String::new(),
            bid: String::new(),
            subject: "File".into(),
            size: 500,
            created: "2024-01-01".into(),
            body: "See attached".into(),
            attachments: vec![crate::types::message::Attachment {
                name: "doc.txt".into(),
                content_type: "text/plain".into(),
                size: 1024,
            }],
        };
        let html = page_msg_detail("N7LEM", &msg).into_string();
        assert!(
            html.contains(
                "<li><a href=\"/mail-admin/msg/10/attachment/0\">doc.txt</a> (1024 bytes)</li>"
            ),
            "{html}"
        );
    }

    #[test]
    fn nav_bar_has_all_links() {
        let html = page_index("N7LEM", 0, 0, message::Id(1)).into_string();
        assert!(html.contains("/mail-admin/status"));
        assert!(html.contains("/mail-admin/msgs"));
        assert!(html.contains("/mail-admin/users"));
        assert!(html.contains("/mail-admin/fwd"));
        assert!(html.contains("/mail-admin/wp"));
        assert!(html.contains("/mail-admin/hk"));
        assert!(html.contains("/mail-admin/welcome"));
    }

    #[test]
    fn xss_protection() {
        let html = page_welcome("N7LEM<script>", "alert(1)").into_string();
        assert!(html.contains("N7LEM&lt;script&gt;"));
        assert!(!html.contains("<script>"));
    }
}
