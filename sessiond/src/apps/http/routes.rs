// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Axum route definitions and handlers for the web UI.

use std::sync::Arc;

use axum::Router;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use maud::{PreEscaped, html};
use tower_http::compression::CompressionLayer;
use tower_http::trace::TraceLayer;

use serde::{Deserialize, Serialize};

use crate::store::StoreError;
use crate::store::profile::Store as _;
use crate::store::wp::Store as _;

use super::HttpState;
use super::aprs_pages::{self, StationInfo};
use super::logviewer;
use super::metrics;
use super::pages;
use super::terminal;

/// Build the axum Router with all status page routes.
pub fn build_router(state: HttpState, prom_metrics: Arc<metrics::Metrics>) -> Router {
    let webmail = crate::apps::webmail::routes::router(state.clone());
    let webconfig = crate::apps::webconfig::routes::router(state.clone());
    let mail_admin = crate::apps::mail_admin::routes::mail_admin_router(state.clone());
    let term_router = terminal::router(state.clone());

    Router::new()
        .route("/", get(handle_index))
        .route("/index.html", get(handle_index))
        .route("/users", get(handle_users))
        .route("/streams", get(handle_streams))
        .route("/mheard", get(handle_mheard))
        .route("/stats", get(handle_stats))
        .route("/mail", get(handle_mail))
        .route("/wp", get(handle_wp))
        .route("/profiles", get(handle_profiles))
        .route("/aprs", get(handle_aprs))
        .route("/aprs/station/{call}", get(handle_aprs_station))
        .route("/aprs/station/{call}/track", get(handle_aprs_track))
        .route("/aprs/stations", get(handle_aprs_stations))
        .route("/aprs/icons.png", get(handle_aprs_icons))
        .route("/monitor", get(handle_monitor))
        .route("/chat/", get(handle_chat_rooms))
        .route("/chat/messages", get(handle_chat_messages))
        .route("/chat/send", post(handle_chat_send))
        .route("/aisdata.txt", get(handle_aisdata_txt))
        .route("/aprsdata.txt", get(handle_aprsdata_txt))
        // Signon redirect to webmail login
        .route("/signon", get(handle_signon))
        // JSON API endpoints
        .route("/api/info", get(handle_api_info))
        .route("/api/users", get(handle_api_users))
        .route("/api/mheard", get(handle_api_mheard))
        .route("/rhp", get(handle_rhp_ws))
        .route("/logs", get(logviewer::handle_logs_index))
        .route("/logs/{name}", get(logviewer::handle_log_view))
        .nest_service("/terminal", term_router)
        .nest_service("/webmail", webmail)
        .nest_service("/mail-admin", mail_admin)
        .nest_service("/config", webconfig)
        .route("/metrics", get(metrics::handle_metrics))
        .fallback(handle_fallback)
        .layer(Extension(prom_metrics))
        .layer(TraceLayer::new_for_http())
        .layer(CompressionLayer::new())
        .with_state(state)
}

async fn handle_index(State(state): State<HttpState>) -> Result<impl IntoResponse, StatusCode> {
    let session_count = state.engine.sessions.view().len();
    let alias = state.station.my_alias.clone();
    let call = state.station.my_id.to_string();
    Ok(PreEscaped(pages::page_index(&alias, &call, session_count).into_string()).into_response())
}

async fn handle_users(State(state): State<HttpState>) -> Result<impl IntoResponse, StatusCode> {
    let sessions = state.engine.sessions.view().snapshot();
    let call = state.station.my_id.to_string();
    Ok(PreEscaped(pages::page_users(&call, &sessions).into_string()).into_response())
}

async fn handle_mheard(State(state): State<HttpState>) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    Ok(PreEscaped(pages::page_mheard(&state.stores.mheard, &call).into_string()).into_response())
}

async fn handle_stats(State(state): State<HttpState>) -> Result<impl IntoResponse, StatusCode> {
    let session_count = state.engine.sessions.view().len();
    let alias = state.station.my_alias.clone();
    let uptime_secs = state.uptime().as_secs();
    let call = state.station.my_id.to_string();
    Ok(PreEscaped(pages::page_stats(&alias, uptime_secs, &call, session_count).into_string())
        .into_response())
}

