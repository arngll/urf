// SPDX-License-Identifier: ISC

//! Axum route definitions and handlers for the web UI.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use maud::{Html, html};
use tower_http::compression::CompressionLayer;
use tower_http::services::ServeDir;
use tower_http::set_status::SetStatus;
use tower_http::trace::TraceLayer;

use serde::{Deserialize, Serialize};

use aprsd_client::Station;
use chatd_client::chat::Topic;
use internet_utils::percent;
use messagesd_client::message::{Requester, Scope};
use urf::stationd::heard::Entry;
use urf_mail::message;

use super::HttpState;
use super::aprs_pages;
use super::auth::{SysopAuth, UserAuth};
use super::logviewer;
use super::metrics;
use super::origin;
use super::pages;
use super::terminal;

/// Build the axum Router with all status page routes.
pub(crate) fn build_router(state: HttpState, prom_metrics: Arc<metrics::Metrics>) -> Router {
    let webmail = crate::webmail::routes::router(state.clone());
    let webconfig = crate::webconfig::routes::router(state.clone());
    let mail_admin = crate::mail_admin::routes::mail_admin_router(state.clone());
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
        .route("/logs", get(logviewer::handle_logs_index))
        .route("/logs/{name}", get(logviewer::handle_log_view))
        .nest_service("/terminal", term_router)
        .nest_service("/webmail", webmail)
        .nest_service("/mail-admin", mail_admin)
        .nest_service("/config", webconfig)
        .route("/metrics", get(metrics::handle_metrics))
        .fallback_service(static_files(&state))
        .layer(axum::middleware::from_fn(origin::refuse_other_sites))
        .layer(Extension(prom_metrics))
        .layer(TraceLayer::new_for_http())
        .layer(CompressionLayer::new())
        .with_state(state)
}

async fn handle_index(State(state): State<HttpState>) -> Result<Html, StatusCode> {
    let session_count = state.listed().await?.len();
    let packetd = state.packetd.status().await;
    Ok(pages::page_index(
        &state.station.my_id,
        state.station.my_alias.as_ref(),
        session_count,
        packetd.as_ref(),
    ))
}

async fn handle_users(State(state): State<HttpState>) -> Result<Html, StatusCode> {
    let sessions = state.listed().await?;
    let call = &state.station.my_id;
    Ok(pages::page_users(call, &sessions))
}

async fn heard(state: &HttpState) -> Result<Vec<Entry>, StatusCode> {
    state.mheard.entries(None).await.map_err(|e| {
        log::error!("asking for the heard list: {e}");
        StatusCode::SERVICE_UNAVAILABLE
    })
}

async fn handle_mheard(State(state): State<HttpState>) -> Result<Html, StatusCode> {
    let call = &state.station.my_id;
    let heard = heard(&state).await?;
    Ok(pages::page_mheard(call, &heard, state.clock.now()))
}

async fn handle_stats(State(state): State<HttpState>) -> Result<Html, StatusCode> {
    let session_count = state.listed().await?.len();
    let uptime = state.uptime(state.clock.now());
    let packetd = state.packetd.status().await;
    Ok(pages::page_stats(
        &state.station.my_id,
        state.station.my_alias.as_ref(),
        uptime,
        session_count,
        packetd.as_ref(),
    ))
}

const MAIL_PAGE: usize = 50;

async fn handle_mail(State(state): State<HttpState>) -> Result<Html, StatusCode> {
    let call = &state.station.my_id;
    let scope = Scope { requester: Requester::Anonymous, killed: false };
    let bulletins = message::Selection::Bulletins(None);
    let newest = message::Selection::Last(MAIL_PAGE, Box::new(bulletins));
    let entries = state.messagesd.messages.select(&newest, &scope).await.map_err(|e| {
        log::error!("store error: {e}");
        crate::messages_unread(&e)
    })?;
    let messages: Vec<&message::Header> = entries.iter().rev().map(|entry| &entry.header).collect();
    Ok(pages::page_mail(call, &state.station.config.mail_charset(), &messages))
}

async fn handle_wp(State(state): State<HttpState>) -> Result<Html, StatusCode> {
    let mut records = state.users.wp.all_records().await.map_err(|e| {
        log::error!("store error: {e}");
        crate::users_unread(&e)
    })?;
    records.sort_by_key(|a| a.callsign);
    Ok(pages::page_wp(&state.station.my_id, &state.station.config.mail_charset(), &records))
}

async fn handle_profiles(
    _auth: SysopAuth,
    State(state): State<HttpState>,
) -> Result<Html, StatusCode> {
    let call = &state.station.my_id;
    let mut all_profiles = state.users.profiles.all_profiles().await.map_err(|e| {
        log::error!("store error: {e}");
        crate::users_unread(&e)
    })?;
    all_profiles.sort_by_key(|a| a.call);
    Ok(pages::page_profiles(call, &state.station.config.mail_charset(), &all_profiles))
}

async fn handle_aprs(State(state): State<HttpState>) -> Result<Html, StatusCode> {
    let call = &state.station.my_id;
    let Some(ref aprs) = state.aprs else {
        return Ok(aprs_not_enabled(call));
    };

    let stations = aprs.stations().await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(pages::page_aprs_overview(call, &stations[..stations.len().min(200)]))
}

fn unix_seconds(now: jiff::Timestamp) -> u64 {
    u64::try_from(now.as_second()).unwrap_or(0)
}

/// The APRS page when there is no APRS service.
fn aprs_not_enabled(call: &urf::station::Id) -> Html {
    pages::page_aprs(call, &html! { p { "APRS is not enabled" } })
}

async fn handle_monitor(State(state): State<HttpState>) -> Html {
    let call = &state.station.my_id;
    pages::page_monitor(call, &state.station.monitor_log.recent(100))
}

// ---------------------------------------------------------------------------
// Chat routes
// ---------------------------------------------------------------------------

