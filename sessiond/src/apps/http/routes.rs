// SPDX-License-Identifier: MIT

//! Axum route definitions and handlers for the web UI.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::Router;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use maud::{Markup, html};
use tower_http::compression::CompressionLayer;
use tower_http::services::ServeDir;
use tower_http::set_status::SetStatus;
use tower_http::trace::TraceLayer;

use serde::{Deserialize, Serialize};

use crate::chat::message::Topic;
use crate::store::StoreError;
use crate::types::message;
use uaprsd::station::Station;

use super::HttpState;
use super::aprs_pages;
use super::logviewer;
use super::metrics;
use super::pages;
use super::terminal;

/// Build the axum Router with all status page routes.
pub(crate) fn build_router(state: HttpState, prom_metrics: Arc<metrics::Metrics>) -> Router {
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
        .route("/chat/", get(handle_chat_topics))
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
        .fallback_service(static_files(&state))
        .layer(Extension(prom_metrics))
        .layer(TraceLayer::new_for_http())
        .layer(CompressionLayer::new())
        .with_state(state)
}

async fn handle_index(State(state): State<HttpState>) -> Markup {
    let session_count = state.engine.sessions.view().len();
    let engine = state.engine.connector.status().await;
    pages::page_index(
        &state.station.my_id,
        state.station.my_alias.as_ref(),
        session_count,
        engine.as_ref(),
    )
}

async fn handle_users(State(state): State<HttpState>) -> Markup {
    let sessions = state.engine.sessions.view().snapshot();
    let call = &state.station.my_id;
    pages::page_users(call, &sessions)
}