async fn handle_mail(State(state): State<HttpState>) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    let headers = state.stores.messages.all_headers().map_err(|e| {
        log::error!("store error: {e}");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    let messages: Vec<pages::MailListEntry> = headers
        .iter()
        .rev()
        .filter(|h| !h.killed)
        .take(50)
        .map(|h| pages::MailListEntry {
            id: h.id.into(),
            msg_type: h.msg_type.to_string(),
            from: h.from.clone(),
            to: h.to.clone(),
            subject: h.subject.clone(),
            status: h.status().to_string(),
        })
        .collect();
    Ok(PreEscaped(pages::page_mail(&call, &messages).into_string()).into_response())
}

async fn handle_wp(State(state): State<HttpState>) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    let store_result: Result<String, StoreError> = (|| {
        let enabled = state.stores.wp.enabled()?;
        if !enabled {
            return Ok(pages::page_wp(&call, false, &[]).into_string());
        }
        let mut records = state.stores.wp.all_records()?;
        records.sort_by(|a, b| a.callsign.cmp(&b.callsign));
        let entries: Vec<pages::WpEntry> = records
            .iter()
            .map(|rec| pages::WpEntry {
                callsign: rec.callsign.to_string(),
                wp_type: rec.wp_type.to_string(),
                homebbs: rec.first_homebbs.clone(),
                name: rec.name.clone(),
                qth: rec.first_qth.clone(),
                seen_count: rec.seen_count as u32,
            })
            .collect();
        Ok(pages::page_wp(&call, true, &entries).into_string())
    })();
    match store_result {
        Ok(html) => Ok(PreEscaped(html).into_response()),
        Err(e) => {
            log::error!("store error: {e}");
            Err(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

async fn handle_profiles(State(state): State<HttpState>) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    let mut all_profiles = state.stores.profiles.all_profiles().map_err(|e| {
        log::error!("store error: {e}");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    all_profiles.sort_by(|a, b| a.call.cmp(&b.call));
    let entries: Vec<pages::ProfileEntry> = all_profiles
        .iter()
        .map(|p| pages::ProfileEntry {
            call: p.call.to_string(),
            name: p.name.clone(),
            homebbs: p.homebbs.clone(),
            qth: p.qth.clone(),
            zip: p.zip.clone(),
            flags: format!("{:?}", p.flags),
        })
        .collect();
    Ok(PreEscaped(pages::page_profiles(&call, &entries).into_string()).into_response())
}

async fn handle_aprs(State(state): State<HttpState>) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    let Some(ref aprs) = state.services.aprs else {
        let body = html! { p { "APRS is not enabled" } };
        let html = pages::page_aprs(&call, body).into_string();
        return Ok(PreEscaped(html).into_response());
    };

    let overview = aprs.query_overview().await.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let entries: Vec<pages::AprsEntry> = overview
        .into_iter()
        .map(|e| pages::AprsEntry {
            call: e.call,
            position: e.position,
            packet_count: e.packet_count,
            last_port: e.last_port,
            comment: e.comment,
        })
        .collect();
    let html = pages::page_aprs_overview(&call, &entries).into_string();
    Ok(PreEscaped(html).into_response())
}

async fn handle_monitor(State(state): State<HttpState>) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    let recent = state.station.monitor_log.lock().unwrap();
    let entries: Vec<pages::MonitorEntry> = recent
        .iter()
        .rev()
        .take(100)
        .map(|frame| pages::MonitorEntry {
            port: frame.port,
            direction: if frame.direction == crate::core::events::Direction::Tx {
                "TX"
            } else {
                "RX"
            },
            frame_type: frame.frame_type.clone(),
            detail: frame.full_text.clone(),
        })
        .collect();
    Ok(PreEscaped(pages::page_monitor(&call, &entries).into_string()).into_response())
}

// ---------------------------------------------------------------------------
// Chat routes
// ---------------------------------------------------------------------------

/// GET /chat/ -- room list page.
async fn handle_chat_rooms(
    State(state): State<HttpState>,
) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    let Some(ref chat) = state.services.chat else {
        let html = pages::page_chat_rooms(&call, false, &[], 0).into_string();
        return Ok(PreEscaped(html).into_response());
    };

    let rooms = chat.query_rooms().await;
    let total_users: usize = rooms.iter().map(|(_, c)| c).sum();
    let entries: Vec<pages::ChatRoomEntry> = rooms
        .iter()
        .map(|(name, count)| pages::ChatRoomEntry { name: name.clone(), user_count: *count })
        .collect();
    let html = pages::page_chat_rooms(&call, true, &entries, total_users).into_string();
    Ok(PreEscaped(html).into_response())
}

/// Query parameters for chat messages.
#[derive(Deserialize)]
struct ChatMessagesQuery {
    #[serde(default)]
    room: String,
}

/// GET /chat/messages?room=NAME -- recent messages for a room.
async fn handle_chat_messages(
    State(state): State<HttpState>,
    Query(params): Query<ChatMessagesQuery>,
) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    let room = params.room;
    let display_room = if room.is_empty() { "Main" } else { &room };

    let Some(ref chat) = state.services.chat else {
        let html = pages::page_chat_messages(&call, display_room, false, &[]).into_string();
        return Ok(PreEscaped(html).into_response());
    };

    let topic_filter = if room.is_empty() || room.eq_ignore_ascii_case("Main") {
        Some(String::new())
    } else {
        Some(room.clone())
    };
    let messages = chat.query_history(topic_filter, 50).await;

    // Messages are in reverse order (most recent first), display oldest first.
    let entries: Vec<pages::ChatMessageEntry> = messages
        .iter()
        .rev()
        .map(|msg| pages::ChatMessageEntry { formatted: msg.formatted.clone() })
        .collect();

    let html = pages::page_chat_messages(&call, display_room, true, &entries).into_string();
    Ok(PreEscaped(html).into_response())
}

/// Form data for sending a chat message.
#[derive(Deserialize)]
struct ChatSendForm {
    #[serde(default)]
    room: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    callsign: String,
}

/// POST /chat/send -- send a message to a room.
async fn handle_chat_send(
    State(state): State<HttpState>,
    axum::Form(form): axum::Form<ChatSendForm>,
) -> Result<impl IntoResponse, StatusCode> {
    let callsign = form.callsign.trim().to_uppercase();
    let text = form.text.trim().to_string();
    let room = form.room.clone();

    if !callsign.is_empty() && !text.is_empty() {
        let name = callsign.clone();
        let id =
            crate::types::station::Id::parse(&callsign).map_err(|_| StatusCode::BAD_REQUEST)?;
        if let Some(ref chat) = state.services.chat {
            let (chat_tx, _chat_rx) = tokio::sync::mpsc::channel(64);
            if let Ok((user_id, _welcome)) = chat.user_login(id, name, chat_tx).await {
                if !room.is_empty() && !room.eq_ignore_ascii_case("Main") {
                    let join_cmd = format!("/J {room}");
                    let _ = chat.user_input(user_id, join_cmd).await;
                }
                let _ = chat.user_input(user_id, text).await;
                chat.user_logout(user_id).await;
            }
        }
    }

    // Redirect back to the messages page
    let redirect_url = if room.is_empty() {
        "/chat/messages?room=Main".to_string()
    } else {
        format!("/chat/messages?room={room}")
    };
    Ok(axum::response::Redirect::to(&redirect_url))
}

async fn handle_streams(State(state): State<HttpState>) -> Result<impl IntoResponse, StatusCode> {
    let sessions = state.engine.sessions.view().snapshot();
    let call = state.station.my_id.to_string();
    Ok(PreEscaped(pages::page_streams(&call, &sessions).into_string()).into_response())
}

/// APRS data text export.
///
/// Returns one line per station: call lat lon course speed altitude comment.
async fn handle_aprsdata_txt(State(state): State<HttpState>) -> Result<Response, StatusCode> {
    let Some(ref aprs) = state.services.aprs else {
        return Ok(Response::builder()
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(axum::body::Body::from(""))
            .unwrap());
    };
    let Some(entries) = aprs.query_data_export().await else {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    };
    let mut out = String::new();
    for e in entries {
        out.push_str(&format!("{}|{:.6}|{:.6}|0|0|0|{}\n", e.call, e.lat, e.lon, e.comment));
    }
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(axum::body::Body::from(out))
        .unwrap())
}

