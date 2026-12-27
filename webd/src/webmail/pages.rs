// SPDX-License-Identifier: ISC

//! HTML page generators for the WebMail interface.
//!
//! All functions are pure: they take data and return `Html`.
//! Uses maud compile-time templates with automatic escaping.

use internet_utils::percent;
use internet_utils::rfc822::decoded;
use messagesd_client::message::MessageContent;
use urf_mail::charset::Charset;
use urf_mail::message;

use maud::{Html, html};
use urf::station;

use crate::link;

use crate::layout;

fn message_link(page: &str, name: &message::Name) -> String {
    const KEPT: &percent_encoding::AsciiSet =
        &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
    let mut link = format!("/webmail/{page}");
    for level in name.area.levels() {
        link.push('/');
        let level = percent::encode(level, |octet| octet.is_ascii_graphic());
        link.extend(percent_encoding::utf8_percent_encode(&level, KEPT));
    }
    format!("{link}/{}", name.number)
}

#[derive(Debug, serde::Deserialize)]
#[serde(try_from = "String")]
pub(crate) struct Linked(pub(crate) message::Name);

impl TryFrom<String> for Linked {
    type Error = message::NotAName;

    fn try_from(text: String) -> Result<Self, message::NotAName> {
        let name =
            percent::decode(text.as_bytes()).and_then(|name| message::Name::parse(name).ok());
        name.map(Self).ok_or_else(|| message::NotAName(text.into()))
    }
}

/// The date a message was created, or dashes if the store has none.
pub(crate) fn date(at: jiff::Timestamp) -> String {
    if at == jiff::Timestamp::UNIX_EPOCH {
        return "---".to_owned();
    }
    urf::time::shown(at)
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
    strum::EnumString,
    strum::IntoStaticStr,
    strum::Display,
    strum::VariantArray,
)]
pub(crate) enum ListFilter {
    #[default]
    #[strum(serialize = "")]
    All,
    P,
    B,
    T,
    Mine,
    #[strum(serialize = "toMe")]
    ToMe,
    #[strum(serialize = "fromMe")]
    FromMe,
}

impl<'de> serde::Deserialize<'de> for ListFilter {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Ok(text.parse().unwrap_or_default())
    }
}

impl ListFilter {
    pub(crate) fn admits(self, h: &message::Header, caller: &str) -> bool {
        match self {
            Self::All => true,
            Self::B => h.msg_type == message::Type::Bulletin,
            Self::P => h.msg_type == message::Type::Personal,
            Self::T => h.msg_type == message::Type::Traffic,
            Self::Mine => h.from.is(caller) || h.dst.names(caller),
            Self::ToMe => h.dst.names(caller),
            Self::FromMe => h.from.is(caller),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::P => "Personal",
            Self::B => "Bulletins",
            Self::T => "Traffic",
            Self::Mine => "Mine",
            Self::ToMe => "To Me",
            Self::FromMe => "From Me",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Messages,
    Sent,
}

impl Place {
    fn path(self) -> &'static str {
        match self {
            Self::Messages => "/webmail/list",
            Self::Sent => "/webmail/sent",
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Self::Messages => "Messages",
            Self::Sent => "Sent",
        }
    }
}

pub(crate) struct Listing<'a> {
    pub place: Place,
    pub entries: &'a [&'a message::Entry],
    pub page: u32,
    pub pages: u32,
    pub filter: &'a str,
    pub kind: ListFilter,
    pub charset: &'a Charset,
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
fn webmail_nav(node_id: &station::Id) -> Html {
    html! {
        div.nav {
            strong { (node_id) " WebMail" }
            " | "
            a href="/webmail/list" { "Inbox" }
            a href="/webmail/sent" { "Sent" }
            a href="/webmail/compose" { "Compose" }
            a href="/webmail/traffic" { "Traffic" }
            a href="/" { "Back to Node" }
            form method="POST" action="/webmail/logout" style="display:inline" {
                input type="submit" value="Logout";
            }
        }
    }
}

/// Wrap body content in a full WebMail HTML page.
pub(crate) fn page(title: &str, node_id: &station::Id, body: &Html) -> Html {
    let head = html! {
        script src="https://unpkg.com/htmx.org@2.0.4"
            integrity="sha384-HGfztofotfshcF7+8n44JQL2oJmowVChPTg48S+jvZoztPfvwD79OC/LTtG6dMp+"
            crossorigin="anonymous" {}
    };
    let foot = html! {
        script src="/webmail/webscript.js" {}
    };
    let title = format!("WebMail - {title}");
    layout::document(&title, node_id, EXTRA_CSS, &head, &webmail_nav(node_id), body, &foot)
}

