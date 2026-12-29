// SPDX-License-Identifier: ISC

//! Axum route handlers for the web config interface.
//!
//! All routes require sysop authentication by HTTP Basic auth.  The
//! configuration is shown only as KDL text.  Chat status is the one page
//! that shows live state.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;

use maud::Html;

use crate::HttpState;

use super::pages;
use crate::auth::SysopAuth;

/// Build the webconfig sub-router.
///
/// Returns a `Router<()>` suitable for nesting with `nest_service`.
pub(crate) fn router(state: HttpState) -> Router {
    Router::new()
        .route("/", get(handle_config_index))
        .route("/chat/status", get(handle_chat_status))
        .route("/file", get(handle_config_file))
        .with_state(state)
}

// -- Handlers --

async fn handle_config_index(_auth: SysopAuth, State(state): State<HttpState>) -> Html {
    let call = &state.station.my_id;
    pages::page_config_index(call)
}

async fn handle_config_file(_auth: SysopAuth, State(state): State<HttpState>) -> Html {
    let path = state.station.config.storage.config_file_path.clone().unwrap_or_default();
    let text = tokio::fs::read_to_string(&path).await;
    pages::page_config_file(&state.station.my_id, &path, &text)
}

/// Chat status page.
async fn handle_chat_status(
    _auth: SysopAuth,
    State(state): State<HttpState>,
) -> Result<Html, StatusCode> {
    let (call, charset) = (&state.station.my_id, &state.station.config.mail_charset());
    let Some(ref chat) = state.chat else {
        return Ok(pages::page_chat_status(call, charset, &[], &[]));
    };

    let users = chat.users().await.map_err(|e| crate::no_chatd(&e))?;
    let links = chat.links().await.map_err(|e| crate::no_chatd(&e))?;
    Ok(pages::page_chat_status(call, charset, &users, &links))
}