/// AIS data text export.
async fn handle_aisdata_txt(State(state): State<HttpState>) -> Result<Response, StatusCode> {
    let Some(ref aprs) = state.services.aprs else {
        return Ok(Response::builder()
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(axum::body::Body::from(""))
            .unwrap());
    };
    let Some(entries) = aprs.query_data_export().await else {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    };
    let mut out = String::new();
    for e in entries {
        // AIS format: MMSI|name|lat|lon|course|speed|type|comment
        out.push_str(&format!(
            "{}|{}|{:.6}|{:.6}|0|0|AIS|{}\n",
            e.call, e.call, e.lat, e.lon, e.comment,
        ));
    }
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(axum::body::Body::from(out))
        .unwrap())
}

/// Signon redirect — sends users to the WebMail login page.
async fn handle_signon() -> impl IntoResponse {
    axum::response::Redirect::to("/webmail/login")
}

async fn handle_rhp_ws(ws: WebSocketUpgrade, State(state): State<HttpState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| {
        let connector = state.engine.connector.clone();
        let node_id = state.station.my_id.clone();
        crate::apps::rhp::handler::handle_rhp_connection(socket, connector, node_id)
    })
}

async fn handle_aprs_station(
    State(state): State<HttpState>,
    Path(station_call): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    let Some(ref aprs) = state.services.aprs else {
        let body = html! { p { "APRS is not enabled" } };
        let html = pages::page_aprs(&call, body).into_string();
        return Ok(PreEscaped(html).into_response());
    };

    let detail = aprs
        .query_station_detail(station_call.clone())
        .await
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;

    let html = match detail {
        Some(st) => {
            let info = StationInfo {
                call: st.call,
                lat: st.lat,
                lon: st.lon,
                comment: st.comment,
                packet_count: st.packet_count,
                last_port: st.last_port,
                last_heard: st.last_heard,
                weather: st.weather,
                path: st.path,
            };
            aprs_pages::page_aprs_station(&info, &call).into_string()
        }
        None => {
            let body = html! {
                p { "Station " (station_call) " not found" }
                p { a href="/aprs" { "Back" } }
            };
            pages::page_aprs(&call, body).into_string()
        }
    };
    Ok(PreEscaped(html).into_response())
}

