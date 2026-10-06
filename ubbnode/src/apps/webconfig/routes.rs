// SPDX-License-Identifier: ISC

//! Axum route handlers for the web config interface.
//!
//! All routes require sysop authentication via HTTP Basic auth,
//! checked against the node's sysop password.  Configuration is
//! edited through the raw KDL editor — the pseudo-editable forms
//! the old tree rendered (which discarded input and printed "saved") were
//! deliberately left behind.  Chat status/disconnect is the one
//! live admin page.

use tokio::time::Instant;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;

use maud::Markup;

use crate::apps::http::HttpState;

use super::pages;
use crate::apps::http::auth::SysopAuth;
use crate::apps::http::editor;

/// Build the webconfig sub-router.
///
/// Returns a `Router<()>` suitable for nesting with `nest_service`.
pub(crate) fn router(state: HttpState) -> Router {
    Router::new()
        .route("/", get(handle_config_index))
        .route("/chat/status", get(handle_chat_status).post(handle_chat_disconnect))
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
    let Some(ref chat) = state.services.chat else {
        return pages::page_chat_status(call, &[], &[], 0, Instant::now());
    };

    let users = chat.query_users().await;
    let links = chat.query_links().await;
    let local_count = chat.query_local_user_count().await;
    pages::page_chat_status(call, &users, &links, local_count, Instant::now())
}

#[derive(serde::Deserialize)]
struct DisconnectForm {
    user_id: u32,
}

/// Disconnect a chat user stream.
async fn handle_chat_disconnect(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    axum::Form(form): axum::Form<DisconnectForm>,
) -> Result<impl IntoResponse, StatusCode> {
    if let Some(ref chat) = state.services.chat {
        chat.user_logout(crate::chat::UserId(form.user_id)).await;
    }

    Ok(axum::response::Redirect::to("/config/chat/status").into_response())
}
