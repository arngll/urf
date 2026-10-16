// SPDX-License-Identifier: ISC

//! Axum route handlers for the web config interface.
//!
//! All routes require sysop authentication via HTTP Basic auth,
//! checked against the node's sysop password.  Configuration is
//! edited through the raw KDL editor — the pseudo-editable forms
//! the old tree rendered (which discarded input and printed "saved") were
//! deliberately left behind.  Chat status is the one
//! live admin page.

use axum::Router;
use axum::extract::State;
use axum::routing::get;

use maud::Markup;

use crate::http::HttpState;

use super::pages;
use crate::http::auth::SysopAuth;
use crate::http::editor;

/// Build the webconfig sub-router.
///
/// Returns a `Router<()>` suitable for nesting with `nest_service`.
pub(crate) fn router(state: HttpState) -> Router {
    Router::new()
        .route("/", get(handle_config_index))
        .route("/chat/status", get(handle_chat_status))
        .route("/editor", get(editor::handle_editor_get).post(editor::handle_editor_post))
        .with_state(state)
}

// -- Handlers --

async fn handle_config_index(_auth: SysopAuth, State(state): State<HttpState>) -> Markup {
    let call = &state.station.my_id;
    pages::page_config_index(call)
}

/// Chat status page.
async fn handle_chat_status(_auth: SysopAuth, State(state): State<HttpState>) -> Markup {
    let call = &state.station.my_id;
    let Some(ref chat) = state.chat else {
        return pages::page_chat_status(call, &[], &[]);
    };

    pages::page_chat_status(call, &chat.users().await, &chat.links().await)
}