async fn handle_aprs_stations(
    State(state): State<HttpState>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    let Some(ref aprs) = state.services.aprs else {
        let body = html! { p { "APRS is not enabled" } };
        let html = pages::page_aprs(&call, body).into_string();
        return Ok(PreEscaped(html).into_response());
    };

    let filter = params.get("filter").cloned();
    let stations = aprs.query_station_list(filter).await.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;

    let entries: Vec<aprs_pages::StationListEntry> = stations
        .into_iter()
        .map(|st| aprs_pages::StationListEntry {
            call: st.call,
            symbol_name: st.symbol_name,
            symbol_table: st.symbol_table,
            symbol_code: st.symbol_code,
            lat: st.lat,
            lon: st.lon,
            last_heard: st.last_heard,
            packet_count: st.packet_count,
            comment: st.comment,
        })
        .collect();

    let html = aprs_pages::page_aprs_stations(&entries, &call).into_string();
    Ok(PreEscaped(html).into_response())
}

async fn handle_aprs_track(
    State(state): State<HttpState>,
    Path(station_call): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let call = state.station.my_id.to_string();
    let Some(ref aprs) = state.services.aprs else {
        let body = html! { p { "APRS is not enabled" } };
        let html = pages::page_aprs(&call, body).into_string();
        return Ok(PreEscaped(html).into_response());
    };

    let track_data =
        aprs.query_track(station_call.clone()).await.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;

    let html = if track_data.is_empty() {
        let body = html! {
            p { "Station " (station_call) " not found" }
            p { a href="/aprs" { "Back" } }
        };
        pages::page_aprs(&call, body).into_string()
    } else {
        let track: Vec<aprs_pages::TrackEntry> = track_data
            .into_iter()
            .map(|e| aprs_pages::TrackEntry { time: e.time, lat: e.lat, lon: e.lon })
            .collect();
        aprs_pages::page_aprs_track(&station_call, &track, &call).into_string()
    };
    Ok(PreEscaped(html).into_response())
}