/// GET /chat/ -- topic list page.
async fn handle_chat_topics(State(state): State<HttpState>) -> Result<Html, StatusCode> {
    let (call, charset) = (&state.station.my_id, &state.station.config.mail_charset());
    let Some(ref chat) = state.chat else {
        return Ok(pages::page_chat_topics(call, charset, None));
    };

    let mut topics: BTreeMap<Topic, usize> = BTreeMap::new();
    for user in chat.users().await.map_err(|e| super::no_chatd(&e))? {
        *topics.entry(user.topic).or_default() += 1;
    }
    let topics: Vec<_> = topics.into_iter().collect();
    Ok(pages::page_chat_topics(call, charset, Some(&topics)))
}

fn topic_named(param: &str) -> Result<Topic, StatusCode> {
    percent::decode(param.as_bytes()).map(Topic::new).ok_or(StatusCode::BAD_REQUEST)
}

/// Query parameters for chat messages.
#[derive(Deserialize)]
struct ChatMessagesQuery {
    #[serde(default)]
    topic: String,
}

const MESSAGES_SHOWN: usize = 50;

/// GET /chat/messages?topic=NAME -- recent messages in a topic.
async fn handle_chat_messages(
    State(state): State<HttpState>,
    Query(params): Query<ChatMessagesQuery>,
) -> Result<Html, StatusCode> {
    let (call, charset) = (&state.station.my_id, &state.station.config.mail_charset());
    let topic = topic_named(&params.topic)?;

    let Some(ref chat) = state.chat else {
        return Ok(pages::page_chat_messages(call, charset, &topic, None));
    };

    let room = chatd_client::conference::Topic::Chat(topic.clone());
    let said = chat.history(&room).await.map_err(|e| super::no_chatd(&e))?;
    let shown = &said[said.len().saturating_sub(MESSAGES_SHOWN)..];
    Ok(pages::page_chat_messages(call, charset, &topic, Some(shown)))
}

#[derive(Deserialize)]
struct ChatSendForm {
    #[serde(default)]
    topic: String,
    #[serde(default)]
    text: String,
}

async fn handle_chat_send(
    auth: UserAuth,
    State(state): State<HttpState>,
    axum::Form(form): axum::Form<ChatSendForm>,
) -> Result<Response, StatusCode> {
    let text = form.text.trim().to_owned();
    let room = topic_named(&form.topic)?;
    if !text.is_empty()
        && let Some(chat) = &state.chat
    {
        let caller = urf::station::Id::from(auth.operator);
        let room = chatd_client::conference::Topic::Chat(room);
        chat.post(&caller, &room, text.as_str().into()).await.map_err(|e| super::no_chatd(&e))?;
    }
    let back = super::link("/chat/messages", &[("topic", &form.topic)]);
    Ok(axum::response::Redirect::to(&back).into_response())
}

async fn handle_streams(State(state): State<HttpState>) -> Result<Html, StatusCode> {
    let sessions = state.listed().await?;
    let call = &state.station.my_id;
    Ok(pages::page_streams(call, &sessions, state.clock.now()))
}