/// Login page with callsign and password fields.
pub(crate) fn page_login(node_id: &station::Id, error: Option<&str>) -> Html {
    let nav = html! {
        div.nav {
            strong { (node_id) " WebMail" }
            " | "
            a href="/" { "Back to Node" }
        }
    };
    let body = html! {
        h2 { "WebMail Login" }
        @if let Some(msg) = error {
            p.error { (msg) }
        }
        form method="POST" action="/webmail/login" {
            label { "Callsign:" }
            input type="text" name="call" required autofocus;
            label { "Password:" }
            input type="password" name="password" required;
            br;
            input type="submit" value="Login";
        }
    };
    layout::base_page("WebMail Login", node_id, &nav, EXTRA_CSS, &body)
}

/// Paginated message list page.
pub(crate) fn page_list(node_id: &station::Id, listing: &Listing<'_>) -> Html {
    let body = html! {
        h2 { (listing.place.heading()) }
        div id="message-list" {
            (list_content(listing))
        }
    };

    page(listing.place.heading(), node_id, &body)
}

/// The part of the message list page that changes: the type tabs, the
/// filter, the table and the pager.
///
/// The first load gets it inside the full page.  Later htmx requests get it
/// alone, and swap it into `#message-list`.
pub(crate) fn list_content(listing: &Listing<'_>) -> Html {
    let &Listing { place, entries, page: page_num, pages, filter, kind: chosen, charset } = listing;
    let path = place.path();
    let tab = |kind: ListFilter| link(path, &[("type", kind.into()), ("filter", filter)]);
    let page = |n: u32| {
        link(path, &[("page", &n.to_string()), ("filter", filter), ("type", chosen.into())])
    };
    html! {
        div.type-tabs style="margin:8px 0;" {
            @for &kind in <ListFilter as strum::VariantArray>::VARIANTS {
                @if kind == chosen {
                    strong { "[" (kind.label()) "]" }
                    " "
                } @else {
                    a href=(tab(kind))
                        hx-get=(tab(kind))
                        hx-target="#message-list"
                        hx-push-url="true" { (kind.label()) }
                    " "
                }
            }
        }
        form method="GET" action=(path)
            hx-get=(path)
            hx-target="#message-list"
            hx-push-url="true" {
            input type="hidden" name="type" value=(chosen);
            input type="text" name="filter" value=(filter) placeholder="Filter by call...";
            input type="submit" value="Filter";
        }
        table {
            tr {
                th { "ID" } th { "Type" } th { "Status" } th { "From" }
                th { "To" } th { "Subject" } th { "Date" } th {}
            }
            @if entries.is_empty() {
                tr { td colspan="8" { "(no messages)" } }
            } @else {
                @for message::Entry { name, header: h } in entries {
                    @let shown_name = decoded(&name.to_bstring(), charset).into_owned();
                    tr id=(format!("msg-{}", h.id)) {
                        td { a href=(message_link("read", name)) { (shown_name) } }
                        td { (h.msg_type) }
                        td { (h.status()) }
                        td { (decoded(&h.from.to_bstring(), charset)) }
                        td { (decoded(&h.dst.to_bstring(), charset)) }
                        td { a href=(message_link("read", name)) { (decoded(&h.subject, charset)) } }
                        td { (date(h.created)) }
                        td {
                            button hx-post=(message_link("delete", name))
                                hx-target=(format!("#msg-{}", h.id))
                                hx-swap="outerHTML"
                                hx-confirm=(format!("Delete message {shown_name}?"))
                                style="font-size:12px;cursor:pointer;" { "Del" }
                        }
                    }
                }
            }
        }
        @if pages > 1 {
            div.pager {
                @if page_num > 1 {
                    a href=(page(page_num - 1))
                        hx-get=(page(page_num - 1))
                        hx-target="#message-list"
                        hx-push-url="true" {
                        "Previous"
                    }
                }
                (format!(" Page {} of {} ", page_num, pages))
                @if page_num < pages {
                    a href=(page(page_num + 1))
                        hx-get=(page(page_num + 1))
                        hx-target="#message-list"
                        hx-push-url="true" {
                        "Next"
                    }
                }
            }
        }
    }
}