/// Serve the APRS symbol icon sheet from a configured filesystem path.
async fn handle_aprs_icons(
    State(state): State<HttpState>,
) -> Result<impl IntoResponse, StatusCode> {
    let path = state.station.config.aprs.icon_file.clone();

    let Some(path) = path else {
        return Err(StatusCode::NOT_FOUND);
    };

    let data = tokio::fs::read(&path).await.map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(([(header::CONTENT_TYPE, "image/png")], data))
}

// --- JSON API endpoints ---

/// `/api/info` — returns node call, alias, locator, version.
#[derive(Debug, Serialize)]
struct ApiInfo {
    info: ApiInfoInner,
}

#[derive(Debug, Serialize)]
struct ApiInfoInner {
    #[serde(rename = "NodeCall")]
    node_id: String,
    #[serde(rename = "Alias")]
    alias: String,
    #[serde(rename = "Locator")]
    locator: String,
    #[serde(rename = "Version")]
    version: String,
}

async fn handle_api_info(
    State(state): State<HttpState>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let info = ApiInfo {
        info: ApiInfoInner {
            node_id: state.station.my_id.to_string(),
            alias: state.station.my_alias.clone(),
            locator: state.station.config.location.locator.clone(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        },
    };
    Ok(Json(serde_json::to_value(&info).unwrap_or(serde_json::Value::Null)))
}

/// `/api/users` — returns active sessions.
async fn handle_api_users(
    State(state): State<HttpState>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let sessions = state.engine.sessions.view().snapshot();
    let users: Vec<serde_json::Value> = sessions
        .iter()
        .map(|entry| {
            let peer = match &entry.record.remote_id {
                Some(id) => format!("{id}"),
                None => String::new(),
            };
            serde_json::json!({
                "call": entry.record.user.to_string(),
                "peer": peer,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "users": users })))
}

/// `/api/mheard` — returns the MHEARD table across all ports.
async fn handle_api_mheard(
    State(state): State<HttpState>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let entries = state.stores.mheard.all_entries().unwrap_or_default();
    let all_entries: Vec<serde_json::Value> = entries
        .into_iter()
        .map(|entry| {
            serde_json::json!({
                "call": entry.id.to_string(),
                "port": entry.port,
                "count": entry.count,
                "last_heard": entry.last_heard.to_string(),
                "mode": entry.mode.as_char().to_string(),
                "digis": entry.digis.iter().map(|d| d.to_string()).collect::<Vec<_>>(),
                "frequency": entry.frequency,
                "locator": entry.locator,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "mheard": all_entries })))
}

/// Fallback handler — serves static files from `HTML/` directory, or returns 404 if not found.
async fn handle_fallback(State(state): State<HttpState>, req: axum::extract::Request) -> Response {
    let path = req.uri().path().trim_start_matches('/');

    // Try to serve from {data_dir}/HTML/{path}
    let data_dir = state.station.config.storage.data_dir.clone();

    if !data_dir.is_empty() && !path.is_empty() {
        let file_path = std::path::Path::new(&data_dir).join("HTML").join(path);
        // Sanitize: ensure resolved path is still under HTML/
        if let Ok(canonical) = file_path.canonicalize() {
            let html_dir = std::path::Path::new(&data_dir).join("HTML");
            if let Ok(html_canonical) = html_dir.canonicalize()
                && canonical.starts_with(&html_canonical)
                && let Ok(contents) = tokio::fs::read(&canonical).await
            {
                let content_type = guess_content_type(canonical.to_str().unwrap_or(""));
                return Response::builder()
                    .header(header::CONTENT_TYPE, content_type)
                    .body(axum::body::Body::from(contents))
                    .unwrap();
            }
        }
    }

    // 404
    let call = state.station.my_id.to_string();
    (StatusCode::NOT_FOUND, pages::page_404(&call)).into_response()
}

/// Guess Content-Type from file extension.
fn guess_content_type(path: &str) -> &'static str {
    let lower = path.to_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".js") {
        "application/javascript"
    } else if lower.ends_with(".css") {
        "text/css"
    } else if lower.ends_with(".json") {
        "application/json"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".bmp") {
        "image/bmp"
    } else if lower.ends_with(".ico") {
        "image/x-icon"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".txt") {
        "text/plain; charset=utf-8"
    } else if lower.ends_with(".xml") {
        "application/xml"
    } else {
        "application/octet-stream"
    }
}

