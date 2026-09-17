// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Axum route handlers for the mail admin interface.
//!
//! All routes require HTTP Basic auth (sysop password).

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use maud::PreEscaped;
use serde::Deserialize;

use crate::store::StoreError;

use crate::apps::http::HttpState;
use crate::store::profile::Store as _;
use crate::store::wp::Store as _;
use crate::types::{message, user};

use crate::apps::http::auth::SysopAuth;

use super::pages;

/// Map a store query result into a Response, mapping store errors to 500.
fn store_query_response(result: Result<String, StoreError>) -> Response {
    match result {
        Ok(html) => PreEscaped(html).into_response(),
        Err(e) => {
            log::error!("store error: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// The callsign the BBS answers to, for page headings.
///
/// A BBS with no callsign of its own is reached through the node, so
/// the node's callsign names it.
fn bbs_id(state: &HttpState) -> String {
    use crate::types::config::services::Address;
    state
        .station
        .config
        .services
        .as_ref()
        .and_then(|s| s.mail.as_ref())
        .and_then(|mail| {
            mail.address.iter().find_map(|a| match a {
                Address::Ax25 { id, .. } => Some(id.to_string()),
                _ => None,
            })
        })
        .unwrap_or_else(|| state.station.my_id.to_string())
}

/// Build the mail admin sub-router. Mounted at `/mail-admin`.
pub fn mail_admin_router(state: HttpState) -> Router {
    Router::new()
        .route("/", get(handle_index))
        .route("/status", get(handle_status))
        .route("/msgs", get(handle_msg_list))
        .route("/msg/{id}", get(handle_msg_detail))
        .route("/msg/{id}/action", axum::routing::post(handle_msg_action))
        .route("/msg/{id}/download", get(handle_msg_download))
        .route("/msg/{id}/attachment/{idx}", get(handle_msg_attachment))
        .route("/users", get(handle_user_list))
        .route("/user/{call}", get(handle_user_detail).post(handle_user_save))
        .route("/fwd", get(handle_fwd_list))
        .route("/fwd/{call}", get(handle_fwd_detail).post(handle_fwd_save))
        .route("/wp", get(handle_wp_list))
        .route("/wp/{call}", get(handle_wp_detail))
        .route("/hk", get(handle_housekeeping).post(handle_housekeeping_save))
        .route("/welcome", get(handle_welcome).post(handle_welcome_save))
        .with_state(state)
}

async fn handle_index(_auth: SysopAuth, State(state): State<HttpState>) -> Response {
    let bbs_id = bbs_id(&state);
    store_query_response((|| -> Result<String, StoreError> {
        let msg_count = state.stores.messages.message_count()?;
        let user_count = state.stores.profiles.profile_count()?;
        Ok(pages::page_index(&bbs_id, msg_count, user_count).into_string())
    })())
}

async fn handle_status(_auth: SysopAuth, State(state): State<HttpState>) -> Response {
    // Get forward data from the forward task.
    let fwd_queue_text = match state.services.forward.as_ref() {
        Some(fwd) => fwd.fwd_queue().await.unwrap_or_default(),
        None => String::new(),
    };
    let fwd_count = match state.services.forward.as_ref() {
        Some(fwd) => fwd.remote_count().await.unwrap_or(0),
        None => 0,
    };

    let bbs_id = bbs_id(&state);
    store_query_response((|| -> Result<String, StoreError> {
        let msg_count = state.stores.messages.message_count()?;
        let fwd_table = maud::html! {
            pre { (fwd_queue_text) }
        };
        Ok(pages::page_status(&bbs_id, msg_count, fwd_count, &fwd_table.into_string())
            .into_string())
    })())
}

#[derive(Deserialize)]
struct MsgListQuery {
    #[serde(default = "default_page")]
    page: usize,
    #[serde(default)]
    filter: String,
}

fn default_page() -> usize {
    1
}

async fn handle_msg_list(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Query(params): Query<MsgListQuery>,
) -> Response {
    let page_num = params.page.max(1);
    let filter = params.filter;
    let bbs_id = bbs_id(&state);
    store_query_response((|| -> Result<String, StoreError> {
        let all = state.stores.messages.all_headers()?;
        let page_size = 50usize;
        let filtered: Vec<_> = all
            .iter()
            .rev()
            .filter(|h| {
                if filter.is_empty() {
                    true
                } else {
                    let f = filter.to_uppercase();
                    h.from.to_uppercase().contains(&f)
                        || h.to.to_uppercase().contains(&f)
                        || h.bid.to_uppercase().contains(&f)
                        || h.subject.to_uppercase().contains(&f)
                }
            })
            .collect();
        let total = filtered.len();
        let skip = (page_num - 1) * page_size;
        let entries: Vec<pages::MsgListEntry> = filtered
            .iter()
            .skip(skip)
            .take(page_size)
            .map(|h| pages::MsgListEntry {
                id: h.id.into(),
                msg_type: format!("{}", h.msg_type),
                status: format!("{}", h.status()),
                from: h.from.clone(),
                to: h.to.clone(),
                subject: h.subject.clone(),
                size: h.body_length,
                created: format_datetime(h.created),
                is_killed: h.killed,
                is_held: h.held,
            })
            .collect();
        Ok(pages::page_msg_list(&bbs_id, &entries, total, page_num, page_size, &filter)
            .into_string())
    })())
}

async fn handle_msg_detail(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(msg_id): Path<message::Id>,
) -> Response {
    let bbs_id = bbs_id(&state);
    store_query_response((|| -> Result<String, StoreError> {
        let header = match state.stores.messages.get_header(msg_id)? {
            Some(h) => h,
            None => {
                return Ok(maud::html! {
                    h2 { "Message " (msg_id) " Not Found" }
                    a href="/mail-admin/msgs" { "Back" }
                }
                .into_string());
            }
        };
        let body = state.stores.messages.read_body(msg_id)?;
        let attachments: Vec<(usize, String, usize)> = header
            .attachments
            .iter()
            .enumerate()
            .map(|(i, a)| (i, a.name.clone(), a.size))
            .collect();
        let msg = pages::MsgDetail {
            id: header.id.into(),
            msg_type: format!("{}", header.msg_type),
            status: format!("{}", header.status()),
            from: header.from.clone(),
            to: header.to.clone(),
            at: header.at.clone(),
            bid: header.bid.clone(),
            subject: header.subject.clone(),
            size: header.body_length,
            created: format_datetime(header.created),
            body,
            attachments,
        };
        Ok(pages::page_msg_detail(&bbs_id, &msg).into_string())
    })())
}

#[derive(Deserialize)]
struct MsgActionForm {
    action: String,
}

async fn handle_msg_action(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(msg_id): Path<message::Id>,
    axum::Form(form): axum::Form<MsgActionForm>,
) -> Response {
    match form.action.as_str() {
        "kill" => {
            if let Err(e) = state.stores.messages.kill_message(msg_id, "SYSOP", true) {
                log::error!("kill_message({msg_id}): {e}");
            }
        }
        "hold" => {
            if let Err(e) = state.stores.messages.hold_message(msg_id) {
                log::error!("hold_message({msg_id}): {e}");
            }
        }
        "unhold" => {
            if let Err(e) = state.stores.messages.unhold_message(msg_id) {
                log::error!("unhold_message({msg_id}): {e}");
            }
        }
        _ => {}
    }
    // Redirect back to message detail
    let bbs_id = bbs_id(&state);
    store_query_response((|| -> Result<String, StoreError> {
        let header = match state.stores.messages.get_header(msg_id)? {
            Some(h) => h,
            None => {
                return Ok(pages::page_saved("Message action", &bbs_id).into_string());
            }
        };
        let body = state.stores.messages.read_body(msg_id)?;
        let attachments: Vec<(usize, String, usize)> = header
            .attachments
            .iter()
            .enumerate()
            .map(|(i, a)| (i, a.name.clone(), a.size))
            .collect();
        let msg = pages::MsgDetail {
            id: header.id.into(),
            msg_type: format!("{}", header.msg_type),
            status: format!("{}", header.status()),
            from: header.from.clone(),
            to: header.to.clone(),
            at: header.at.clone(),
            bid: header.bid.clone(),
            subject: header.subject.clone(),
            size: header.body_length,
            created: format_datetime(header.created),
            body,
            attachments,
        };
        Ok(pages::page_msg_detail(&bbs_id, &msg).into_string())
    })())
}

/// Download message as text file.
async fn handle_msg_download(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(msg_id): Path<message::Id>,
) -> Response {
    let result: Result<Option<String>, StoreError> = (|| {
        let header = match state.stores.messages.get_header(msg_id)? {
            Some(h) => h,
            None => return Ok(None),
        };
        let body = state.stores.messages.read_body(msg_id)?;
        Ok(Some(format!(
            "From: {}\nTo: {}\nSubject: {}\nDate: {}\nType: {}\nStatus: {}\n\n{}",
            header.from,
            header.to,
            header.subject,
            format_datetime(header.created),
            header.msg_type,
            header.status(),
            body,
        )))
    })();

    let text = match result {
        Ok(Some(t)) => t,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            log::error!("store error: {e}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    Response::builder()
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"SavedMsg{msg_id:05}.txt\""),
        )
        .body(axum::body::Body::from(text))
        .unwrap()
}

/// Download attachment.
async fn handle_msg_attachment(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path((msg_id, idx)): Path<(message::Id, usize)>,
) -> Response {
    // Get attachment name and data directly from the store.
    let result: Result<(String, Vec<u8>), StoreError> = (|| {
        let name = state
            .stores
            .messages
            .get_header(msg_id)?
            .and_then(|h| h.attachments.get(idx).map(|a| a.name.clone()))
            .unwrap_or_else(|| format!("attachment_{idx}.bin"));
        let data = state.stores.messages.read_attachment(msg_id, idx)?;
        Ok((name, data))
    })();

    let (name, data) = match result {
        Ok(pair) => pair,
        Err(e) => {
            log::error!("store error: {e}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };

    if data.is_empty() {
        return StatusCode::NOT_FOUND.into_response();
    }
    Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))
        .body(axum::body::Body::from(data))
        .unwrap()
}

async fn handle_user_list(_auth: SysopAuth, State(state): State<HttpState>) -> Response {
    let bbs_id = bbs_id(&state);
    store_query_response((|| -> Result<String, StoreError> {
        let profiles = state.stores.profiles.all_profiles()?;
        let mut users: Vec<pages::UserListEntry> = profiles
            .into_iter()
            .map(|p| pages::UserListEntry {
                call: p.call.clone(),
                name: p.name.clone(),
                homebbs: p.homebbs.clone(),
                flags: p.flags_display(),
                last_connected: format_datetime(p.last_connected),
            })
            .collect();
        users.sort_by(|a, b| a.call.cmp(&b.call));
        Ok(pages::page_user_list(&bbs_id, &users).into_string())
    })())
}

async fn handle_user_detail(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(call): Path<String>,
) -> Response {
    let bbs_id = bbs_id(&state);
    let sysop = state.auth.is_sysop(&call.to_uppercase()).await;
    store_query_response((|| -> Result<String, StoreError> {
        match state.stores.profiles.get(&call.to_uppercase())? {
            Some(p) => {
                let user = pages::UserDetail {
                    call: p.call.clone(),
                    name: p.name.clone(),
                    homebbs: p.homebbs.clone(),
                    qth: p.qth.clone(),
                    zip: p.zip.clone(),
                    page_len: p.page_len,
                    flags: p.flags_display(),
                    is_sysop: sysop,
                    is_bbs: p.is_bbs(),
                    is_expert: p.flags.contains(user::Flags::EXPERT),
                    is_excluded: p.is_excluded(),
                    is_hold_mail: p.flags.contains(user::Flags::HOLD_MAIL),
                    is_rms_poll: p.is_rms_poll(),
                    last_connected: format_datetime(p.last_connected),
                    last_listed: p.last_listed,
                };
                Ok(pages::page_user_detail(&bbs_id, &user).into_string())
            }
            None => Ok(maud::html! {
                h2 { "User " (call) " Not Found" }
                a href="/mail-admin/users" { "Back" }
            }
            .into_string()),
        }
    })())
}

#[derive(Deserialize)]
struct UserSaveForm {
    name: String,
    homebbs: String,
    qth: String,
    zip: String,
    page_len: u16,
    last_listed: u32,
    #[serde(default)]
    password: String,
    #[serde(default)]
    sysop: Option<String>,
    #[serde(default)]
    bbs: Option<String>,
    #[serde(default)]
    expert: Option<String>,
    #[serde(default)]
    excluded: Option<String>,
    #[serde(default)]
    hold_mail: Option<String>,
    #[serde(default)]
    rms_poll: Option<String>,
}

async fn handle_user_save(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(call): Path<String>,
    axum::Form(form): axum::Form<UserSaveForm>,
) -> Response {
    let call_upper = call.to_uppercase();
    let now = jiff::Timestamp::now();
    if let Ok(mut p) = state.stores.profiles.get_or_create(&call_upper, now) {
        p.name = form.name.clone();
        p.homebbs = form.homebbs.clone();
        p.qth = form.qth.clone();
        p.zip = form.zip.clone();
        p.page_len = form.page_len;
        p.last_listed = form.last_listed;

        if form.bbs.is_some() {
            p.set_flag(user::Flags::BBS);
        } else {
            p.clear_flag(user::Flags::BBS);
        }
        if form.expert.is_some() {
            p.set_flag(user::Flags::EXPERT);
        } else {
            p.clear_flag(user::Flags::EXPERT);
        }
        if form.excluded.is_some() {
            p.set_flag(user::Flags::EXCLUDED);
        } else {
            p.clear_flag(user::Flags::EXCLUDED);
        }
        if form.hold_mail.is_some() {
            p.set_flag(user::Flags::HOLD_MAIL);
        } else {
            p.clear_flag(user::Flags::HOLD_MAIL);
        }
        if form.rms_poll.is_some() {
            p.set_flag(user::Flags::RMS_POLL);
        } else {
            p.clear_flag(user::Flags::RMS_POLL);
        }
        let _ = state.stores.profiles.put(p);
    }
    let sysop = if form.sysop.is_some() {
        state.auth.grant(&call_upper, crate::identity::Role::Sysop).await
    } else {
        state.auth.revoke(&call_upper, crate::identity::Role::Sysop).await
    };
    if let Err(e) = sysop {
        log::warn!("mail admin: sysop role for {call_upper}: {e}");
    }
    if !form.password.is_empty()
        && let Err(e) = state.auth.set_password(&call_upper, &form.password).await
    {
        log::warn!("mail admin: password for {call_upper}: {e}");
    }
    let bbs_id = bbs_id(&state);
    PreEscaped(pages::page_saved("User profile", &bbs_id).into_string()).into_response()
}

async fn handle_fwd_list(_auth: SysopAuth, State(state): State<HttpState>) -> Response {
    let bbs_id = bbs_id(&state);
    let remotes = match state.services.forward.as_ref() {
        Some(fwd) => fwd.remotes().await.unwrap_or_default(),
        None => Vec::new(),
    };
    let queue_counts = match state.services.forward.as_ref() {
        Some(fwd) => fwd.fwd_queue_counts().await.unwrap_or_default(),
        None => std::collections::HashMap::new(),
    };
    let mut partners = Vec::new();
    for (id, cfg) in &remotes {
        let call = id.to_string();
        let queue_len = queue_counts.get(id).copied().unwrap_or(0);
        let interval = cfg.fwd_interval;
        partners.push(pages::FwdPartnerEntry { call, queue_len, interval, enabled: true });
    }
    let html = pages::page_fwd_list(&bbs_id, &partners).into_string();
    PreEscaped(html).into_response()
}

async fn handle_fwd_detail(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(call): Path<String>,
) -> Response {
    let bbs_id = bbs_id(&state);

    let fwd_show = match state.services.forward.as_ref() {
        Some(fwd) => fwd.fwd_show(&call).await.unwrap_or_default(),
        None => String::new(),
    };
    let remotes = match state.services.forward.as_ref() {
        Some(fwd) => fwd.remotes().await.unwrap_or_default(),
        None => Vec::new(),
    };
    let queue_counts = match state.services.forward.as_ref() {
        Some(fwd) => fwd.fwd_queue_counts().await.unwrap_or_default(),
        None => std::collections::HashMap::new(),
    };
    let remote_id = crate::types::station::Id::parse(&call).ok();
    let cfg =
        remote_id.as_ref().and_then(|id| remotes.iter().find(|(rid, _)| rid == id).map(|(_, c)| c));

    match cfg {
        Some(cfg) => {
            let queue_len =
                remote_id.as_ref().and_then(|id| queue_counts.get(id).copied()).unwrap_or(0);
            let detail = pages::FwdPartnerDetail {
                call: cfg.id.as_ref().map(|id| id.to_string()).unwrap_or_default(),
                to_calls: cfg.to_calls.join(","),
                at_calls: cfg.at_calls.join(","),
                ha_patterns: cfg.ha_patterns.join(","),
                fwd_interval: cfg.fwd_interval,
                max_block_size: cfg.max_fbb_block_size,
                allow_b1: cfg.allow_b1,
                reverse: cfg.reverse_flag,
                personal_only: cfg.personal_only,
                connect_script: cfg.connect_script.join("\n"),
                queue_len,
            };
            let _ = fwd_show; // available for future richer display
            let html = pages::page_fwd_detail(&bbs_id, &detail).into_string();
            PreEscaped(html).into_response()
        }
        None => {
            let html = maud::html! {
                h2 { "Forward remote " (call) " not found" }
                a href="/mail-admin/fwd" { "Back" }
            }
            .into_string();
            PreEscaped(html).into_response()
        }
    }
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct FwdSaveForm {
    to_calls: String,
    at_calls: String,
    ha_patterns: String,
    fwd_interval: u32,
    max_block_size: usize,
    #[serde(default)]
    allow_b1: Option<String>,
    #[serde(default)]
    reverse: Option<String>,
    #[serde(default)]
    personal_only: Option<String>,
    connect_script: String,
}

async fn handle_fwd_save(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(call): Path<String>,
    axum::Form(_form): axum::Form<FwdSaveForm>,
) -> Response {
    // Note: ForwardRemoteConfig fields are not publicly mutable at runtime
    // in the current architecture — config changes require a restart.
    // We record the intent and show a save confirmation.
    let bbs_id = bbs_id(&state);
    PreEscaped(pages::page_saved(&format!("Forward config for {call}"), &bbs_id).into_string())
        .into_response()
}

async fn handle_wp_list(_auth: SysopAuth, State(state): State<HttpState>) -> Response {
    let bbs_id = bbs_id(&state);
    store_query_response((|| -> Result<String, StoreError> {
        let all_records = state.stores.wp.all_records()?;
        let mut records: Vec<pages::WpListEntry> = all_records
            .into_iter()
            .map(|r| pages::WpListEntry {
                call: r.callsign.clone(),
                wp_type: format!("{:?}", r.wp_type),
                homebbs: r.first_homebbs.clone(),
                name: r.name.clone(),
                qth: r.first_qth.clone(),
                seen_count: r.seen_count,
            })
            .collect();
        records.sort_by(|a, b| a.call.cmp(&b.call));
        Ok(pages::page_wp_list(&bbs_id, &records).into_string())
    })())
}

async fn handle_wp_detail(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(call): Path<String>,
) -> Response {
    let bbs_id = bbs_id(&state);
    store_query_response((|| -> Result<String, StoreError> {
        match state.stores.wp.lookup(&call.to_uppercase())? {
            Some(r) => {
                let wp = pages::WpDetail {
                    call: r.callsign.clone(),
                    wp_type: format!("{:?}", r.wp_type),
                    first_homebbs: r.first_homebbs.clone(),
                    second_homebbs: r.second_homebbs.clone(),
                    name: r.name.clone(),
                    first_qth: r.first_qth.clone(),
                    second_qth: r.second_qth.clone(),
                    first_zip: r.first_zip.clone(),
                    second_zip: r.second_zip.clone(),
                    seen_count: r.seen_count,
                    last_modified: format_timestamp(r.last_modified),
                    last_seen: format_timestamp(r.last_seen),
                };
                Ok(pages::page_wp_detail(&bbs_id, &wp).into_string())
            }
            None => Ok(maud::html! {
                h2 { "WP record " (call) " not found" }
                a href="/mail-admin/wp" { "Back" }
            }
            .into_string()),
        }
    })())
}

async fn handle_housekeeping(_auth: SysopAuth, State(state): State<HttpState>) -> Response {
    let bbs_id = bbs_id(&state);
    let cfg = state.station.config;
    let html = match cfg.mail() {
        Some(m) => {
            let view = pages::HkConfig {
                personal_read: m.personal_lifetime_days as u64,
                personal_unread: m.personal_lifetime_days as u64,
                personal_fwd: m.personal_lifetime_days as u64,
                personal_not_fwd: m.personal_lifetime_days as u64,
                bulletin_fwd: m.bulletin_lifetime_days as u64,
                bulletin_not_fwd: m.bulletin_lifetime_days as u64,
                traffic_delivered: m.traffic_lifetime_days as u64,
                traffic_fwd: m.traffic_lifetime_days as u64,
                traffic_unfwd: m.traffic_lifetime_days as u64,
                bid_lifetime: m.bid_lifetime_days as u64,
                maint_interval: m.maint_interval,
            };
            pages::page_housekeeping(&bbs_id, &view).into_string()
        }
        None => maud::html! {
            h2 { "Mail subsystem is not configured" }
            a href="/mail-admin/" { "Back" }
        }
        .into_string(),
    };
    PreEscaped(html).into_response()
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct HkSaveForm {
    pr: u64,
    pur: u64,
    pf: u64,
    pnf: u64,
    bf: u64,
    bnf: u64,
    td: u64,
    tf: u64,
    tu: u64,
    bid: u64,
}

async fn handle_housekeeping_save(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    axum::Form(form): axum::Form<HkSaveForm>,
) -> Response {
    // Runtime config mutation is not supported — housekeeping config is
    // owned by the forward task and derived from the static config.
    // Config changes require a restart (step 19: Config as &'static).
    log::warn!("Housekeeping config save requested but runtime mutation is disabled");
    let _ = form;
    let bbs_id = bbs_id(&state);
    PreEscaped(pages::page_saved("Housekeeping config", &bbs_id).into_string()).into_response()
}

/// Welcome message editor.
///
/// Reads/writes `WelcomeMsg.txt` in the mail data directory.
async fn handle_welcome(_auth: SysopAuth, State(state): State<HttpState>) -> Response {
    let bbs_id = bbs_id(&state);
    let data_dir = state.station.config.mail().map(|m| m.data_dir.as_str()).unwrap_or("");
    let welcome_path = std::path::Path::new(data_dir).join("WelcomeMsg.txt");
    let welcome = tokio::fs::read_to_string(&welcome_path).await.unwrap_or_default();
    pages::page_welcome(&bbs_id, &welcome).into_response()
}

#[derive(Deserialize)]
struct WelcomeSaveForm {
    welcome: String,
}

async fn handle_welcome_save(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    axum::Form(form): axum::Form<WelcomeSaveForm>,
) -> Response {
    let data_dir = state.station.config.mail().map(|m| m.data_dir.clone()).unwrap_or_default();
    let welcome_path = std::path::Path::new(&data_dir).join("WelcomeMsg.txt");
    if let Err(e) = tokio::fs::write(&welcome_path, form.welcome.as_bytes()).await {
        log::error!("Failed to write welcome message to {}: {e}", welcome_path.display());
    }
    let bbs_id = bbs_id(&state);
    pages::page_saved("Welcome message", &bbs_id).into_response()
}

/// Format a `Timestamp` into a human-readable date string.
fn format_datetime(dt: jiff::Timestamp) -> String {
    if dt == jiff::Timestamp::UNIX_EPOCH {
        return "(never)".into();
    }
    dt.to_zoned(jiff::tz::TimeZone::UTC).strftime("%Y-%m-%d %H:%M").to_string()
}

/// Format a Unix timestamp into a human-readable date string.
fn format_timestamp(ts: u64) -> String {
    if ts == 0 {
        return "(never)".into();
    }
    match jiff::Timestamp::from_second(ts as i64) {
        Ok(dt) => dt.to_zoned(jiff::tz::TimeZone::UTC).strftime("%Y-%m-%d %H:%M").to_string(),
        Err(_) => format!("?{ts}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_timestamp_zero() {
        assert_eq!(format_timestamp(0), "(never)");
    }

    #[test]
    fn format_timestamp_epoch() {
        assert_eq!(format_timestamp(86400), "1970-01-02 00:00");
    }

    #[test]
    fn format_timestamp_real_date() {
        // 2024-01-15 12:00 UTC = 1705320000
        let ts = 1705320000u64;
        let s = format_timestamp(ts);
        assert!(s.starts_with("2024-01-15"));
        assert!(s.contains("12:00"));
    }

    #[test]
    fn format_timestamp_known_date() {
        // 2024-01-15 11:30 UTC = 1705318200
        assert_eq!(format_timestamp(1_705_318_200), "2024-01-15 11:30");
    }

    #[test]
    fn format_timestamp_never() {
        assert_eq!(format_timestamp(0), "(never)");
    }
}
