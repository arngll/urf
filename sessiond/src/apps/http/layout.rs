// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Shared HTML layout for the web UI.
//!
//! Provides a `base_page` function that renders the common page skeleton
//! (DOCTYPE, `<head>`, CSS, optional nav bar, body) using maud templates.
//! Individual page modules call `base_page` with their content and any
//! module-specific CSS.

use maud::{DOCTYPE, Markup, PreEscaped, html};

use super::style;

/// Standard navigation links for the main node pages.
fn main_nav(node_id: &str) -> Markup {
    html! {
        div.nav {
            strong { (node_id) }
            " | "
            a href="/" { "Home" }
            a href="/ports" { "Ports" }
            a href="/nodes" { "Nodes" }
            a href="/links" { "Links" }
            a href="/routes" { "Routes" }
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

/// Render a complete HTML page with optional extra CSS and a navigation bar.
///
/// This is the shared skeleton used by all page modules.  The `nav` parameter
/// allows each module to supply its own navigation bar (or use `main_nav`).
pub(crate) fn base_page(
    title: &str,
    node_id: &str,
    nav: Markup,
    css_extra: &str,
    body: Markup,
) -> Markup {
    html! {
        (DOCTYPE)
        html {
            head {
                title { (node_id) " - " (title) }
                style { (PreEscaped(style::BASE_CSS)) (PreEscaped(css_extra)) }
            }
            body {
                (nav)
                (body)
            }
        }
    }
}

/// Render a page with the standard main navigation bar.
pub(crate) fn page(title: &str, node_id: &str, body: Markup) -> Markup {
    base_page(title, node_id, main_nav(node_id), "", body)
}
