// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Axum route handlers for the web config interface.
//!
//! All routes require sysop authentication via HTTP Basic auth,
//! checked against the node's sysop password.  Configuration is
//! edited through the raw KDL editor — the pseudo-editable forms
//! ubpq rendered (which discarded input and printed "saved") were
//! deliberately left behind.  Chat status/disconnect is the one
//! live admin page.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;

use maud::PreEscaped;

use crate::apps::http::HttpState;

use super::pages;
use crate::apps::http::auth::SysopAuth;
use crate::apps::http::editor;

/// Build the webconfig sub-router.
///
/// Returns a `Router<()>` suitable for nesting with `nest_service`.
pub fn router(state: HttpState) -> Router {
    Router::new()
        .route("/", get(handle_config_index))
        .route("/chat/status", get(handle_chat_status).post(handle_chat_disconnect))
        .route("/editor", get(editor::handle_editor_get).post(editor::handle_editor_post))
        .with_state(state)
}

// -- Handlers --

async fn handle_config_index(
    _auth: SysopAuth,
    State(state): State<HttpState>,
) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    Ok(PreEscaped(pages::page_config_index(&call).into_string()).into_response())
}

/// Chat status page.
async fn handle_chat_status(
    _auth: SysopAuth,
    State(state): State<HttpState>,
) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    let Some(ref chat) = state.services.chat else {
        let html = pages::page_chat_status(&call, &[], &[], 0).into_string();
        return Ok(PreEscaped(html).into_response());
    };

    let users = chat.query_users().await;
    let user_rows: Vec<pages::ChatStatusUser> = users
        .iter()
        .map(|user| pages::ChatStatusUser {
            call: user.id.to_string(),
            name: user.name.clone(),
            node: user.node.to_string(),
            topic: user.topic.to_string(),
            idle_secs: user.time_connected.elapsed().as_secs(),
            qth: user.qth.clone(),
        })
        .collect();

    let links = chat.query_links().await;
    let link_rows: Vec<pages::ChatStatusLink> = links
        .iter()
        .map(|link| {
            let state_str = match link.state {
                crate::chat::LinkState::Linked => {
                    if let Some(rtt) = link.rtt {
                        format!("Open RTT {rtt}")
                    } else {
                        "Open".to_string()
                    }
                }
                crate::chat::LinkState::Connecting | crate::chat::LinkState::WaitingRTL => {
                    "Connecting".to_string()
                }
                crate::chat::LinkState::Idle => "Idle".to_string(),
            };
            pages::ChatStatusLink { call: link.node_id.to_string(), state: state_str }
        })
        .collect();

    let local_count = chat.query_local_user_count().await;
    let html = pages::page_chat_status(&call, &user_rows, &link_rows, local_count).into_string();
    Ok(PreEscaped(html).into_response())
}

/// Disconnect a chat user stream.
async fn handle_chat_disconnect(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    axum::Form(form): axum::Form<std::collections::HashMap<String, String>>,
) -> Result<impl IntoResponse, StatusCode> {
    if let Some(user_id_str) = form.get("user_id")
        && let Ok(user_id) = user_id_str.parse::<u32>()
        && let Some(ref chat) = state.services.chat
    {
        chat.user_logout(crate::chat::UserId(user_id)).await;
    }

    Ok(axum::response::Redirect::to("/config/chat/status").into_response())
}