/// Export the APRS stations that have a position as text.
///
/// Each line holds the call, latitude, longitude, course, speed, altitude
/// and comment of one station, separated by `|`.  The course, speed and
/// altitude are always 0.
async fn handle_aprsdata_txt(State(state): State<HttpState>) -> Result<Response, StatusCode> {
    let Some(ref aprs) = state.aprs else {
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

/// Export the APRS stations that have a position in the format for AIS
/// data.
async fn handle_aisdata_txt(State(state): State<HttpState>) -> Result<Response, StatusCode> {
    let Some(ref aprs) = state.aprs else {
        return Ok(Response::builder()
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(axum::body::Body::from(""))
            .unwrap());
    };
    let stations = aprs.stations().await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let mut out = String::new();
    for (st, pos) in stations.iter().filter_map(|st| st.pos.map(|pos| (st, pos))) {
        // The fields are MMSI|name|lat|lon|course|speed|type|comment.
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

async fn handle_aprs_station(
    State(state): State<HttpState>,
    Path(station_call): Path<String>,
) -> Result<Html, StatusCode> {
    let call = &state.station.my_id;
    let Some(ref aprs) = state.aprs else {
        return Ok(aprs_not_enabled(call));
    };

    let station = aprs.station(&station_call).await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;

    Ok(match station {
        Some(st) => aprs_pages::page_aprs_station(&st, unix_seconds(state.clock.now()), call),
        None => aprs_station_not_found(call, &station_call),
    })
}

/// The APRS page shown for a station that has not been heard.
fn aprs_station_not_found(call: &urf::station::Id, station_call: &str) -> Html {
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
) -> Result<Html, StatusCode> {
    let call = &state.station.my_id;
    let Some(ref aprs) = state.aprs else {
        return Ok(aprs_not_enabled(call));
    };

    let filter = params.filter;
    let stations = aprs.stations().await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let now = unix_seconds(state.clock.now());
    let here = state.station.config.station.position;
    let in_grid = |st: &&Station| match (&filter, st.pos) {
        (Some(grid), Some(pos)) => {
            aprsd_client::geo::to_maidenhead(pos.lat, pos.lon).is_some_and(|g| g.starts_with(grid))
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
) -> Result<Html, StatusCode> {
    let call = &state.station.my_id;
    let Some(ref aprs) = state.aprs else {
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
    let users: Vec<serde_json::Value> = state
        .listed()
        .await?
        .iter()
        .map(|session| {
            serde_json::json!({
                "call": session.caller.to_string(),
                "protocol": session.protocol.to_string(),
                "service": session.service,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "users": users })))
}

/// `/api/mheard` — returns the MHEARD table across all ports.
async fn handle_api_mheard(
    State(state): State<HttpState>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let all_entries: Vec<serde_json::Value> = heard(&state).await?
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

/// Static files from `HTML` beside the config file, or the 404 page.
fn static_files(state: &HttpState) -> ServeDir<SetStatus<axum::routing::MethodRouter>> {
    ServeDir::new(state.station.config.storage.html())
        .not_found_service(get(handle_404).with_state(state.clone()))
}

async fn handle_404(State(state): State<HttpState>) -> Response {
    let call = &state.station.my_id;
    (StatusCode::NOT_FOUND, pages::page_404(call)).into_response()
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    use urf::station::testing::id;
    use urf::stationd::heard::List;
    use urf::stationd::testing::heard::{entry, list_of};
    use userd_client::auth::Role;

    use crate::test_util::state_for;

    /// Send a GET request to the router and return (status, body).
    ///
    /// The `CancellationToken` is held for the duration of the request so
    /// that the station's background tasks remain alive.
    async fn get(path: &str) -> (StatusCode, String) {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (status, body, _) = get_from(&app_for(&ts), path).await;
        (status, body)
    }

    fn app_for(ts: &testkit::messagesd::TestStation) -> Router {
        app_with(state_for(ts))
    }

    fn app_with(state: HttpState) -> Router {
        build_router(state, std::sync::Arc::new(super::metrics::Metrics::new()))
    }

    #[tokio::test]
    async fn mail_is_shown_in_the_character_set_of_the_configuration() {
        let mut config = urf_config::testing::config_with_bbs();
        let mail = config.services.as_mut().and_then(|services| services.bbs.as_mut()).unwrap();
        mail.charset = "koi8-r".parse().unwrap();
        let (ts, _cancel) = testkit::messagesd::spawn_station_with_config(config);
        let mut new = message::testing::new_message(
            message::Type::Bulletin,
            "N7LEM",
            "ALL",
            "",
            message::testing::NOW,
        );
        new.subject = b"\xF0\xD2\xC9\xD7\xC5\xD4".into();
        ts.store.messages.create_message(new, "").unwrap();
        let (status, body, _) = get_from(&app_for(&ts), "/mail").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("<td>Привет</td>"), "{body}");
    }

    #[tokio::test]
    async fn uptime_is_elapsed_time_at_the_http_clock() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let mut state = state_for(&ts);
        state.station.started_at = jiff::Timestamp::constant(1_699_999_940, 0);
        assert_eq!(state.uptime(state.clock.now()), std::time::Duration::from_secs(60));
        state.station.started_at = jiff::Timestamp::constant(1_700_000_001, 0);
        assert_eq!(state.uptime(state.clock.now()), std::time::Duration::ZERO);
    }

    #[tokio::test]
    async fn mail_admin_creates_a_profile_and_the_white_pages_take_what_it_says() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let operator = urf::station::testing::who("N7LEM");
        ts.users.auth.set_password(&operator, "secret").await.unwrap();
        ts.users.auth.grant(&operator, userd_client::auth::Role::Sysop).await.unwrap();
        let req = Request::builder()
            .method("POST")
            .uri("/mail-admin/user/W1AW")
            .header("authorization", "Basic TjdMRU06c2VjcmV0")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(axum::body::Body::from("name=Hiram&homebbs=&qth=&zip=&page_len=20&ssh_keys="))
            .unwrap();
        assert_eq!(app_for(&ts).oneshot(req).await.unwrap().status(), StatusCode::OK);
        assert_eq!(
            ts.users
                .profiles
                .get(&urf::station::testing::who("W1AW"))
                .await
                .unwrap()
                .unwrap()
                .created,
            jiff::Timestamp::constant(1_700_000_000, 0)
        );
        let w1aw = urf::station::testing::who("W1AW");
        let expected = userd_client::wp::Record {
            name: "Hiram".into(),
            wp_type: userd_client::wp::Type::User,
            changed: true,
            seen_count: 1,
            last_modified: Some(jiff::Timestamp::constant(1_700_000_000, 0)),
            last_seen: Some(jiff::Timestamp::constant(1_700_000_000, 0)),
            ..userd_client::wp::Record::new(w1aw)
        };
        assert_eq!(ts.users.wp.lookup(&w1aw).await.unwrap(), Some(expected));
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
    async fn a_line_posted_from_the_web_is_said_in_chatd_and_shown_with_its_topic() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let directory = tempfile::tempdir().unwrap();
        let config = chatd::test_util::config(directory.path(), "chat {\n}\n");
        let clock = urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0));
        let served = chatd::test_util::served(&config, None, &clock);
        let operator = urf::station::testing::who("W1AW");
        ts.users.auth.set_password(&operator, "secret").await.unwrap();
        let state = HttpState { chat: Some(served.client), ..state_for(&ts) };
        let app = build_router(state, std::sync::Arc::new(super::metrics::Metrics::new()));

        let post = Request::builder()
            .method("POST")
            .uri("/chat/send")
            .header("authorization", "Basic VzFBVzpzZWNyZXQ=")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(axum::body::Body::from("topic=DX&text=hello"))
            .unwrap();
        assert_eq!(app.clone().oneshot(post).await.unwrap().status(), StatusCode::SEE_OTHER);
        let (status, body, _) = get_from(&app, "/chat/messages?topic=DX").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("<tr><td>22:13 W1AW: hello</td></tr>"), "{body}");
        let (status, body, _) = get_from(&app, "/chat/").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("1 users in 1 topics"), "{body}");
    }

    #[tokio::test]
    async fn the_page_of_a_topic_that_is_not_utf_8_is_reached_and_posted_to_by_its_octets() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let directory = tempfile::tempdir().unwrap();
        let config = chatd::test_util::config(directory.path(), "chat {\n}\n");
        let clock = urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0));
        let served = chatd::test_util::served(&config, None, &clock);
        let french = chatd_client::conference::Topic::Chat(Topic::new(b"Fran\xE7ais"));
        let kz2x = "KZ2X".parse::<urf::station::Id>().unwrap();
        served.client.post(&kz2x, &french, b"Tr\xE8s bien".into()).await.unwrap();
        let operator = urf::station::testing::who("W1AW");
        ts.users.auth.set_password(&operator, "secret").await.unwrap();
        let state = HttpState { chat: Some(served.client.clone()), ..state_for(&ts) };
        let app = build_router(state, std::sync::Arc::new(super::metrics::Metrics::new()));

        let post = Request::builder()
            .method("POST")
            .uri("/chat/send")
            .header("authorization", "Basic VzFBVzpzZWNyZXQ=")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(axum::body::Body::from("topic=Fran%25E7ais&text=%C3%A0+toi"))
            .unwrap();
        let answer = app.clone().oneshot(post).await.unwrap();
        let page = "/chat/messages?topic=Fran%25E7ais";
        assert_eq!(answer.headers()[header::LOCATION], page);
        let (status, body, _) = get_from(&app, page).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            body.contains(
                "<tr><td>22:13 KZ2X: Très bien</td></tr><tr><td>22:13 W1AW: à toi</td></tr>"
            ),
            "{body}"
        );
        let said = served.client.history(&french).await.unwrap();
        let chatd_client::conference::Event::Said { text, .. } = &said[1].event else {
            panic!("a line: {said:?}")
        };
        assert_eq!(text, "à toi");
        assert_eq!(get_from(&app, "/chat/messages?topic=%25").await.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn the_chat_pages_are_unavailable_while_chatd_does_not_answer() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let nowhere = urf::dial::Address::Unix("/nonexistent/chatd.sock".into());
        let chat = Some(chatd_client::conference::Conferences::at(&nowhere));
        let state = HttpState { chat, ..state_for(&ts) };
        let app = build_router(state, std::sync::Arc::new(super::metrics::Metrics::new()));
        for path in ["/chat/", "/chat/messages?topic=DX"] {
            assert_eq!(get_from(&app, path).await.0, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        }
    }

    #[tokio::test]
    async fn a_page_is_unavailable_while_the_service_it_needs_does_not_answer() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let nowhere = urf::dial::Address::Unix("/nonexistent/service.sock".into());
        let messagesd = messagesd_client::Client::at(&nowhere);
        let app = app_with(HttpState { messagesd, ..state_for(&ts) });
        assert_eq!(get_from(&app, "/mail").await.0, StatusCode::SERVICE_UNAVAILABLE);
        for path in ["/", "/users", "/mheard", "/wp"] {
            assert_eq!(get_from(&app, path).await.0, StatusCode::OK, "{path} without messagesd");
        }

        let users = userd_client::Client::at(&nowhere);
        let sessions = userd_client::sessions::Sessions::at(&nowhere);
        let app = app_with(HttpState { users, sessions, ..state_for(&ts) });
        for path in ["/", "/users", "/streams", "/stats", "/wp"] {
            let status = get_from(&app, path).await.0;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path} without userd");
        }
        for path in ["/profiles", "/mail-admin/users"] {
            let status = get_as_sysop(&app, path).await.0;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path} without userd");
        }
        for path in ["/mail", "/mheard"] {
            assert_eq!(get_from(&app, path).await.0, StatusCode::OK, "{path} without userd");
        }
    }

    const SYSOP: &str = "Basic TjdMRU06c2VjcmV0";

    async fn add_sysop(ts: &testkit::messagesd::TestStation) {
        let operator = urf::station::testing::who("N7LEM");
        ts.users.auth.set_password(&operator, "secret").await.unwrap();
        ts.users.auth.grant(&operator, userd_client::auth::Role::Sysop).await.unwrap();
    }

    async fn get_as_sysop(app: &Router, path: &str) -> (StatusCode, String) {
        let request = Request::builder()
            .uri(path)
            .header("authorization", SYSOP)
            .body(axum::body::Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn the_profiles_are_shown_to_the_sysop_and_anyone_else_is_asked_to_log_in() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        add_sysop(&ts).await;
        let w1aw = urf::station::testing::who("W1AW");
        ts.users.profiles.change(&w1aw, &userd_client::profile::Change::default()).await.unwrap();
        let app = app_for(&ts);

        for path in ["/profiles", "/mail-admin/users"] {
            let request = Request::builder().uri(path).body(axum::body::Body::empty()).unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
            let challenge = response.headers().get(header::WWW_AUTHENTICATE).unwrap();
            assert_eq!(challenge, "Basic realm=\"stationd config\"", "{path}");
            let body = response.into_body().collect().await.unwrap().to_bytes();
            assert!(!String::from_utf8_lossy(&body).contains("W1AW"), "{path}: {body:?}");
        }

        let (status, body) = get_as_sysop(&app, "/profiles").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("W1AW"), "{body}");
    }

    #[tokio::test]
    async fn a_users_page_is_unavailable_when_userd_does_not_answer_within_five_seconds() {
        use urf::telemetry::testing::{keep_warnings, warnings_about};
        keep_warnings();
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let sysop = urf::station::testing::who("N7LEM");
        let withheld: [(&str, &'static [&'static str], &str); 2] = [
            ("G4KLX", &["Describe"], "G4KLX cannot be checked: userd did not answer within 5s"),
            ("VK2DOT", &["SshKeys"], "VK2DOT cannot be checked: userd did not answer within 5s"),
        ];
        for (user, withheld, warning) in withheld {
            let (users, mut asked) = userd::test_util::client_withholding(withheld);
            users.auth.set_password(&sysop, "secret").await.unwrap();
            users.auth.grant(&sysop, userd_client::auth::Role::Sysop).await.unwrap();
            let app = app_with(HttpState { users, ..state_for(&ts) });
            let reaches_userd = async {
                while asked.recv().await.expect("userd is asked") != withheld[0] {}
                tokio::time::pause();
            };
            let path = format!("/mail-admin/user/{user}");
            let start = tokio::time::Instant::now();
            let ((status, _), ()) = tokio::join!(get_as_sysop(&app, &path), reaches_userd);
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{user}");
            assert_eq!(start.elapsed().as_secs(), 5, "{user}");
            assert_eq!(warnings_about(user), [warning]);
            tokio::time::resume();
        }
    }

    async fn answer_to_sysop(
        app: &Router,
        path: &str,
        site: &str,
        form: String,
    ) -> (StatusCode, String) {
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header("authorization", SYSOP)
            .header("sec-fetch-site", site)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(axum::body::Body::from(form))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    async fn post_as_sysop(app: &Router, path: &str, site: &str, form: &str) -> StatusCode {
        answer_to_sysop(app, path, site, form.to_owned()).await.0
    }

    #[tokio::test]
    async fn a_sysops_form_sent_by_another_site_changes_nothing() {
        const FORM: &str = "name=Hiram&homebbs=&qth=&zip=&page_len=20&sysop=on";
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        add_sysop(&ts).await;
        let app = app_for(&ts);
        let operator = urf::station::testing::who("W1AW");

        let status = post_as_sysop(&app, "/mail-admin/user/W1AW", "cross-site", FORM).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(ts.users.profiles.get(&operator).await.unwrap(), None);
        assert!(!ts.users.auth.describe(&operator).await.unwrap().is_sysop());

        let status = post_as_sysop(&app, "/mail-admin/user/W1AW", "same-origin", FORM).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ts.users.profiles.get(&operator).await.unwrap().unwrap().name, "Hiram");
        assert!(ts.users.auth.describe(&operator).await.unwrap().is_sysop());
    }

    #[tokio::test]
    async fn the_sysop_gives_a_first_password_to_a_callsign_that_has_no_profile() {
        const FORM: &str = "name=&homebbs=&qth=&zip=&page_len=20&password=hunter2";
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        add_sysop(&ts).await;
        let app = app_for(&ts);
        let vk2dot = urf::station::testing::who("VK2DOT");

        let (status, page) = get_as_sysop(&app, "/mail-admin/user/VK2DOT").await;
        assert_eq!(status, StatusCode::OK);
        for field in [
            r#"<form method="post" action="/mail-admin/user/VK2DOT">"#,
            r#"<input type="text" name="name" value="">"#,
            r#"<input type="password" name="password">"#,
        ] {
            assert!(page.contains(field), "{field} in {page}");
        }
        assert_eq!(ts.users.profiles.get(&vk2dot).await.unwrap(), None, "the page makes no user");

        let status = post_as_sysop(&app, "/mail-admin/user/VK2DOT", "same-origin", FORM).await;
        assert_eq!(status, StatusCode::OK);
        let login = ts.users.auth.log_in("WebMail", &vk2dot, "hunter2").await.unwrap();
        assert!(login.is_ok(), "VK2DOT logs in with the password the sysop gave");
    }

    async fn saved_when_userd_withholds(
        withheld: &'static [&'static str],
    ) -> (StatusCode, String, Vec<String>) {
        const FORM: &str =
            "name=Hiram&homebbs=&qth=&zip=&page_len=20&sysop=1&password=hunter2&key_only=1";
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (users, mut asked) = userd::test_util::client_withholding(withheld);
        let ts = testkit::messagesd::TestStation { users, ..ts };
        add_sysop(&ts).await;
        let app = app_for(&ts);
        let start = tokio::time::Instant::now();
        let reaches_userd = async {
            while asked.recv().await.expect("userd is asked") != withheld[0] {}
            tokio::time::pause();
        };
        let path = "/mail-admin/user/W1AW";
        let (answer, ()) = tokio::join!(
            answer_to_sysop(&app, path, "same-origin", FORM.to_owned()),
            reaches_userd
        );
        assert_eq!(start.elapsed().as_secs(), 30);
        let (status, page) = answer;
        let asked_after = std::iter::from_fn(|| asked.try_recv().ok()).collect();
        (status, page, asked_after)
    }

    #[tokio::test]
    async fn a_users_form_stops_at_the_write_userd_does_not_answer_and_says_what_it_changed() {
        let (status, page, asked_after) = saved_when_userd_withholds(&["SetFlags"]).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        for shown in [
            "<div class=\"err\">Disabled and Key only: userd did not answer; the change may \
             still be made. Check before trying again.</div>",
            "<p>Changed before that: Profile and Expert, Sysop, Traffic handler, Password.</p>",
            "<p><a href=\"/mail-admin/user/W1AW\">Back to W1AW</a></p>",
        ] {
            assert!(page.contains(shown), "{shown} in {page}");
        }
        assert_eq!(asked_after, Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_users_form_whose_first_write_userd_does_not_answer_says_that_it_changed_nothing() {
        let (status, page, asked_after) = saved_when_userd_withholds(&["Change"]).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        for shown in [
            "<div class=\"err\">Profile and Expert: userd did not answer; the change may \
             still be made. Check before trying again.</div>",
            "<p>Nothing was changed before that.</p>",
        ] {
            assert!(page.contains(shown), "{shown} in {page}");
        }
        assert_eq!(asked_after, Vec::<String>::new());
    }

    #[tokio::test]
    async fn the_list_of_users_opens_the_page_of_the_callsign_the_sysop_types() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        add_sysop(&ts).await;
        let app = app_for(&ts);

        let (status, page) = get_as_sysop(&app, "/mail-admin/users").await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains(r#"<form method="get" action="/mail-admin/user">"#), "{page}");
        assert!(page.contains(r#"<input type="text" name="call" required>"#), "{page}");

        let request = Request::builder()
            .uri("/mail-admin/user?call=vk2dot")
            .header("authorization", SYSOP)
            .body(axum::body::Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[header::LOCATION], "/mail-admin/user/VK2DOT");
    }

    #[tokio::test]
    async fn text_that_is_not_a_callsign_opens_no_users_page() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        add_sysop(&ts).await;
        let app = app_for(&ts);
        for path in [
            "/mail-admin/user/not%20a%20call",
            "/mail-admin/user?call=not+a+call",
            "/mail-admin/user?call=",
        ] {
            assert_eq!(get_as_sysop(&app, path).await.0, StatusCode::BAD_REQUEST, "{path}");
        }
    }

    #[tokio::test]
    async fn a_home_bbs_that_is_not_one_is_refused_and_stays_in_the_form() {
        const PATH: &str = "/mail-admin/user/K1ABC";
        const HOMED: &str = "name=Ann&homebbs=W1AW&qth=Newington&zip=06111&page_len=24";
        const MISTYPED: &str = "name=Percy&homebbs=W1+AW&qth=Hartford&zip=06117&page_len=30\
                                &password=hunter2&traffic_handler=1&expert=1&key_only=1\
                                &ssh_keys=ssh-ed25519+AAAAC3+k1abc";
        const CLEARED: &str = "name=Ann&homebbs=&qth=Newington&zip=06111&page_len=24";
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        add_sysop(&ts).await;
        let app = app_for(&ts);
        let k1abc = urf::station::testing::who("K1ABC");
        assert_eq!(post_as_sysop(&app, PATH, "same-origin", HOMED).await, StatusCode::OK);
        let homed = ts.users.profiles.get(&k1abc).await.unwrap().unwrap();
        assert_eq!(homed.homebbs, urf_mail::message::At::new("W1AW"));

        let (status, page) = answer_to_sysop(&app, PATH, "same-origin", MISTYPED.to_owned()).await;

        assert_eq!(status, StatusCode::OK);
        for shown in [
            r#"<div class="err">Not saved: &quot;W1 AW&quot; is not a BBS</div>"#,
            r#"<input type="text" name="name" value="Percy">"#,
            r#"<input type="text" name="homebbs" value="W1 AW">"#,
            r#"<input type="text" name="qth" value="Hartford">"#,
            r#"<input type="text" name="zip" value="06117">"#,
            r#"<input type="number" name="page_len" value="30">"#,
            r#"<input type="checkbox" name="sysop" value="1">"#,
            r#"<input type="checkbox" name="traffic_handler" value="1" checked>"#,
            r#"<input type="checkbox" name="expert" value="1" checked>"#,
            r#"<input type="checkbox" name="disabled" value="1">"#,
            r#"<input type="checkbox" name="key_only" value="1" checked>"#,
            r#"cols="72">ssh-ed25519 AAAAC3 k1abc</textarea>"#,
            r#"<input type="password" name="password">"#,
        ] {
            assert!(page.contains(shown), "{shown} in {page}");
        }
        assert_eq!(ts.users.profiles.get(&k1abc).await.unwrap(), Some(homed));
        assert_eq!(
            ts.users.auth.describe(&k1abc).await.unwrap().roles,
            userd_client::auth::Roles::default()
        );
        assert_eq!(ts.users.auth.ssh_keys(&k1abc).await.unwrap(), "");

        assert_eq!(post_as_sysop(&app, PATH, "same-origin", CLEARED).await, StatusCode::OK);
        assert_eq!(ts.users.profiles.get(&k1abc).await.unwrap().unwrap().homebbs, None);
    }

    #[tokio::test]
    async fn a_profile_that_is_not_utf_8_is_shown_to_the_sysop_and_what_the_form_sends_is_kept() {
        const PATH: &str = "/mail-admin/user/K1ABC";
        const FORM: &str = "name=Ren%C3%A9&homebbs=&qth=K%C3%B6ln&zip=%C3%A48&page_len=20";
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        add_sysop(&ts).await;
        let app = app_for(&ts);
        let k1abc = urf::station::testing::who("K1ABC");
        let said = userd_client::profile::Change {
            name: Some(b"Ren\xE9".into()),
            qth: Some(b"M\xFCnchen".into()),
            zip: Some(b"\xFC8".into()),
            ..Default::default()
        };
        ts.users.profiles.change(&k1abc, &said).await.unwrap();

        let (_, page) = get_as_sysop(&app, PATH).await;
        for shown in [
            r#"<input type="text" name="name" value="René">"#,
            r#"<input type="text" name="qth" value="München">"#,
            r#"<input type="text" name="zip" value="ü8">"#,
        ] {
            assert!(page.contains(shown), "{shown} in {page}");
        }

        assert_eq!(post_as_sysop(&app, PATH, "same-origin", FORM).await, StatusCode::OK);
        let kept = ts.users.profiles.get(&k1abc).await.unwrap().unwrap();
        assert_eq!((kept.name, kept.qth, kept.zip), ("René".into(), "Köln".into(), "ä8".into()));
    }

    #[tokio::test]
    async fn the_expert_box_a_sysop_ticks_is_kept_until_it_is_cleared() {
        const TICKED: &str = "name=Hiram&homebbs=&qth=&zip=&page_len=20&expert=1";
        const CLEARED: &str = "name=Hiram&homebbs=&qth=&zip=&page_len=20";
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        add_sysop(&ts).await;
        let app = app_for(&ts);
        let operator = urf::station::testing::who("W1AW");
        for (form, expert) in [(TICKED, true), (CLEARED, false)] {
            let status = post_as_sysop(&app, "/mail-admin/user/W1AW", "same-origin", form).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                ts.users.profiles.get(&operator).await.unwrap().unwrap().expert,
                expert,
                "{form}"
            );
        }
    }

    #[tokio::test]
    async fn a_role_the_sysop_ticks_is_held_until_its_box_is_cleared() {
        const FORM: &str = "name=Hiram&homebbs=&qth=&zip=&page_len=20";
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        add_sysop(&ts).await;
        let app = app_for(&ts);
        let operator = urf::station::testing::who("W1AW");
        for (ticked, held) in [
            ("&traffic_handler=1", vec![Role::TrafficHandler]),
            ("&traffic_handler=1&sysop=1", vec![Role::Sysop, Role::TrafficHandler]),
            ("&sysop=1", vec![Role::Sysop]),
            ("", vec![]),
        ] {
            let form = format!("{FORM}{ticked}");
            let status = post_as_sysop(&app, "/mail-admin/user/W1AW", "same-origin", &form).await;
            assert_eq!(status, StatusCode::OK);
            let roles = ts.users.auth.describe(&operator).await.unwrap().roles;
            assert_eq!(roles, held.into_iter().collect(), "{ticked}");
        }
    }

    #[tokio::test]
    async fn every_part_of_the_site_that_changes_something_refuses_another_sites_form() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        add_sysop(&ts).await;
        let app = app_for(&ts);
        for path in ["/chat/send", "/mail-admin/next", "/config/editor", "/webmail/login"] {
            let status = post_as_sysop(&app, path, "cross-site", "").await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        }
    }

    const SAVED: &str = "station { id \"N7LEM\"; sockets \"/run/urf\" }\n";

    fn station_kept_in(dir: &std::path::Path) -> testkit::messagesd::TestStation {
        let mut config = urf_config::testing::config_with_bbs();
        config.storage.config_file_path = Some(dir.join("station.kdl"));
        testkit::messagesd::spawn_station_with_config(config).0
    }

    async fn save_as_sysop(
        app: &Router,
        path: &str,
        field: &str,
        text: &str,
    ) -> (StatusCode, String) {
        let form =
            form_urlencoded::Serializer::new(String::new()).append_pair(field, text).finish();
        answer_to_sysop(app, path, "same-origin", form).await
    }

    fn allow(path: &std::path::Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[tokio::test]
    async fn the_sysop_is_shown_the_configuration_file_as_it_is_on_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let ts = station_kept_in(dir.path());
        add_sysop(&ts).await;
        let file = dir.path().join("station.kdl");
        std::fs::write(&file, "station {\n    id \"N7LEM\" // <K1ABC>\n}\n").unwrap();

        let (status, page) = get_as_sysop(&app_for(&ts), "/config/file").await;

        assert_eq!(status, StatusCode::OK);
        let (_, shown) = page.split_once("<h2>").unwrap();
        assert_eq!(
            shown,
            format!(
                "Configuration File</h2><p>File: <code>{}</code></p>\
                 <p>To change the configuration, edit this file as root and restart the \
                 station.</p><pre>station {{\n    id &quot;N7LEM&quot; // &lt;K1ABC&gt;\n}}\n</pre>\
                 </body></html>",
                file.display()
            )
        );
    }

    #[tokio::test]
    async fn a_configuration_file_that_cannot_be_read_is_said_to_be_so() {
        let dir = tempfile::tempdir().unwrap();
        let ts = station_kept_in(dir.path());
        add_sysop(&ts).await;

        let (status, page) = get_as_sysop(&app_for(&ts), "/config/file").await;

        assert_eq!(status, StatusCode::OK);
        let why = "<div class=\"err\">The file cannot be read: \
                   No such file or directory (os error 2)</div>";
        assert!(page.contains(why), "{page}");
    }

    #[tokio::test]
    async fn the_configuration_file_is_shown_to_nobody_who_has_not_logged_in() {
        let dir = tempfile::tempdir().unwrap();
        let ts = station_kept_in(dir.path());
        std::fs::write(dir.path().join("station.kdl"), "station { id \"N7LEM\" }\n").unwrap();

        let (status, page, _) = get_from(&app_for(&ts), "/config/file").await;

        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(!page.contains("station {"), "{page}");
    }

    #[tokio::test]
    async fn the_configuration_file_cannot_be_posted() {
        let dir = tempfile::tempdir().unwrap();
        let ts = station_kept_in(dir.path());
        add_sysop(&ts).await;
        let file = dir.path().join("station.kdl");
        std::fs::write(&file, "station { id \"N7LEM\" }\n").unwrap();

        let form = "content=station+%7B+id+%22W1AW%22+%7D";
        let status = post_as_sysop(&app_for(&ts), "/config/file", "same-origin", form).await;

        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "station { id \"N7LEM\" }\n");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn a_saved_configuration_replaces_the_file_and_keeps_its_mode() {
        let dir = tempfile::tempdir().unwrap();
        let ts = station_kept_in(dir.path());
        add_sysop(&ts).await;
        let file = dir.path().join("station.kdl");
        std::fs::write(&file, "station { id \"W1AW\" }\n").unwrap();
        allow(&file, 0o640);
        let mut before = std::fs::File::open(&file).unwrap();

        let (status, page) = save_as_sysop(&app_for(&ts), "/config/editor", "content", SAVED).await;

        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("Configuration saved successfully."), "{page}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), SAVED);
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o7777, 0o640);
        let mut old = String::new();
        before.read_to_string(&mut old).unwrap();
        assert_eq!(old, "station { id \"W1AW\" }\n", "the old file is not written to");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "nothing is left beside it");
    }

    #[tokio::test]
    async fn a_configuration_that_does_not_parse_is_not_saved_and_stays_in_the_form() {
        let dir = tempfile::tempdir().unwrap();
        let ts = station_kept_in(dir.path());
        add_sysop(&ts).await;
        let file = dir.path().join("station.kdl");
        std::fs::write(&file, SAVED).unwrap();

        let (status, page) =
            save_as_sysop(&app_for(&ts), "/config/editor", "content", "station {").await;

        assert_eq!(status, StatusCode::OK);
        let why = "<div class=\"err\">Not saved: line 1: KDL parse error: \
                   No closing '}' for child block</div>";
        assert!(page.contains(why), "{page}");
        assert!(page.contains("cols=\"100\">station {</textarea>"), "{page}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), SAVED);
    }

    #[tokio::test]
    async fn a_save_that_can_make_no_file_leaves_the_old_one_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let ts = station_kept_in(dir.path());
        add_sysop(&ts).await;
        let app = app_for(&ts);
        let config = dir.path().join("station.kdl");
        std::fs::write(&config, "station { id \"W1AW\" }\n").unwrap();
        allow(dir.path(), 0o555);

        let edited = save_as_sysop(&app, "/config/editor", "content", SAVED).await;
        allow(dir.path(), 0o755);

        let (status, page) = edited;
        assert_eq!(status, StatusCode::OK);
        let why = "<div class=\"err\">Error writing config: Permission denied (os error 13)";
        assert!(page.contains(why), "{page}");
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "station { id \"W1AW\" }\n");
    }

    #[tokio::test]
    async fn a_configuration_whose_file_is_gone_is_saved_in_a_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let ts = station_kept_in(dir.path());
        add_sysop(&ts).await;

        let (status, page) = save_as_sysop(&app_for(&ts), "/config/editor", "content", SAVED).await;

        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("Configuration saved successfully."), "{page}");
        let file = dir.path().join("station.kdl");
        assert_eq!(std::fs::read_to_string(file).unwrap(), SAVED);
    }

    #[tokio::test]
    async fn mail_administration_has_no_page_for_a_welcome_message() {
        let dir = tempfile::tempdir().unwrap();
        let ts = station_kept_in(dir.path());
        add_sysop(&ts).await;
        let app = app_for(&ts);

        let (status, index) = get_as_sysop(&app, "/mail-admin/").await;
        assert_eq!(status, StatusCode::OK);
        assert!(!index.contains("/mail-admin/welcome"), "{index}");
        assert_eq!(get_as_sysop(&app, "/mail-admin/welcome").await.0, StatusCode::NOT_FOUND);
        let saved = save_as_sysop(&app, "/mail-admin/welcome", "welcome", "Good day").await;
        assert_eq!(saved.0, StatusCode::NOT_FOUND);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn the_public_mail_page_lists_bulletins_and_no_personal_message() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let created = jiff::Timestamp::constant(1_700_000_000, 0);
        let new = |kind, from, to, subject| {
            urf_mail::message::testing::new_message(kind, from, to, subject, created)
        };
        let messages = &ts.store.messages;
        let bulletin = new(message::Type::Bulletin, "K1ABC", "ALL", "Field Day");
        messages.create_message(bulletin, "Bring a generator.").unwrap();
        let personal = new(message::Type::Personal, "W1AW", "VK2DOT", "Between us");
        messages.create_message(personal, "Tell nobody.").unwrap();

        let (status, body, _) = get_from(&app_for(&ts), "/mail").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("<td>Field Day</td>"), "{body}");
        for private in ["Between us", "W1AW", "VK2DOT"] {
            assert!(!body.contains(private), "{private} in {body}");
        }
    }

    #[tokio::test]
    async fn get_index_ok() {
        let (status, body) = get("/").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("N7LEM"), "index should contain node call");
    }

    #[tokio::test]
    async fn packetd_pages_are_absent() {
        // webd has no pages for packetd's ports, nodes, routes and
        // links.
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
    async fn the_heard_list_that_stationd_has_is_shown_as_a_page_and_as_json() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let digipeated = Entry { count: 3, digis: vec![id("RELAY")], ..entry("W1AW", "vhf1") };
        let mheard = list_of(vec![digipeated, entry("KZ2X-7", "vhf0")]);
        let clock = urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_003_725, 0));
        let app = app_with(HttpState { mheard, clock, ..state_for(&ts) });

        let (status, body, _) = get_from(&app, "/mheard").await;
        assert_eq!(status, StatusCode::OK);
        let (_, table) = body.split_once("<h2>").unwrap();
        let (table, _) = table.split_once("</table>").unwrap();
        assert_eq!(
            table,
            "MHeard (2)</h2><table><tr><th>Call</th><th>Port</th><th>Last Heard</th>\
             <th>Packets</th><th>Mode</th><th>Via</th><th>Frequency</th><th>Locator</th></tr>\
             <tr><td>W1AW</td><td>vhf1</td><td>01:02:05</td><td>3</td><td>.</td>\
             <td>RELAY</td><td></td><td></td></tr>\
             <tr><td>KZ2X-7</td><td>vhf0</td><td>01:02:05</td><td>1</td><td>.</td>\
             <td>direct</td><td></td><td></td></tr>"
        );

        let (status, body, _) = get_from(&app, "/api/mheard").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({ "mheard": [
                {
                    "call": "W1AW", "port": "vhf1", "count": 3,
                    "last_heard": "2023-11-14T22:13:20Z", "mode": ".", "digis": ["RELAY"],
                    "frequency": null, "locator": null,
                },
                {
                    "call": "KZ2X-7", "port": "vhf0", "count": 1,
                    "last_heard": "2023-11-14T22:13:20Z", "mode": ".", "digis": [],
                    "frequency": null, "locator": null,
                },
            ] })
        );
    }

    #[tokio::test]
    async fn a_heard_list_that_stationd_does_not_give_is_an_error_and_not_an_empty_list() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let nowhere = urf::dial::Address::Unix("/nonexistent/heard.sock".into());
        let app = app_with(HttpState { mheard: List::at(&nowhere), ..state_for(&ts) });
        for path in ["/mheard", "/api/mheard"] {
            let status = get_from(&app, path).await.0;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        }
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
    async fn the_sysop_is_shown_the_logs_in_the_stations_storage_and_no_other_file_there() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ubbnode.log"), "KZ2X-7 by AX.25: Node\n").unwrap();
        std::fs::write(dir.path().join("ssh_host_key"), "a private key").unwrap();
        let mut config = urf_config::testing::config();
        config.storage.dir = dir.path().to_path_buf();
        let (ts, _cancel) = testkit::messagesd::spawn_station_with_config(config);
        add_sysop(&ts).await;
        let app = app_for(&ts);

        let (_, page) = get_as_sysop(&app, "/logs").await;
        let listed: Vec<&str> = page
            .split("href=\"/logs/")
            .skip(1)
            .map(|link| link.split_once('"').unwrap().0)
            .collect();
        assert_eq!(listed, ["ubbnode.log"], "{page}");
        let (_, page) = get_as_sysop(&app, "/logs/ubbnode.log").await;
        assert!(page.contains("<pre>KZ2X-7 by AX.25: Node\n</pre>"), "{page}");
        let (_, page) = get_as_sysop(&app, "/logs/ssh_host_key").await;
        assert!(page.contains("<p>Log file 'ssh_host_key' not found.</p>"), "{page}");
        assert!(!page.contains("a private key"), "{page}");
    }

    #[tokio::test]
    async fn a_file_under_html_is_served_and_nothing_above_it_is() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("HTML")).unwrap();
        std::fs::write(dir.path().join("HTML/hello.txt"), "hello").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "no").unwrap();
        let mut config = urf_config::testing::config();
        config.storage.config_file_path = Some(dir.path().join("station.kdl"));
        let (ts, _cancel) = testkit::messagesd::spawn_station_with_config(config);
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
    async fn metrics_reports_uptime_at_the_http_clock_in_seconds() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let mut state = state_for(&ts);
        state.station.started_at = jiff::Timestamp::constant(1_699_999_939, 750_000_000);
        let app = build_router(state, std::sync::Arc::new(super::metrics::Metrics::new()));
        let (status, body, _) = get_from(&app, "/metrics").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            "# HELP stationd_uptime_seconds Station uptime in seconds.\n\
             # TYPE stationd_uptime_seconds gauge\n\
             stationd_uptime_seconds 60.25\n\
             # HELP stationd_sessions Number of active sessions.\n\
             # TYPE stationd_sessions gauge\n\
             stationd_sessions 0\n\
             # EOF\n"
        );
    }
}