/// Message reading page with prev/next navigation links.
pub(crate) fn page_read(
    node_id: &station::Id,
    charset: &Charset,
    message: &MessageContent,
    attachments: &[String],
    prev: Option<&message::Name>,
    next: Option<&message::Name>,
) -> Html {
    let MessageContent { name, header, body } = message;
    let shown_name = decoded(&name.to_bstring(), charset).into_owned();
    let content = html! {
        h2 { "Message " (shown_name) }
        table {
            tr { td { strong { "From" } } td { (decoded(&header.from.to_bstring(), charset)) } }
            tr { td { strong { "To" } } td { (decoded(&header.dst.to_bstring(), charset)) } }
            tr { td { strong { "Subject" } } td { (decoded(&header.subject, charset)) } }
            tr { td { strong { "Type" } } td { (header.msg_type) } }
            tr { td { strong { "Status" } } td { (header.status()) } }
            tr { td { strong { "Date" } } td { (date(header.created)) } }
        }
        div.msg-body { (decoded(body, charset)) }
        @if !attachments.is_empty() {
            div.attachments {
                h3 { "Attachments" }
                @for (i, file) in attachments.iter().enumerate() {
                    a href=(message_link(&format!("attachment/{i}"), name)) { (file) }
                }
            }
        }
        @if let Some(prev) = prev {
            a href=(message_link("read", prev)) {
                (Html::from_already_escaped_const("&#x25C0;")) " Previous"
            }
            " | "
        }
        a href=(message_link("reply", name)) { "Reply" }
        " | "
        a href=(message_link("forward", name)) { "Forward" }
        " | "
        a href=(message_link("display-text", name)) { "Display as Text" }
        " | "
        form method="POST" action=(message_link("delete", name)) style="display:inline" {
            input type="submit" value="Delete"
                data-confirm=(format!("Delete message {shown_name}?"))
                onclick="return confirm(this.dataset.confirm)";
        }
        " | "
        a href="/webmail/list" { "Back to list" }
        @if let Some(next) = next {
            " | "
            a href=(message_link("read", next)) {
                "Next " (Html::from_already_escaped_const("&#x25B6;"))
            }
        }
    };

    page("Read Message", node_id, &content)
}