async fn handle_mheard(State(state): State<HttpState>) -> Result<Markup, StatusCode> {
    let call = &state.station.my_id;
    let heard = state.stores.mheard.all_entries().map_err(|e| {
        log::error!("store error: {e}");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    Ok(pages::page_mheard(call, &heard, state.clock.now()))
}

async fn handle_stats(State(state): State<HttpState>) -> Markup {
    let session_count = state.engine.sessions.view().len();
    let uptime_secs = state.uptime().as_secs();
    let engine = state.engine.connector.status().await;
    pages::page_stats(
        &state.station.my_id,
        state.station.my_alias.as_ref(),
        uptime_secs,
        session_count,
        engine.as_ref(),
    )
}

async fn handle_mail(State(state): State<HttpState>) -> Result<Markup, StatusCode> {
    let call = &state.station.my_id;
    let headers = state.stores.messages.all_headers().map_err(|e| {
        log::error!("store error: {e}");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    let messages: Vec<&message::Header> =
        headers.iter().rev().filter(|h| !h.killed).take(50).collect();
    Ok(pages::page_mail(call, &messages))
}

async fn handle_wp(State(state): State<HttpState>) -> Result<Markup, StatusCode> {
    let call = &state.station.my_id;
    let store_result: Result<Markup, StoreError> = (|| {
        if !state.stores.wp.enabled() {
            return Ok(pages::page_wp(call, None));
        }
        let mut records = state.stores.wp.all_records()?;
        records.sort_by(|a, b| a.callsign.cmp(&b.callsign));
        Ok(pages::page_wp(call, Some(&records)))
    })();
    match store_result {
        Ok(page) => Ok(page),
        Err(e) => {
            log::error!("store error: {e}");
            Err(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

async fn handle_profiles(State(state): State<HttpState>) -> Result<Markup, StatusCode> {
    let call = &state.station.my_id;
    let mut all_profiles = state.stores.profiles.all_profiles().map_err(|e| {
        log::error!("store error: {e}");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    all_profiles.sort_by(|a, b| a.call.cmp(&b.call));
    Ok(pages::page_profiles(call, &all_profiles))
}

async fn handle_aprs(State(state): State<HttpState>) -> Result<Markup, StatusCode> {
    let call = &state.station.my_id;
    let Some(ref aprs) = state.services.aprs else {
        return Ok(aprs_not_enabled(call));
    };

    let stations = aprs.stations().await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(pages::page_aprs_overview(call, &stations[..stations.len().min(200)]))
}

fn unix_seconds(now: jiff::Timestamp) -> u64 {
    u64::try_from(now.as_second()).unwrap_or(0)
}

/// The APRS page when there is no APRS service.
fn aprs_not_enabled(call: &crate::types::station::Id) -> Markup {
    pages::page_aprs(call, &html! { p { "APRS is not enabled" } })
}

async fn handle_monitor(State(state): State<HttpState>) -> Markup {
    let call = &state.station.my_id;
    pages::page_monitor(call, &state.station.monitor_log.recent(100))
}

// ---------------------------------------------------------------------------
// Chat routes
// ---------------------------------------------------------------------------

/// GET /chat/ -- topic list page.
async fn handle_chat_topics(State(state): State<HttpState>) -> Markup {
    let call = &state.station.my_id;
    let Some(ref chat) = state.services.chat else {
        return pages::page_chat_topics(call, None);
    };

    let topics = chat.query_topics().await;
    pages::page_chat_topics(call, Some(&topics))
}

/// Query parameters for chat messages.
#[derive(Deserialize)]
struct ChatMessagesQuery {
    #[serde(default)]
    topic: String,
}

/// GET /chat/messages?topic=NAME -- recent messages in a topic.
async fn handle_chat_messages(
    State(state): State<HttpState>,
    Query(params): Query<ChatMessagesQuery>,
) -> Markup {
    let call = &state.station.my_id;
    let topic = Topic::new(params.topic);

    let Some(ref chat) = state.services.chat else {
        return pages::page_chat_messages(call, &topic, None);
    };

    let messages = chat.query_history(Some(topic.clone()), 50).await;
    pages::page_chat_messages(call, &topic, Some(&messages))
}

/// Form data for sending a chat message.
#[derive(Deserialize)]
struct ChatSendForm {
    #[serde(default)]
    topic: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    callsign: String,
}

/// POST /chat/send -- send a message in a topic.
async fn handle_chat_send(
    State(state): State<HttpState>,
    axum::Form(form): axum::Form<ChatSendForm>,
) -> Result<impl IntoResponse, StatusCode> {
    let callsign = form.callsign.trim().to_uppercase();
    let text = form.text.trim().to_string();
    let topic = form.topic.clone();

    if !callsign.is_empty() && !text.is_empty() {
        let name = callsign.clone();
        let id =
            crate::types::station::Id::parse(&callsign).map_err(|_| StatusCode::BAD_REQUEST)?;
        if let Some(ref chat) = state.services.chat {
            let (chat_tx, _chat_rx) = tokio::sync::mpsc::channel(64);
            if let Ok((user_id, _welcome)) = chat.user_login(id, name, chat_tx).await {
                if !topic.is_empty() {
                    let _ = chat.user_input(user_id, format!("/T {topic}")).await;
                }
                let _ = chat.user_input(user_id, text).await;
                chat.user_logout(user_id).await;
            }
        }
    }

    // Redirect back to the messages page
    Ok(axum::response::Redirect::to(&format!("/chat/messages?topic={topic}")))
}

async fn handle_streams(State(state): State<HttpState>) -> Markup {
    let sessions = state.engine.sessions.view().snapshot();
    let call = &state.station.my_id;
    pages::page_streams(call, &sessions)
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
    let stations = aprs.stations().await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let mut out = String::new();
    for (st, pos) in stations.iter().filter_map(|st| st.pos.map(|pos| (st, pos))) {
        let _ = writeln!(out, "{}|{:.6}|{:.6}|0|0|0|{}", st.id, pos.lat, pos.lon, st.last_comment);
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
    let stations = aprs.stations().await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let mut out = String::new();
    for (st, pos) in stations.iter().filter_map(|st| st.pos.map(|pos| (st, pos))) {
        // AIS format: MMSI|name|lat|lon|course|speed|type|comment
        let _ = writeln!(
            out,
            "{}|{}|{:.6}|{:.6}|0|0|AIS|{}",
            st.id, st.id, pos.lat, pos.lon, st.last_comment,
        );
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
) -> Result<Markup, StatusCode> {
    let call = &state.station.my_id;
    let Some(ref aprs) = state.services.aprs else {
        return Ok(aprs_not_enabled(call));
    };

    let station = aprs.station(&station_call).await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;

    Ok(match station {
        Some(st) => aprs_pages::page_aprs_station(&st, unix_seconds(state.clock.now()), call),
        None => aprs_station_not_found(call, &station_call),
    })
}

/// The APRS page for a station it has not heard.
fn aprs_station_not_found(call: &crate::types::station::Id, station_call: &str) -> Markup {
    pages::page_aprs(
        call,
        &html! {
            p { "Station " (station_call) " not found" }
            p { a href="/aprs" { "Back" } }
        },
    )
}

#[derive(Deserialize)]
struct StationsQuery {
    filter: Option<String>,
}

async fn handle_aprs_stations(
    State(state): State<HttpState>,
    Query(params): Query<StationsQuery>,
) -> Result<Markup, StatusCode> {
    let call = &state.station.my_id;
    let Some(ref aprs) = state.services.aprs else {
        return Ok(aprs_not_enabled(call));
    };

    let filter = params.filter;
    let stations = aprs.stations().await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let now = unix_seconds(state.clock.now());
    let here = state.station.config.station.position;
    let in_grid = |st: &&Station| match (&filter, st.pos) {
        (Some(grid), Some(pos)) => {
            uaprsd::geo::to_maidenhead(pos.lat, pos.lon).is_some_and(|g| g.starts_with(grid))
        }
        (Some(_), None) => false,
        (None, _) => true,
    };
    let stations: Vec<&Station> = stations.iter().filter(in_grid).collect();
    Ok(aprs_pages::page_aprs_stations(&stations, here, now, call))
}

async fn handle_aprs_track(
    State(state): State<HttpState>,
    Path(station_call): Path<String>,
) -> Result<Markup, StatusCode> {
    let call = &state.station.my_id;
    let Some(ref aprs) = state.services.aprs else {
        return Ok(aprs_not_enabled(call));
    };

    let station = aprs.station(&station_call).await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;

    Ok(match station.filter(|st| !st.position_history.is_empty()) {
        None => aprs_station_not_found(call, &station_call),
        Some(st) => aprs_pages::page_aprs_track(&st, call),
    })
}

/// Serve the APRS symbol icon sheet from a configured filesystem path.
async fn handle_aprs_icons(
    State(state): State<HttpState>,
) -> Result<impl IntoResponse, StatusCode> {
    let path = state.station.config.aprs().and_then(|a| a.icon_file.clone());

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
    alias: Option<String>,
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
            alias: state.station.my_alias.as_ref().map(ToString::to_string),
            locator: state.station.config.station.locator.clone(),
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
            let peer = match &entry.record.remote {
                Some(remote) => format!("{remote}"),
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
                "digis": entry.digis.iter().map(std::string::ToString::to_string).collect::<Vec<_>>(),
                "frequency": entry.frequency,
                "locator": entry.locator,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "mheard": all_entries })))
}

/// Static files from `{data_dir}/HTML`, or the 404 page.
fn static_files(state: &HttpState) -> ServeDir<SetStatus<axum::routing::MethodRouter>> {
    let html = state.station.config.storage.data_dir.join("HTML");
    ServeDir::new(html).not_found_service(get(handle_404).with_state(state.clone()))
}

async fn handle_404(State(state): State<HttpState>) -> Response {
    let call = &state.station.my_id;
    (StatusCode::NOT_FOUND, pages::page_404(call)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::password_hash;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    /// Send a GET request to the router and return (status, body).
    ///
    /// The `CancellationToken` is held for the duration of the request so
    /// that background tasks (node handler, mock netrom) remain alive.
    async fn get(path: &str) -> (StatusCode, String) {
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        let (status, body, _) = get_from(&app_for(&ts), path).await;
        (status, body)
    }

    fn app_for(ts: &crate::apps::test_helpers::TestStation) -> Router {
        let metrics = std::sync::Arc::new(super::metrics::Metrics::new());
        build_router(state_for(ts), metrics)
    }

    fn state_for(ts: &crate::apps::test_helpers::TestStation) -> HttpState {
        let auth_svc = ts.auth.clone();
        let services = crate::apps::ServiceHandles::default();
        HttpState {
            clock: crate::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
            station: ts.station_view(),
            engine: ts.engine_handles(),
            stores: ts.store_handles(),
            services,
            maker: ts.maker(),
            app_modes: ts.app_modes(),
            auth: auth_svc,
            secure: false,
        }
    }

    #[tokio::test]
    async fn uptime_is_elapsed_time_at_the_http_clock() {
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        let mut state = state_for(&ts);
        state.station.started_at = jiff::Timestamp::constant(1_699_999_940, 0);
        assert_eq!(state.uptime(), jiff::SignedDuration::from_secs(60));
        state.station.started_at = jiff::Timestamp::constant(1_700_000_001, 0);
        assert_eq!(state.uptime(), jiff::SignedDuration::ZERO);
    }

    #[tokio::test]
    async fn mail_admin_creates_a_profile_at_the_http_time() {
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        let operator = crate::test_util::who("N7LEM");
        ts.identity.set_password(&password_hash(), &operator, "secret").await.unwrap();
        ts.auth.grant(&operator, crate::identity::Role::Sysop).unwrap();
        let req = Request::builder()
            .method("POST")
            .uri("/mail-admin/user/W1AW")
            .header("authorization", "Basic TjdMRU06c2VjcmV0")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(axum::body::Body::from(
                "name=Hiram&homebbs=&qth=&zip=&page_len=20&last_listed=0&ssh_keys=",
            ))
            .unwrap();
        assert_eq!(app_for(&ts).oneshot(req).await.unwrap().status(), StatusCode::OK);
        assert_eq!(
            ts.profiles.get(&crate::test_util::who("W1AW")).unwrap().unwrap().created,
            jiff::Timestamp::constant(1_700_000_000, 0)
        );
    }

    async fn get_from(app: &Router, path: &str) -> (StatusCode, String, String) {
        let req = Request::builder().uri(path).body(axum::body::Body::empty()).unwrap();
        let response = app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&body).to_string(), content_type)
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
    async fn a_file_under_html_is_served_and_nothing_above_it_is() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("HTML")).unwrap();
        std::fs::write(dir.path().join("HTML/hello.txt"), "hello").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "no").unwrap();
        let mut config = crate::test_util::test_config();
        config.storage.data_dir = dir.path().to_path_buf();
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station_with_config(config);
        let app = app_for(&ts);

        assert_eq!(
            get_from(&app, "/hello.txt").await,
            (StatusCode::OK, "hello".to_owned(), "text/plain".to_owned())
        );
        let (status, body, _) = get_from(&app, "/missing.txt").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("404"), "{body}");
        let (status, body, _) = get_from(&app, "/../secret.txt").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }

    #[tokio::test]
    async fn get_metrics_ok() {
        let (status, body) = get("/metrics").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("usrv_node_uptime_seconds"), "should contain uptime gauge");
        assert!(body.contains("usrv_node_sessions"), "should contain sessions gauge");
    }
}
