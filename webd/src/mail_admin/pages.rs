// SPDX-License-Identifier: ISC

//! HTML page generators for the mail admin interface.
//!
//! Each function takes the data that its page shows, and returns an
//! [`Html`] value.  The pages are maud templates, which escape what is put
//! into them.

use bstr::BString;
use internet_utils::rfc822::decoded;
use urf_mail::charset::Charset;
use urf_mail::{ha, message};
use userd_client::{WriteError, wp};

use std::time::Duration;
use urf::station;
use urf_config::{ForwardRemoteConfig, Forwarding};

use maud::{Html, html};

use crate::layout;
use userd_client::auth::{Flags, Role, Roles};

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
.err { padding: 8px; margin: 8px 0; border: 1px solid #900; background: #fdd; }
.section { margin: 16px 0; padding: 10px; background: #e8e8e8; border: 1px solid #ccc; }
.section h3 { margin: 0 0 8px 0; color: #444; }
.msg-killed { color: #999; text-decoration: line-through; }
.msg-held { color: #cc6600; }
.btn-danger { background: #cc3333; color: white; border: none; padding: 4px 12px; cursor: pointer; }
.btn-danger:hover { background: #aa2222; }
"#;

/// Navigation bar for mail admin pages.
fn mail_nav(bbs_id: &station::Id) -> Html {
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
        }
    }
}

/// Wrap body content in a mail admin HTML page.
fn mail_page(title: &str, bbs_id: &station::Id, body: &Html) -> Html {
    layout::base_page(&format!("Mail Admin: {title}"), bbs_id, &mail_nav(bbs_id), EXTRA_CSS, body)
}

/// Mail admin index page.
pub(crate) fn page_index(
    bbs_id: &station::Id,
    msg_count: usize,
    user_count: usize,
    next_id: message::Id,
) -> Html {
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
        }
    };
    mail_page("Index", bbs_id, &body)
}

/// Status page.
pub(crate) fn page_status(
    bbs_id: &station::Id,
    msg_count: usize,
    fwd_partner_count: usize,
    fwd_queues: &[(urf::station::Id, usize)],
) -> Html {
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

fn pager(page_num: usize, total_pages: usize, filter: &str) -> Html {
    let page =
        |n: usize| crate::link("/mail-admin/msgs", &[("page", &n.to_string()), ("filter", filter)]);
    html! {
        @if total_pages > 1 {
            p {
                @if page_num > 1 {
                    a href=(page(page_num - 1)) { "Prev" }
                    " "
                }
                "Page " (page_num) " of " (total_pages) " "
                @if page_num < total_pages {
                    a href=(page(page_num + 1)) { "Next" }
                }
            }
        }
    }
}

/// Message list page.
pub(crate) fn page_msg_list(
    bbs_id: &station::Id,
    charset: &Charset,
    messages: &[&message::Entry],
    total: usize,
    page_num: usize,
    page_size: usize,
    filter: &str,
) -> Html {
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
                @for message::Entry { name, header: m } in messages {
                    @let class = if m.killed { "msg-killed" } else if m.held() { "msg-held" } else { "" };
                    tr class=(class) {
                        td { a href=(format!("/mail-admin/msg/{}", m.id)) { (decoded(&name.to_bstring(), charset)) } }
                        td { (m.msg_type) }
                        td { (m.status()) }
                        td { (decoded(&m.from.to_bstring(), charset)) }
                        td { (decoded(&m.dst.to_bstring(), charset)) }
                        td { (decoded(&m.subject, charset)) }
                        td { (m.body_length) }
                        td { (urf::time::shown(m.created)) }
                    }
                }
            }
        }
        (pager(page_num, total_pages, filter))
    };
    mail_page("Messages", bbs_id, &body)
}

/// Message detail page.
pub(crate) fn page_msg_detail(
    bbs_id: &station::Id,
    charset: &Charset,
    names: &[message::Name],
    msg: &message::Header,
    body: &[u8],
) -> Html {
    let shown: Vec<String> =
        names.iter().map(|name| decoded(&name.to_bstring(), charset).into_owned()).collect();
    let body = html! {
        h2 { "Message " (shown.first().map_or("", String::as_str)) }
        table {
            tr { td { "ID" } td { (shown.join(", ")) } }
            tr { td { "Type" } td { (msg.msg_type) } }
            tr { td { "Status" } td { (msg.status()) } }
            tr { td { "From" } td { (decoded(&msg.from.to_bstring(), charset)) } }
            @let columns = msg.dst.columns();
            tr { td { "To" } td { (decoded(&columns.to, charset)) } }
            tr { td { "@" } td { (decoded(&columns.at, charset)) } }
            tr { td { "BID" } td { (decoded(&msg.bid, charset)) } }
            tr { td { "Subject" } td { (decoded(&msg.subject, charset)) } }
            tr { td { "Size" } td { (msg.body_length) } }
            tr { td { "Created" } td { (urf::time::shown(msg.created)) } }
        }
        div.section {
            h3 { "Body" }
            pre { (decoded(body, charset)) }
        }
        @if !msg.attachments.is_empty() {
            h3 { "Attachments" }
            ul {
                @for (idx, attachment) in msg.attachments.iter().enumerate() {
                    li {
                        a href=(format!("/mail-admin/msg/{}/attachment/{}", msg.id, idx)) { (decoded(&attachment.name, charset)) }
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
    pub call: station::Callsign,
    pub name: BString,
    pub homebbs: Option<message::At>,
    pub hier: Option<ha::Bbs>,
    pub last_connected: Option<jiff::Timestamp>,
}

/// User list page.
pub(crate) fn page_user_list(
    bbs_id: &station::Id,
    charset: &Charset,
    users: &[UserListEntry],
) -> Html {
    let body = html! {
        h2 { "Users (" (users.len()) ")" }
        form method="get" action="/mail-admin/user" {
            label { "Callsign:" }
            input type="text" name="call" required;
            input type="submit" value="Open";
        }
        table {
            tr { th { "Callsign" } th { "Name" } th { "HomeBBS" } th { "Hierarchical Address" } th { "Last Connected" } }
            @if users.is_empty() {
                tr { td colspan="5" { "(no users)" } }
            } @else {
                @for u in users {
                    tr {
                        td { a href=(format!("/mail-admin/user/{}", u.call)) { (u.call) } }
                        td { (decoded(&u.name, charset)) }
                        td { (decoded(u.homebbs.as_deref().unwrap_or_default(), charset)) }
                        td { (decoded(u.hier.as_deref().unwrap_or_default(), charset)) }
                        td { (date_or_never(u.last_connected)) }
                    }
                }
            }
        }
    };
    mail_page("Users", bbs_id, &body)
}

/// User detail.
pub(crate) struct UserDetail {
    pub call: station::Callsign,
    pub name: String,
    pub homebbs: String,
    pub hier: String,
    pub qth: String,
    pub zip: String,
    pub page_len: u16,
    pub roles: Roles,
    pub is_expert: bool,
    pub last_connected: Option<jiff::Timestamp>,
    pub flags: Flags,
    pub ssh_keys: String,
}

/// User detail/edit page.
pub(crate) fn page_user_detail(
    bbs_id: &station::Id,
    user: &UserDetail,
    not_saved: Option<&str>,
) -> Html {
    let body = html! {
        h2 { "User: " (user.call) }
        @if let Some(why) = not_saved {
            div.err { "Not saved: " (why) }
        }
        form method="post" action=(format!("/mail-admin/user/{}", user.call)) {
            div.section {
                h3 { "Profile" }
                div.field { label { "Callsign:" } (user.call) " (read only)" }
                div.field { label { "Name:" } input type="text" name="name" value=(user.name); }
                div.field { label { "Home BBS:" } input type="text" name="homebbs" value=(user.homebbs); }
                div.field { label { "Hierarchical Address:" } input type="text" name="hier" value=(user.hier); }
                div.field { label { "QTH:" } input type="text" name="qth" value=(user.qth); }
                div.field { label { "ZIP:" } input type="text" name="zip" value=(user.zip); }
                div.field { label { "Page Length:" } input type="number" name="page_len" value=(user.page_len); }
            }
            div.section {
                h3 { "Settings" }
                div.field { label { "Sysop:" } input type="checkbox" name="sysop" value="1" checked[user.roles.contains(Role::Sysop)]; }
                div.field { label { "Traffic handler:" } input type="checkbox" name="traffic_handler" value="1" checked[user.roles.contains(Role::TrafficHandler)]; }
                div.field { label { "Expert:" } input type="checkbox" name="expert" value="1" checked[user.is_expert]; }
                div.field { label { "Disabled:" } input type="checkbox" name="disabled" value="1" checked[user.flags.contains(Flags::DISABLED)]; }
                div.field { label { "Key only:" } input type="checkbox" name="key_only" value="1" checked[user.flags.contains(Flags::KEY_ONLY)]; }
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
        p { "Last Connected: " (date_or_never(user.last_connected)) }
        p { a href="/mail-admin/users" { "Back to Users" } }
    };
    mail_page("User Detail", bbs_id, &body)
}

/// Forwarding partner list entry.
pub(crate) struct FwdPartnerEntry<'a> {
    pub id: station::Id,
    pub queue_len: usize,
    pub config: Option<&'a ForwardRemoteConfig>,
}

/// Forwarding overview page.
pub(crate) fn page_fwd_list(bbs_id: &station::Id, partners: &[FwdPartnerEntry<'_>]) -> Html {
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
                        @if let Some(config) = p.config {
                            td { (timer(config.fwd_interval)) }
                            td { @if config.enabled { "Yes" } @else { "No" } }
                        } @else {
                            td colspan="2" { "(not in the configuration)" }
                        }
                    }
                }
            }
        }
    };
    mail_page("Forwarding", bbs_id, &body)
}

fn timer(interval: Option<Duration>) -> String {
    match interval {
        Some(interval) => urf::duration::friendly(interval),
        None => "none".to_owned(),
    }
}

/// Format a time as a date, or as `(never)` if there is none.
fn date_or_never(at: Option<jiff::Timestamp>) -> String {
    at.map_or_else(|| "(never)".to_owned(), urf::time::shown)
}

/// Forwarding partner detail.
pub(crate) struct FwdPartnerDetail {
    pub id: station::Id,
    pub to_calls: String,
    pub at_calls: String,
    pub ha_patterns: String,
    pub fwd_interval: Option<Duration>,
    pub max_block_size: usize,
    pub protocol: String,
    pub forwarding: Forwarding,
    pub reverse: bool,
    pub personal_only: bool,
    pub connect_script: String,
    pub queue_len: usize,
}

/// Forwarding partner detail page.
pub(crate) fn page_fwd_detail(bbs_id: &station::Id, p: &FwdPartnerDetail) -> Html {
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
            div.field { label { "When We Call:" } span { (p.protocol) } }
            @match p.forwarding {
                Forwarding::Fbb { allow_b1, allow_b2, allow_didadit } => {
                    div.field { label { "Allow B1 (LZH):" } span { (allow_b1) } }
                    div.field { label { "Allow B2:" } span { (allow_b2) } }
                    div.field { label { "Allow DIDADIT:" } span { (allow_didadit) } }
                }
                Forwarding::Mbl { ctrl_z } => {
                    div.field {
                        label { "Message Ends With:" }
                        span { @if ctrl_z { "Ctrl-Z" } @else { "/EX" } }
                    }
                }
            }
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
    pub call: station::Callsign,
    pub wp_type: wp::Type,
    pub homebbs: Option<message::At>,
    pub name: BString,
    pub qth: BString,
    pub seen_count: u16,
}

/// White Pages management page.
pub(crate) fn page_wp_list(
    bbs_id: &station::Id,
    charset: &Charset,
    records: &[WpListEntry],
) -> Html {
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
                        td { (<&str>::from(r.wp_type)) }
                        td { (decoded(r.homebbs.as_deref().unwrap_or_default(), charset)) }
                        td { (decoded(&r.name, charset)) }
                        td { (decoded(&r.qth, charset)) }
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
    pub call: station::Callsign,
    pub wp_type: wp::Type,
    pub first_homebbs: Option<message::At>,
    pub second_homebbs: Option<message::At>,
    pub name: BString,
    pub first_qth: BString,
    pub second_qth: BString,
    pub first_zip: BString,
    pub second_zip: BString,
    pub seen_count: u16,
    pub last_modified: Option<jiff::Timestamp>,
    pub last_seen: Option<jiff::Timestamp>,
}

/// WP detail page.
pub(crate) fn page_wp_detail(bbs_id: &station::Id, charset: &Charset, wp: &WpDetail) -> Html {
    let body = html! {
        h2 { "WP: " (wp.call) }
        table {
            tr { td { "Callsign" } td { (wp.call) } }
            tr { td { "Type" } td { (<&str>::from(wp.wp_type)) } }
            tr { td { "Name" } td { (decoded(&wp.name, charset)) } }
            tr { td { "Primary HomeBBS" } td { (decoded(wp.first_homebbs.as_deref().unwrap_or_default(), charset)) } }
            tr { td { "Secondary HomeBBS" } td { (decoded(wp.second_homebbs.as_deref().unwrap_or_default(), charset)) } }
            tr { td { "Primary QTH" } td { (decoded(&wp.first_qth, charset)) } }
            tr { td { "Secondary QTH" } td { (decoded(&wp.second_qth, charset)) } }
            tr { td { "Primary ZIP" } td { (decoded(&wp.first_zip, charset)) } }
            tr { td { "Secondary ZIP" } td { (decoded(&wp.second_zip, charset)) } }
            tr { td { "Seen Count" } td { (wp.seen_count) } }
            tr { td { "Last Modified" } td { (date_or_never(wp.last_modified)) } }
            tr { td { "Last Seen" } td { (date_or_never(wp.last_seen)) } }
        }
        p { a href="/mail-admin/wp" { "Back to White Pages" } }
    };
    mail_page("WP Detail", bbs_id, &body)
}

/// Housekeeping config.
pub(crate) struct HkConfig {
    pub personal: u64,
    pub bulletin: u64,
    pub traffic: u64,
    pub bid_lifetime: u64,
    pub maint_interval: Option<std::time::Duration>,
}

/// Housekeeping config page.
pub(crate) fn page_housekeeping(bbs_id: &station::Id, hk: &HkConfig) -> Html {
    let body = html! {
        h2 { "Housekeeping Configuration" }
        div.section {
            h3 { "Message Lifetimes (days)" }
            div.field { label { "Personal:" } span { (hk.personal) } }
            div.field { label { "Bulletin:" } span { (hk.bulletin) } }
            div.field { label { "NTS Traffic:" } span { (hk.traffic) } }
        }
        div.section {
            h3 { "Other" }
            div.field { label { "BID Lifetime (days):" } span { (hk.bid_lifetime) } }
            div.field { label { "Maint Interval:" }
                @if let Some(d) = hk.maint_interval {
                    span { (urf::duration::friendly(d)) }
                } @else {
                    span { "(disabled)" }
                }
            }
        }
    };
    mail_page("Housekeeping", bbs_id, &body)
}

/// Confirmation page after saving.
pub(crate) fn page_saved(section: &str, bbs_id: &station::Id) -> Html {
    let body = html! {
        h2 { "Saved" }
        p { (section) " has been saved." }
        p { a href="/mail-admin/" { "Back to Mail Admin" } }
    };
    mail_page("Saved", bbs_id, &body)
}

pub(crate) fn page_user_partly_saved(
    bbs_id: &station::Id,
    user: &station::Callsign,
    unanswered: &str,
    changed: &[&str],
) -> Html {
    let body = html! {
        h2 { "User: " (user) }
        div.err { (unanswered) ": " (WriteError::Unanswered) }
        @if changed.is_empty() {
            p { "Nothing was changed before that." }
        } @else {
            p { "Changed before that: " (changed.join(", ")) "." }
        }
        p { a href=(format!("/mail-admin/user/{user}")) { "Back to " (user) } }
    };
    mail_page("User Detail", bbs_id, &body)
}

pub(crate) fn page_refused(bbs_id: &station::Id, why: &str) -> Html {
    let body = html! {
        h2 { "Not changed" }
        p { (why) }
        p { a href="/mail-admin/" { "Back to Mail Admin" } }
    };
    mail_page("Not changed", bbs_id, &body)
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::*;
    use urf::station::testing::id;
    use urf_mail::message::testing::{entry, header, name};

    static LATIN_1: LazyLock<Charset> = LazyLock::new(Charset::default);

    const AT: jiff::Timestamp = jiff::Timestamp::constant(1_704_067_200, 0);

    #[test]
    fn the_index_shows_the_next_message_number_and_takes_a_new_one() {
        let html = page_index(&id("N7LEM"), 0, 0, message::Id(43)).into_string();
        assert!(html.contains(r#"<form method="post" action="/mail-admin/next">"#));
        assert!(html.contains(r#"<input type="number" name="next" value="43" min="44">"#));
    }

    #[test]
    fn index_page_contains_counts() {
        let html = page_index(&"N7LEM-1".parse::<station::Id>().unwrap(), 42, 10, message::Id(1))
            .into_string();
        assert!(html.contains("<tr><td>BBS Callsign</td><td>N7LEM-1</td></tr>"), "{html}");
        assert!(html.contains("<tr><td>Messages</td><td>42</td></tr>"), "{html}");
        assert!(html.contains("<tr><td>User Profiles</td><td>10</td></tr>"), "{html}");
    }

    #[test]
    fn msg_list_page_empty() {
        let html = page_msg_list(&id("N7LEM"), &LATIN_1, &[], 0, 1, 50, "").into_string();
        assert!(html.contains("(no messages)"));
    }

    #[test]
    fn msg_list_page_with_entries() {
        let mut listed = header(123, message::Type::Personal, "N7LEM", "W1AW", "Test subject", AT);
        listed.body_length = 256;
        let listed = entry("W1AW/3", listed);
        let html = page_msg_list(&id("N7LEM"), &LATIN_1, &[&listed], 1, 1, 50, "").into_string();
        assert!(
            html.contains(
                "<tr class=\"\"><td><a href=\"/mail-admin/msg/123\">/W1AW/3</a></td><td>P</td><td>N</td>\
                 <td>N7LEM</td><td>W1AW</td><td>Test subject</td><td>256</td><td>2024-01-01 00:00</td></tr>"
            ),
            "{html}"
        );
    }

    #[test]
    fn msg_detail_page_has_actions() {
        let mut msg = header(42, message::Type::Personal, "N7LEM", "W1AW", "Hello", AT);
        msg.dst = urf_mail::message::testing::station("W1AW", "NOAM");
        msg.body_length = 100;
        let names = [name("W1AW/3"), name("N7LEM/SENT/7")];
        let html = page_msg_detail(&id("N7LEM"), &LATIN_1, &names, &msg, b"Message body here")
            .into_string();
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
        assert!(html.contains("<h2>Message /W1AW/3</h2>"), "{html}");
        assert!(html.contains("<tr><td>ID</td><td>/W1AW/3, /N7LEM/SENT/7</td></tr>"), "{html}");
    }

    #[test]
    fn a_message_that_is_not_utf_8_is_shown_in_the_configured_character_set() {
        let mut msg = header(42, message::Type::Bulletin, "N7LEM", b"M\xDCLLER", "", AT);
        msg.dst = urf_mail::message::testing::station(b"M\xDCLLER", b"D\xDCREN");
        msg.subject = b"Tr\xE8s bien".into();
        msg.attachments = vec![message::Attachment {
            name: b"\xE9t\xE9.txt".into(),
            content_type: "text/plain".into(),
            size: 4,
        }];
        let names = [name(b"M\xDCLLER/3")];
        let html = page_msg_detail(&id("N7LEM"), &LATIN_1, &names, &msg, b"\xC7a va ?");
        let html = html.into_string();
        for expected in [
            "<h2>Message /MÜLLER/3</h2>",
            "<tr><td>To</td><td>MÜLLER</td></tr><tr><td>@</td><td>DÜREN</td></tr>",
            "<tr><td>Subject</td><td>Très bien</td></tr>",
            "<pre>Ça va ?</pre>",
            "<a href=\"/mail-admin/msg/42/attachment/0\">été.txt</a>",
        ] {
            assert!(html.contains(expected), "{expected}\n{html}");
        }
        let listed = entry(b"M\xDCLLER/3", msg);
        let html = page_msg_list(&id("N7LEM"), &LATIN_1, &[&listed], 1, 1, 50, "").into_string();
        assert!(html.contains("<a href=\"/mail-admin/msg/42\">/MÜLLER/3</a>"), "{html}");
        assert!(html.contains("<td>MÜLLER</td><td>Très bien</td>"), "{html}");
    }

    #[test]
    fn user_list_page() {
        let users = vec![UserListEntry {
            call: urf::station::testing::who("W1AW"),
            name: "ARRL HQ".into(),
            homebbs: message::At::new("W1AW.AMPR.ORG"),
            hier: ha::Bbs::new("W1AW.CT.USA.NOAM"),
            last_connected: Some(jiff::Timestamp::constant(1_704_067_200, 0)),
        }];
        let html = page_user_list(&id("N7LEM"), &LATIN_1, &users).into_string();
        assert!(
            html.contains(
                "<tr><td><a href=\"/mail-admin/user/W1AW\">W1AW</a></td><td>ARRL HQ</td>\
                 <td>W1AW.AMPR.ORG</td><td>W1AW.CT.USA.NOAM</td><td>2024-01-01 00:00</td></tr>"
            ),
            "{html}"
        );
    }

    #[test]
    fn user_detail_page_ticks_the_settings_that_are_set() {
        let user = UserDetail {
            call: urf::station::testing::who("N7LEM"),
            name: "John".into(),
            homebbs: "N7LEM.AMPR.ORG".into(),
            hier: "N7LEM.OR.USA.NOAM".into(),
            qth: "Portland".into(),
            zip: "97201".into(),
            page_len: 20,
            roles: Role::Sysop.into(),
            is_expert: false,
            last_connected: None,
            flags: Flags::KEY_ONLY,
            ssh_keys: "ssh-ed25519 AAAAC3 n7lem".into(),
        };
        let html = page_user_detail(&id("N7LEM"), &user, None).into_string();
        assert!(html.contains(r#"<input type="checkbox" name="sysop" value="1" checked>"#));
        assert!(
            html.contains(r#"<input type="checkbox" name="traffic_handler" value="1">"#),
            "{html}"
        );
        assert!(html.contains(r#"<input type="checkbox" name="expert" value="1">"#));
        assert!(html.contains(r#"<input type="checkbox" name="disabled" value="1">"#));
        assert!(html.contains(r#"<input type="checkbox" name="key_only" value="1" checked>"#));
        assert!(html.contains(
            r#"<textarea name="ssh_keys" rows="4" cols="72">ssh-ed25519 AAAAC3 n7lem</textarea>"#
        ));
        assert!(!html.contains("last_listed"), "{html}");
        assert!(html.contains("Portland"));
        assert!(html.contains("97201"));
    }

    #[test]
    fn fwd_list_page() {
        let w1aw = ForwardRemoteConfig {
            fwd_interval: Some(Duration::from_secs(3600)),
            ..ForwardRemoteConfig::new(id("W1AW"))
        };
        let partners = [FwdPartnerEntry { id: w1aw.id, queue_len: 5, config: Some(&w1aw) }];
        let html = page_fwd_list(&id("N7LEM"), &partners).into_string();
        assert!(
            html.contains(
                "<tr><td><a href=\"/mail-admin/fwd/W1AW\">W1AW</a></td><td>5</td><td>1h</td><td>Yes</td></tr>"
            ),
            "{html}"
        );
    }

    #[test]
    fn a_partner_that_is_not_in_the_configuration_is_listed_with_its_queue() {
        let partners = [FwdPartnerEntry { id: id("W1AW"), queue_len: 5, config: None }];
        let html = page_fwd_list(&id("N7LEM"), &partners).into_string();
        assert!(
            html.contains(
                "<tr><td><a href=\"/mail-admin/fwd/W1AW\">W1AW</a></td><td>5</td>\
                 <td colspan=\"2\">(not in the configuration)</td></tr>"
            ),
            "{html}"
        );
    }

    #[test]
    fn housekeeping_page_has_all_fields() {
        let hk = HkConfig {
            personal: 30,
            bulletin: 7,
            traffic: 3,
            bid_lifetime: 60,
            maint_interval: Some(std::time::Duration::from_secs(24 * 3600)),
        };
        let html = page_housekeeping(&id("N7LEM"), &hk).into_string();
        assert!(
            html.contains("<div class=\"field\"><label>Personal:</label><span>30</span></div>"),
            "{html}"
        );
        assert!(html.contains("<label>BID Lifetime (days):</label><span>60</span>"), "{html}");
        assert!(html.contains("<label>Maint Interval:</label><span>1d</span>"), "{html}");
    }

    #[test]
    fn housekeeping_page_maint_enabled() {
        let hk = HkConfig {
            personal: 0,
            bulletin: 0,
            traffic: 0,
            bid_lifetime: 0,
            maint_interval: Some(std::time::Duration::from_secs(5400)),
        };
        let html = page_housekeeping(&id("N7LEM"), &hk).into_string();
        assert!(html.contains("<label>Maint Interval:</label><span>1h 30m</span>"), "{html}");
    }

    #[test]
    fn housekeeping_page_maint_disabled() {
        let hk = HkConfig {
            personal: 0,
            bulletin: 0,
            traffic: 0,
            bid_lifetime: 0,
            maint_interval: None,
        };
        let html = page_housekeeping(&id("N7LEM"), &hk).into_string();
        assert!(html.contains("<label>Maint Interval:</label><span>(disabled)</span>"), "{html}");
    }

    #[test]
    fn wp_list_page() {
        let records = vec![WpListEntry {
            call: urf::station::testing::who("VK2DOT"),
            wp_type: wp::Type::User,
            homebbs: message::At::new("VK2RZA.NSW.AUS.OC"),
            name: "Dave".into(),
            qth: "Sydney".into(),
            seen_count: 3,
        }];
        let html = page_wp_list(&id("N7LEM"), &LATIN_1, &records).into_string();
        assert!(
            html.contains(
                "<tr><td><a href=\"/mail-admin/wp/VK2DOT\">VK2DOT</a></td><td>User</td>\
                 <td>VK2RZA.NSW.AUS.OC</td><td>Dave</td><td>Sydney</td><td>3</td></tr>"
            ),
            "{html}"
        );
    }

    #[test]
    fn what_users_say_of_themselves_is_shown_in_the_configured_character_set() {
        let user = UserListEntry {
            call: urf::station::testing::who("KZ2X"),
            name: b"Ren\xE9".into(),
            homebbs: None,
            hier: None,
            last_connected: None,
        };
        let html = page_user_list(&id("N7LEM"), &LATIN_1, &[user]).into_string();
        assert!(html.contains("<td>René</td>"), "{html}");
        let listed = WpListEntry {
            call: urf::station::testing::who("KZ2X"),
            wp_type: wp::Type::User,
            homebbs: None,
            name: b"Ren\xE9".into(),
            qth: b"M\xFCnchen".into(),
            seen_count: 3,
        };
        let html = page_wp_list(&id("N7LEM"), &LATIN_1, &[listed]).into_string();
        assert!(html.contains("<td>René</td><td>München</td>"), "{html}");
        let detail = WpDetail {
            call: urf::station::testing::who("KZ2X"),
            wp_type: wp::Type::User,
            first_homebbs: None,
            second_homebbs: None,
            name: b"Ren\xE9".into(),
            first_qth: b"M\xFCnchen".into(),
            second_qth: b"K\xF6ln".into(),
            first_zip: b"\xFC8".into(),
            second_zip: b"\xE48".into(),
            seen_count: 3,
            last_modified: None,
            last_seen: None,
        };
        let html = page_wp_detail(&id("N7LEM"), &LATIN_1, &detail).into_string();
        for shown in [
            "<td>Name</td><td>René</td>",
            "<td>Primary QTH</td><td>München</td>",
            "<td>Secondary QTH</td><td>Köln</td>",
            "<td>Primary ZIP</td><td>ü8</td>",
            "<td>Secondary ZIP</td><td>ä8</td>",
        ] {
            assert!(html.contains(shown), "{shown} in {html}");
        }
    }

    #[test]
    fn msg_detail_with_attachments() {
        let mut msg = header(10, message::Type::Personal, "N7LEM", "W1AW", "File", AT);
        msg.body_length = 500;
        msg.attachments = vec![message::Attachment {
            name: "doc.txt".into(),
            content_type: "text/plain".into(),
            size: 1024,
        }];
        let html =
            page_msg_detail(&id("N7LEM"), &LATIN_1, &[name("W1AW/1")], &msg, b"See attached")
                .into_string();
        assert!(
            html.contains(
                "<li><a href=\"/mail-admin/msg/10/attachment/0\">doc.txt</a> (1024 bytes)</li>"
            ),
            "{html}"
        );
    }

    #[test]
    fn nav_bar_has_all_links() {
        let html = page_index(&id("N7LEM"), 0, 0, message::Id(1)).into_string();
        assert!(html.contains("/mail-admin/status"));
        assert!(html.contains("/mail-admin/msgs"));
        assert!(html.contains("/mail-admin/users"));
        assert!(html.contains("/mail-admin/fwd"));
        assert!(html.contains("/mail-admin/wp"));
        assert!(html.contains("/mail-admin/hk"));
    }

    #[test]
    fn xss_protection() {
        let msg = header(1, message::Type::Personal, "N7LEM", "W1AW", "Hi", AT);
        let body = b"<script>alert(1)</script>";
        let html =
            page_msg_detail(&id("N7LEM"), &LATIN_1, &[name("W1AW/1")], &msg, body).into_string();
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "{html}");
        assert!(!html.contains("<script>"));
    }
    #[test]
    fn the_pager_keeps_a_filter_that_looks_like_a_query() {
        let html = pager(2, 3, "a&page=9").into_string();
        assert_eq!(
            html,
            "<p><a href=\"/mail-admin/msgs?page=1&amp;filter=a%26page%3D9\">Prev</a> Page 2 of 3 \
             <a href=\"/mail-admin/msgs?page=3&amp;filter=a%26page%3D9\">Next</a></p>"
        );
    }
    #[test]
    fn a_moment_is_a_date_or_never() {
        assert_eq!(date_or_never(None), "(never)");
        assert_eq!(
            date_or_never(Some(jiff::Timestamp::from_second(86400).unwrap())),
            "1970-01-02 00:00"
        );
        assert_eq!(
            date_or_never(Some(jiff::Timestamp::from_second(1_705_318_200).unwrap())),
            "2024-01-15 11:30"
        );
    }
}