// ---------------------------------------------------------------------------
// Display snapshot helpers
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    /// Send a GET request to the router and return (status, body).
    ///
    /// The `CancellationToken` is held for the duration of the request so
    /// that background tasks (node handler, mock netrom) remain alive.
    async fn get(path: &str) -> (StatusCode, String) {
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        let maker = ts.maker();
        let auth_svc = crate::apps::auth::AuthService::new(
            crate::apps::auth::Config::default(),
            ts.profiles.clone(),
        );
        use crate::apps::session::mode::{
            EngineHandles, ServiceHandles, StationView, StoreHandles,
        };
        let station = StationView {
            my_id: ts.my_id.clone(),
            my_alias: ts.my_alias.clone(),
            config: ts.config,
            monitor_log: ts.monitor_log.clone(),
            started_at: ts.started_at,
        };
        let engine = EngineHandles {
            connector: ts.connector.clone(),
            sessions: ts.sessions.clone(),
            monitor_tx: ts.monitor_tx.clone(),
        };
        let stores = StoreHandles {
            messages: ts.messages.clone(),
            profiles: ts.profiles.clone(),
            wp: ts.wp.clone(),
            hadr: ts.hadr.clone(),
            mheard: ts.mheard.clone(),
        };
        let services = ServiceHandles { forward: None, chat: None, aprs: None, bbs_config: None };
        let state = HttpState {
            node_id_str: ts.my_id.to_string(),
            station,
            engine,
            stores,
            services,
            maker,
            auth: auth_svc,
        };
        let metrics = std::sync::Arc::new(super::metrics::Metrics::new());
        let app = build_router(state, metrics);
        let req = Request::builder().uri(path).body(axum::body::Body::empty()).unwrap();
        let response = app.oneshot(req).await.unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&body).to_string();
        (status, text)
    }

    #[tokio::test]
    async fn get_index_ok() {
        let (status, body) = get("/").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("N7LEM"), "index should contain node call");
    }

    #[tokio::test]
    async fn engine_pages_are_absent() {
        // Ports/nodes/routes/links render engine state; the pages
        // return with the protocol engine's gRPC surface.
        for path in ["/ports", "/nodes", "/routes", "/links"] {
            let (status, _body) = get(path).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path} should be absent");
        }
    }

    #[tokio::test]
    async fn get_users_ok() {
        let (status, _body) = get("/users").await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn get_mheard_ok() {
        let (status, _body) = get("/mheard").await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn get_stats_ok() {
        let (status, _body) = get("/stats").await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn get_api_info_ok() {
        let (status, body) = get("/api/info").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("N7LEM"), "API info should contain node call");
    }

    #[tokio::test]
    async fn get_nonexistent_returns_404() {
        let (status, body) = get("/this-does-not-exist").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("404"), "fallback should render a 404 page");
    }

    #[tokio::test]
    async fn get_metrics_ok() {
        let (status, body) = get("/metrics").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("usrv_node_uptime_seconds"), "should contain uptime gauge");
        assert!(body.contains("usrv_node_sessions"), "should contain sessions gauge");
    }
}