/// Compose / reply page.
pub(crate) fn page_compose(
    node_id: &station::Id,
    to: &str,
    subject: &str,
    body: &str,
    msg_type: message::Type,
    bid: &str,
) -> Html {
    let content = html! {
        h2 { "Compose Message" }
        form method="POST" action="/webmail/compose" enctype="multipart/form-data" {
            label { "Type:" }
            select name="msg_type" {
                option value="P" selected[msg_type == message::Type::Personal] { "Personal" }
                option value="B" selected[msg_type == message::Type::Bulletin] { "Bulletin" }
                option value="T" selected[msg_type == message::Type::Traffic] { "NTS Traffic" }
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

    page("Compose", node_id, &content)
}

/// Error page.
pub(crate) fn page_error(node_id: &station::Id, msg: &str) -> Html {
    let body = html! {
        h2 { "Error" }
        p.error { (msg) }
        a href="/webmail/list" { "Back to list" }
    };
    page("Error", node_id, &body)
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::*;
    use urf::station::testing::id;
    use urf_mail::message::testing::{entry, header, name};

    static LATIN_1: LazyLock<Charset> = LazyLock::new(Charset::default);

    const ON: jiff::Timestamp = jiff::Timestamp::constant(1_705_276_800, 0);

    fn listing<'a>(
        entries: &'a [&'a message::Entry],
        page: u32,
        pages: u32,
        filter: &'a str,
        kind: ListFilter,
    ) -> Listing<'a> {
        Listing { place: Place::Messages, entries, page, pages, filter, kind, charset: &LATIN_1 }
    }

    fn read(listed_as: &str, header: message::Header, body: &str) -> MessageContent {
        MessageContent { name: name(listed_as), header, body: body.to_owned().into() }
    }

    #[test]
    fn login_page_contains_form() {
        let html = page_login(&id("N7LEM"), None).into_string();
        assert!(html.contains("WebMail Login"));
        assert!(html.contains("<form"));
        assert!(html.contains("name=\"call\""));
        assert!(html.contains("name=\"password\""));
        assert!(html.contains("N7LEM"));
    }

    #[test]
    fn login_page_shows_error() {
        let html = page_login(&id("N7LEM"), Some("Bad password")).into_string();
        assert!(html.contains("Bad password"));
        assert!(html.contains("class=\"error\""));
    }

    #[test]
    fn list_page_empty() {
        let html = page_list(&id("N7LEM"), &listing(&[], 1, 1, "", ListFilter::All)).into_string();
        assert!(html.contains("(no messages)"));
        assert!(html.contains("Messages"));
    }

    #[test]
    fn list_page_with_messages() {
        let hello = header(1, message::Type::Personal, "N7LEM", "VK2DOT", "Hello", ON);
        let weather = header(2, message::Type::Bulletin, "W1AW", "WX", "Weather", ON);
        let (hello, weather) = (entry("VK2DOT/1", hello), entry("WX/5", weather));
        let html =
            page_list(&id("N7LEM"), &listing(&[&hello, &weather], 1, 1, "", ListFilter::All))
                .into_string();
        assert!(html.contains("N7LEM"));
        assert!(html.contains("VK2DOT"));
        assert!(html.contains("Hello"));
        assert!(html.contains("<a href=\"/webmail/read/VK2DOT/1\">/VK2DOT/1</a>"), "{html}");
        assert!(html.contains("<a href=\"/webmail/read/WX/5\">Weather</a>"), "{html}");
        assert!(html.contains("Weather"));
    }

    #[test]
    fn mail_to_the_internet_is_in_the_senders_sent_area() {
        let email = message::Header {
            dst: message::Destination::Email("john@example.com".parse().unwrap()),
            ..header(8, message::Type::Personal, "N7LEM", "K1ABC", "Hi", ON)
        };
        let email = entry("N7LEM/SENT/3", email);
        let html = list_content(&listing(&[&email], 1, 1, "", ListFilter::All)).into_string();
        let link = "<a href=\"/webmail/read/N7LEM/SENT/3\">/N7LEM/SENT/3</a>";
        assert!(html.contains(link), "{html}");
    }

    #[test]
    fn an_area_whose_name_is_no_path_segment_is_escaped_in_a_link() {
        let odd = header(8, message::Type::Bulletin, "N7LEM", "A?B", "Hi", ON);
        let odd = entry("A?B/3", odd);
        let html = list_content(&listing(&[&odd], 1, 1, "", ListFilter::All)).into_string();
        assert!(html.contains("<a href=\"/webmail/read/A%3FB/3\">/A?B/3</a>"), "{html}");
    }

    #[test]
    fn a_message_that_is_not_utf_8_is_listed_in_the_configured_character_set() {
        let mut french = header(8, message::Type::Bulletin, "N7LEM", b"M\xDCLLER", "", ON);
        french.subject = b"Tr\xE8s bien".into();
        let french = entry(b"M\xDCLLER/3", french);
        let html = list_content(&listing(&[&french], 1, 1, "", ListFilter::All)).into_string();
        for expected in [
            "<a href=\"/webmail/read/M%25DCLLER/3\">/MÜLLER/3</a>",
            "<td>MÜLLER</td>",
            "<a href=\"/webmail/read/M%25DCLLER/3\">Très bien</a>",
            "hx-confirm=\"Delete message /MÜLLER/3?\"",
        ] {
            assert!(html.contains(expected), "{expected}\n{html}");
        }
    }

    #[test]
    fn a_link_to_a_message_reads_back_as_its_name() {
        for (listed_as, link) in [
            (&b"WX/5"[..], "WX/5"),
            (b"A?B/3", "A?B/3"),
            (b"50%/1", "50%25/1"),
            (b"M\xDCLLER/1", "M%DCLLER/1"),
            ("MÜLLER/1".as_bytes(), "M%C3%9CLLER/1"),
        ] {
            let name = name(listed_as);
            let linked: Linked = serde_json::from_value(serde_json::json!(link)).unwrap();
            assert_eq!(linked.0, name, "{link}");
            assert_eq!(
                message_link("read", &name),
                format!("/webmail/read/{}", link.replace('%', "%25").replace('?', "%3F"))
            );
        }
        for bad in ["WX", "WX/0", "50%/1", "WX//1"] {
            assert!(serde_json::from_value::<Linked>(serde_json::json!(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn list_page_pagination() {
        let html = page_list(&id("N7LEM"), &listing(&[], 2, 5, "", ListFilter::All)).into_string();
        assert!(html.contains("Page 2 of 5"));
        assert!(html.contains("Previous"));
        assert!(html.contains("Next"));
    }

    #[test]
    fn list_page_first_page_no_previous() {
        let html = page_list(&id("N7LEM"), &listing(&[], 1, 3, "", ListFilter::All)).into_string();
        assert!(!html.contains("Previous"));
        assert!(html.contains("Next"));
    }

    #[test]
    fn list_page_last_page_no_next() {
        let html = page_list(&id("N7LEM"), &listing(&[], 3, 3, "", ListFilter::All)).into_string();
        assert!(html.contains("Previous"));
        assert!(!html.contains("Next"));
    }

    #[test]
    fn read_page_shows_header() {
        let sent = header(42, message::Type::Personal, "N7LEM", "VK2DOT", "Test Subject", ON);
        let html = page_read(
            &id("N7LEM"),
            &LATIN_1,
            &read("VK2DOT/42", sent, "Hello, world!"),
            &[],
            None,
            None,
        )
        .into_string();
        assert!(html.contains("<h2>Message /VK2DOT/42</h2>"));
        assert!(html.contains("Test Subject"));
        assert!(html.contains("Hello, world!"));
        assert!(html.contains("/webmail/reply/VK2DOT/42"));
    }

    #[test]
    fn read_page_with_attachments() {
        let sent = header(10, message::Type::Personal, "N7LEM", "VK2DOT", "With file", ON);
        let attachments = vec!["document.pdf".to_string(), "photo.jpg".to_string()];
        let html = page_read(
            &id("N7LEM"),
            &LATIN_1,
            &read("VK2DOT/10", sent, "body text"),
            &attachments,
            None,
            None,
        )
        .into_string();
        assert!(html.contains("Attachments"));
        assert!(html.contains("document.pdf"));
        assert!(html.contains("photo.jpg"));
        assert!(html.contains("/webmail/attachment/0/VK2DOT/10"));
        assert!(html.contains("/webmail/attachment/1/VK2DOT/10"));
    }

    #[test]
    fn compose_page_empty() {
        let html =
            page_compose(&id("N7LEM"), "", "", "", message::Type::Personal, "").into_string();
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
        let html = page_compose(
            &id("N7LEM"),
            "VK2DOT",
            "Re: Hello",
            "quoted text",
            message::Type::Personal,
            "",
        )
        .into_string();
        assert!(html.contains("value=\"VK2DOT\""));
        assert!(html.contains("value=\"Re: Hello\""));
        assert!(html.contains("quoted text"));
    }

    #[test]
    fn error_page_shows_message() {
        let html = page_error(&id("N7LEM"), "Something went wrong").into_string();
        assert!(html.contains("Something went wrong"));
        assert!(html.contains("Error"));
        assert!(html.contains("class=\"error\""));
    }

    #[test]
    fn compose_page_with_type_and_bid() {
        let html = page_compose(
            &id("N7LEM"),
            "WX",
            "Bulletin",
            "",
            message::Type::Bulletin,
            "N7LEM_WX001",
        )
        .into_string();
        assert!(html.contains("selected>Bulletin"));
        assert!(html.contains("name=\"msg_type\""));
        assert!(html.contains("N7LEM_WX001"));
        assert!(html.contains("name=\"bid\""));
    }

    #[test]
    fn read_page_with_nav_links() {
        let sent = header(42, message::Type::Personal, "N7LEM", "VK2DOT", "Test", ON);
        let html = page_read(
            &id("N7LEM"),
            &LATIN_1,
            &read("VK2DOT/42", sent, "body"),
            &[],
            Some(&name("WX/1041")),
            Some(&name("DX/1043")),
        )
        .into_string();
        assert!(html.contains("/webmail/read/WX/1041"));
        assert!(html.contains("/webmail/read/DX/1043"));
        assert!(html.contains("Previous"));
        assert!(html.contains("Next"));
    }

    #[test]
    fn read_page_no_prev_link() {
        let sent = header(1, message::Type::Personal, "N7LEM", "VK2DOT", "First", ON);
        let html = page_read(
            &id("N7LEM"),
            &LATIN_1,
            &read("VK2DOT/1", sent, "body"),
            &[],
            None,
            Some(&name("VK2DOT/2")),
        )
        .into_string();
        assert!(!html.contains("Previous"));
        assert!(html.contains("Next"));
    }

    #[test]
    fn read_page_delete_confirm() {
        let sent = header(99, message::Type::Personal, "N7LEM", "VK2DOT", "Del test", ON);
        let html =
            page_read(&id("N7LEM"), &LATIN_1, &read("VK2DOT/99", sent, "body"), &[], None, None)
                .into_string();
        assert!(
            html.contains(
                "data-confirm=\"Delete message /VK2DOT/99?\" \
                 onclick=\"return confirm(this.dataset.confirm)\""
            ),
            "{html}"
        );
    }

    #[test]
    fn html_escaping_in_pages() {
        let odd = header(
            1,
            message::Type::Personal,
            "<script>alert('xss')</script>",
            "A&B",
            "Test\"subject",
            ON,
        );
        let html =
            page_read(&id("N7LEM"), &LATIN_1, &read("A&B/1", odd, "<b>bold</b>"), &[], None, None)
                .into_string();
        assert!(html.contains("&lt;SCRIPT&gt;"), "{html}");
        assert!(html.contains("A&amp;B"));
        assert!(html.contains("Test&quot;subject"));
        assert!(html.contains("&lt;b&gt;bold&lt;/b&gt;"));
    }

    #[test]
    fn list_page_type_filter_tabs() {
        let html = page_list(&id("N7LEM"), &listing(&[], 1, 1, "", ListFilter::B)).into_string();
        assert!(html.contains("<strong>[Bulletins]</strong>"));
        assert!(html.contains(">All</a>"));
        assert!(html.contains(">Personal</a>"));
    }

    #[test]
    fn list_page_type_filter_all_selected() {
        let html = page_list(&id("N7LEM"), &listing(&[], 1, 1, "", ListFilter::All)).into_string();
        assert!(html.contains("<strong>[All]</strong>"));
        assert!(html.contains(">Bulletins</a>"));
        assert!(html.contains(">Personal</a>"));
    }

    #[test]
    fn list_page_preserves_type_in_pager() {
        let html = page_list(&id("N7LEM"), &listing(&[], 2, 5, "", ListFilter::P)).into_string();
        assert!(html.contains("type=P"));
    }

    #[test]
    fn list_page_preserves_type_in_filter_form() {
        let html = page_list(&id("N7LEM"), &listing(&[], 1, 1, "", ListFilter::Mine)).into_string();
        assert!(html.contains("name=\"type\" value=\"Mine\""));
    }

    #[test]
    fn webscript_js_included() {
        let html = page_list(&id("N7LEM"), &listing(&[], 1, 1, "", ListFilter::All)).into_string();
        assert!(html.contains("webscript.js"));
    }

    #[test]
    fn compose_page_has_file_input() {
        let html =
            page_compose(&id("N7LEM"), "", "", "", message::Type::Personal, "").into_string();
        assert!(html.contains("type=\"file\""));
        assert!(html.contains("multipart/form-data"));
        assert!(html.contains("multiple"));
    }

    #[test]
    fn read_page_has_forward_link() {
        let sent = header(42, message::Type::Personal, "N7LEM", "VK2DOT", "Test", ON);
        let html =
            page_read(&id("N7LEM"), &LATIN_1, &read("VK2DOT/42", sent, "body"), &[], None, None)
                .into_string();
        assert!(html.contains("/webmail/forward/VK2DOT/42"));
        assert!(html.contains("Forward"));
    }

    #[test]
    fn read_page_has_display_text_link() {
        let sent = header(42, message::Type::Personal, "N7LEM", "VK2DOT", "Test", ON);
        let html =
            page_read(&id("N7LEM"), &LATIN_1, &read("VK2DOT/42", sent, "body"), &[], None, None)
                .into_string();
        assert!(html.contains("/webmail/display-text/VK2DOT/42"));
        assert!(html.contains("Display as Text"));
    }

    #[test]
    fn list_page_includes_htmx() {
        let html = page_list(&id("N7LEM"), &listing(&[], 1, 1, "", ListFilter::All)).into_string();
        assert!(html.contains("htmx.org"));
    }

    #[test]
    fn list_page_has_htmx_attributes() {
        let html =
            page_list(&id("N7LEM"), &listing(&[], 2, 5, "N7LEM", ListFilter::P)).into_string();
        assert!(html.contains("hx-get="));
        assert!(html.contains("hx-target=\"#message-list\""));
        assert!(html.contains("hx-push-url=\"true\""));
    }

    #[test]
    fn the_sent_page_keeps_to_the_sent_area() {
        let sent = header(7, message::Type::Personal, "N7LEM", "VK2DOT", "Test", ON);
        let sent = entry("N7LEM/SENT/2", sent);
        let entries = [&sent];
        let sent = Listing { place: Place::Sent, ..listing(&entries, 2, 3, "VK2", ListFilter::P) };
        let html = page_list(&id("N7LEM"), &sent).into_string();
        for expected in [
            "<h2>Sent</h2>",
            "<a href=\"/webmail/read/N7LEM/SENT/2\">/N7LEM/SENT/2</a>",
            "<td>VK2DOT</td>",
            "href=\"/webmail/sent?page=1&amp;filter=VK2&amp;type=P\"",
            "hx-get=\"/webmail/sent?page=3&amp;filter=VK2&amp;type=P\"",
            "href=\"/webmail/sent?type=B&amp;filter=VK2\"",
            "<form method=\"GET\" action=\"/webmail/sent\" hx-get=\"/webmail/sent\"",
            "<a href=\"/webmail/sent\">Sent</a>",
        ] {
            assert!(html.contains(expected), "{expected}\n{html}");
        }
    }

    #[test]
    fn list_content_is_partial() {
        let html = list_content(&listing(&[], 1, 1, "", ListFilter::All)).into_string();
        // Partial: no DOCTYPE, no <html>, no <head>
        assert!(!html.contains("<!DOCTYPE"));
        assert!(!html.contains("<html>"));
        // But contains the table
        assert!(html.contains("<table>"));
        assert!(html.contains("(no messages)"));
    }

    #[test]
    fn list_content_has_inline_delete() {
        let sent = header(7, message::Type::Personal, "N7LEM", "VK2DOT", "Test", ON);
        let sent = entry("VK2DOT/2", sent);
        let html = list_content(&listing(&[&sent], 1, 1, "", ListFilter::All)).into_string();
        assert!(html.contains("hx-post=\"/webmail/delete/VK2DOT/2\""));
        assert!(html.contains("hx-confirm=\"Delete message /VK2DOT/2?\""));
        assert!(html.contains("id=\"msg-7\""));
    }
    #[test]
    fn the_pager_and_the_tabs_keep_a_filter_that_looks_like_a_query() {
        let html = list_content(&listing(&[], 2, 3, "a&type=B", ListFilter::P)).into_string();
        for expected in [
            "href=\"/webmail/list?page=1&amp;filter=a%26type%3DB&amp;type=P\"",
            "hx-get=\"/webmail/list?page=3&amp;filter=a%26type%3DB&amp;type=P\"",
            "href=\"/webmail/list?type=B&amp;filter=a%26type%3DB\"",
        ] {
            assert!(html.contains(expected), "{expected}\n{html}");
        }
    }
    #[test]
    fn a_date_is_shown_in_utc_or_as_a_dash_where_the_store_never_said() {
        assert_eq!(date(jiff::Timestamp::UNIX_EPOCH), "---");
        assert_eq!(date(ON), "2024-01-15 00:00");
        assert_eq!(date(jiff::Timestamp::constant(86_400, 0)), "1970-01-02 00:00");
    }
    #[test]
    fn a_list_filter_is_read_as_the_pages_spell_it_and_written_back_the_same() {
        for (spelled, filter) in [
            ("", ListFilter::All),
            ("B", ListFilter::B),
            ("P", ListFilter::P),
            ("T", ListFilter::T),
            ("Mine", ListFilter::Mine),
            ("toMe", ListFilter::ToMe),
            ("fromMe", ListFilter::FromMe),
        ] {
            let read: ListFilter = serde_json::from_value(serde_json::json!(spelled)).unwrap();
            assert_eq!(read, filter, "{spelled}");
            assert_eq!(<&str>::from(filter), spelled);
        }
        let read: ListFilter = serde_json::from_value(serde_json::json!("nonsense")).unwrap();
        assert_eq!(read, ListFilter::All);
    }
}
