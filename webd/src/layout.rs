// SPDX-License-Identifier: ISC

//! Shared HTML layout for the web UI.
//!
//! Provides a `base_page` function that renders the common page skeleton
//! (DOCTYPE, `<head>`, CSS, optional nav bar, body) using maud templates.
//! Individual page modules call `base_page` with their content and any
//! module-specific CSS.

use maud::{DOCTYPE, Html, html};
use urf::types::station;

use super::style;

/// Standard navigation links for the main node pages.
fn main_nav(node_id: &station::Id) -> Html {
    html! {
        div.nav {
            strong { (node_id) }
            " | "
            a href="/" { "Home" }
            a href="/users" { "Users" }
            a href="/streams" { "Streams" }
            a href="/mheard" { "MHeard" }
            a href="/stats" { "Stats" }
            a href="/mail" { "Mail" }
            a href="/wp" { "WP" }
            a href="/profiles" { "Profiles" }
            a href="/aprs" { "APRS" }
            a href="/monitor" { "Monitor" }
            a href="/webmail/login" { "WebMail" }
            a href="/mail-admin/" { "Mail Admin" }
            a href="/chat/" { "Chat" }
            a href="/terminal" { "Terminal" }
            a href="/logs" { "Logs" }
            a href="/config/" { "Config" }
        }
    }
}

pub(crate) fn base_page(
    title: &str,
    node_id: &station::Id,
    nav: &Html,
    css_extra: &'static str,
    body: &Html,
) -> Html {
    document(title, node_id, css_extra, &html! {}, nav, body, &html! {})
}

/// Render a complete HTML page with optional extra CSS and a navigation bar.
///
/// This is the shared skeleton used by all page modules.  The `nav` parameter
/// allows each module to supply its own navigation bar (or use `main_nav`).
pub(crate) fn document(
    title: &str,
    node_id: &station::Id,
    css_extra: &'static str,
    head: &Html,
    nav: &Html,
    body: &Html,
    foot: &Html,
) -> Html {
    html! {
        (DOCTYPE)
        html {
            head {
                title { (node_id) " - " (title) }
                style { (Html::from_already_escaped_const(style::BASE_CSS)) (Html::from_already_escaped_const(css_extra)) }
                (head)
            }
            body {
                (nav)
                (body)
                (foot)
            }
        }
    }
}

/// Render a page with the standard main navigation bar.
pub(crate) fn page(title: &str, node_id: &station::Id, body: &Html) -> Html {
    base_page(title, node_id, &main_nav(node_id), "", body)
}
