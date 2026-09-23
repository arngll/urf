// SPDX-License-Identifier: MIT

//! Axum route handlers for the mail admin interface.
//!
//! All routes require HTTP Basic auth (sysop password).

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use maud::{Markup, html};
use serde::Deserialize;

use crate::core::services::forward::ForwardError;
use crate::identity;
use crate::mail::engine::Partner;
use crate::store::StoreError;

use crate::apps::http::HttpState;
use crate::types::{message, station};

use crate::apps::http::auth::SysopAuth;

use super::pages;

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("store: {0}")]
    Store(#[from] StoreError),
    #[error("{0}")]
    Forward(#[from] ForwardError),
    #[error("{0}")]
    Identity(#[from] identity::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{what} not found")]
    NotFound { what: String, back: &'static str },
}

impl Error {
    fn not_found(what: impl std::fmt::Display, back: &'static str) -> Self {
        Self::NotFound { what: what.to_string(), back }
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        match &self {
            Self::NotFound { what, back } => (
                StatusCode::NOT_FOUND,
                html! {
                    h2 { (what) " not found" }
                    a href=(back) { "Back" }
                },
            )
                .into_response(),
            Self::Store(_) | Self::Forward(_) | Self::Identity(_) | Self::Io(_) => {
                log::error!("mail admin: {self}");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}

type Page = Result<Markup, Error>;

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
        .and_then(|s| s.bbs.as_ref())
        .and_then(|mail| {
            mail.address.iter().find_map(|a| match a {
                Address::Ax25 { id, .. } => Some(id.to_string()),
                _ => None,
            })
        })
        .unwrap_or_else(|| state.station.my_id.to_string())
}

/// Build the mail admin sub-router. Mounted at `/mail-admin`.
pub(crate) fn mail_admin_router(state: HttpState) -> Router {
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
        .route("/fwd/{call}", get(handle_fwd_detail))
        .route("/wp", get(handle_wp_list))
        .route("/wp/{call}", get(handle_wp_detail))
        .route("/hk", get(handle_housekeeping))
        .route("/welcome", get(handle_welcome).post(handle_welcome_save))
        .route("/next", axum::routing::post(handle_next_save))
        .with_state(state)
}

async fn handle_index(_auth: SysopAuth, State(state): State<HttpState>) -> Page {
    let msg_count = state.stores.messages.message_count()?;
    let user_count = state.stores.profiles.profile_count()?;
    let next_id = state.stores.messages.next_id()?;
    Ok(pages::page_index(&bbs_id(&state), msg_count, user_count, next_id))
}

async fn partners(state: &HttpState) -> Result<Vec<(station::Id, Partner)>, Error> {
    let mut partners = match &state.services.forward {
        Some(fwd) => fwd.partners().await?,
        None => Vec::new(),
    };
    partners.sort_by_key(|(id, _)| id.to_string());
    Ok(partners)
}

async fn handle_status(_auth: SysopAuth, State(state): State<HttpState>) -> Page {
    let partners = partners(&state).await?;
    let fwd_queues: Vec<(station::Id, usize)> =
        partners.iter().map(|(id, partner)| (id.clone(), partner.queued)).collect();
    let msg_count = state.stores.messages.message_count()?;
    Ok(pages::page_status(&bbs_id(&state), msg_count, partners.len(), &fwd_queues))
}

fn mail_data_dir(state: &HttpState) -> &std::path::Path {
    state.station.config.mail().map_or(std::path::Path::new(""), |m| m.data_dir.as_path())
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
) -> Page {
    let page_num = params.page.max(1);
    let filter = params.filter;
    let all = state.stores.messages.all_headers()?;
    let page_size = 50usize;
    let wanted = filter.to_uppercase();
    let filtered: Vec<_> = all
        .iter()
        .rev()
        .filter(|h| {
            wanted.is_empty()
                || h.from.to_uppercase().contains(&wanted)
                || h.to.to_uppercase().contains(&wanted)
                || h.bid.to_uppercase().contains(&wanted)
                || h.subject.to_uppercase().contains(&wanted)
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
    Ok(pages::page_msg_list(&bbs_id(&state), &entries, total, page_num, page_size, &filter))
}

fn header(state: &HttpState, msg_id: message::Id) -> Result<message::Header, Error> {
    state
        .stores
        .messages
        .get_header(msg_id)?
        .ok_or_else(|| Error::not_found(format!("Message {msg_id}"), "/mail-admin/msgs"))
}

fn msg_detail(state: &HttpState, msg_id: message::Id) -> Result<pages::MsgDetail, Error> {
    let header = header(state, msg_id)?;
    let body = state.stores.messages.read_body(msg_id)?;
    Ok(pages::MsgDetail {
        id: header.id.into(),
        msg_type: format!("{}", header.msg_type),
        status: format!("{}", header.status()),
        from: header.from,
        to: header.to,
        at: header.at,
        bid: header.bid,
        subject: header.subject,
        size: header.body_length,
        created: format_datetime(header.created),
        body,
        attachments: header
            .attachments
            .iter()
            .enumerate()
            .map(|(i, a)| (i, a.name.clone(), a.size))
            .collect(),
    })
}

async fn handle_msg_detail(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(msg_id): Path<message::Id>,
) -> Page {
    Ok(pages::page_msg_detail(&bbs_id(&state), &msg_detail(&state, msg_id)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Kill,
    Hold,
    Unhold,
}

#[derive(Deserialize)]
struct MsgActionForm {
    action: Action,
}

async fn handle_msg_action(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(msg_id): Path<message::Id>,
    axum::Form(form): axum::Form<MsgActionForm>,
) -> Page {
    match form.action {
        Action::Kill => state.stores.messages.kill_message(msg_id)?,
        Action::Hold => state.stores.messages.hold_message(msg_id)?,
        Action::Unhold => state.stores.messages.unhold_message(msg_id)?,
    }
    Ok(pages::page_msg_detail(&bbs_id(&state), &msg_detail(&state, msg_id)?))
}

/// Download message as text file.
async fn handle_msg_download(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(msg_id): Path<message::Id>,
) -> Result<Response, Error> {
    let header = header(&state, msg_id)?;
    let body = state.stores.messages.read_body(msg_id)?;
    let text = format!(
        "From: {}\nTo: {}\nSubject: {}\nDate: {}\nType: {}\nStatus: {}\n\n{}",
        header.from,
        header.to,
        header.subject,
        format_datetime(header.created),
        header.msg_type,
        header.status(),
        body,
    );
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"SavedMsg{msg_id:05}.txt\""),
        )
        .body(axum::body::Body::from(text))
        .unwrap())
}

/// Download attachment.
async fn handle_msg_attachment(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path((msg_id, idx)): Path<(message::Id, usize)>,
) -> Result<Response, Error> {
    let header = header(&state, msg_id)?;
    let Some(attachment) = header.attachments.get(idx) else {
        return Err(Error::not_found(
            format!("Attachment {idx} of message {msg_id}"),
            "/mail-admin/msgs",
        ));
    };
    let data = state.stores.messages.read_attachment(msg_id, idx)?;
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", attachment.name),
        )
        .body(axum::body::Body::from(data))
        .unwrap())
}

async fn handle_user_list(_auth: SysopAuth, State(state): State<HttpState>) -> Page {
    let profiles = state.stores.profiles.all_profiles()?;
    let mut users: Vec<pages::UserListEntry> = profiles
        .into_iter()
        .map(|p| pages::UserListEntry {
            call: p.call.to_string(),
            name: p.name,
            homebbs: p.homebbs,
            last_connected: date_or_never(p.last_connected),
        })
        .collect();
    users.sort_by(|a, b| a.call.cmp(&b.call));
    Ok(pages::page_user_list(&bbs_id(&state), &users))
}

async fn handle_user_detail(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(operator): Path<station::Callsign>,
) -> Page {
    let sysop = state.auth.is_sysop(&operator);
    let flags = state.auth.flags(&operator);
    let p = state
        .stores
        .profiles
        .get(&operator)?
        .ok_or_else(|| Error::not_found(format!("User {operator}"), "/mail-admin/users"))?;
    let user = pages::UserDetail {
        call: p.call.to_string(),
        name: p.name,
        homebbs: p.homebbs,
        qth: p.qth,
        zip: p.zip,
        page_len: p.page_len,
        is_sysop: sysop,
        is_expert: p.expert,
        last_connected: date_or_never(p.last_connected),
        last_listed: p.last_listed,
        disabled: flags.contains(identity::Flags::DISABLED),
        key_only: flags.contains(identity::Flags::KEY_ONLY),
        ssh_keys: state.auth.ssh_keys(&operator),
    };
    Ok(pages::page_user_detail(&bbs_id(&state), &user))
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
    expert: Option<String>,
    #[serde(default)]
    disabled: Option<String>,
    #[serde(default)]
    key_only: Option<String>,
    #[serde(default)]
    ssh_keys: String,
}

async fn handle_user_save(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(operator): Path<station::Callsign>,
    axum::Form(form): axum::Form<UserSaveForm>,
) -> Page {
    let now = jiff::Timestamp::now();
    let mut p = state.stores.profiles.get_or_create(&operator, now)?;
    p.name = form.name;
    p.homebbs = form.homebbs;
    p.qth = form.qth;
    p.zip = form.zip;
    p.page_len = form.page_len;
    p.last_listed = form.last_listed;
    p.expert = form.expert.is_some();
    state.stores.profiles.put(p)?;
    if form.sysop.is_some() {
        state.auth.grant(&operator, identity::Role::Sysop)?;
    } else {
        state.auth.revoke(&operator, identity::Role::Sysop)?;
    }
    if !form.password.is_empty() {
        state.auth.set_password(&operator, &form.password).await?;
    }
    let mut flags = identity::Flags::empty();
    flags.set(identity::Flags::DISABLED, form.disabled.is_some());
    flags.set(identity::Flags::KEY_ONLY, form.key_only.is_some());
    state.auth.set_flags(&operator, flags)?;
    state.auth.set_ssh_keys(&operator, form.ssh_keys.trim())?;
    Ok(pages::page_saved("User profile", &bbs_id(&state)))
}

async fn handle_fwd_list(_auth: SysopAuth, State(state): State<HttpState>) -> Page {
    let partners: Vec<pages::FwdPartnerEntry> = partners(&state)
        .await?
        .into_iter()
        .map(|(id, partner)| pages::FwdPartnerEntry {
            id: id.to_string(),
            queue_len: partner.queued,
            interval: partner.config.fwd_interval,
            enabled: partner.config.enabled,
        })
        .collect();
    Ok(pages::page_fwd_list(&bbs_id(&state), &partners))
}

async fn handle_fwd_detail(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(remote): Path<station::Id>,
) -> Page {
    let partner = match &state.services.forward {
        Some(fwd) => fwd.partner(&remote).await?,
        None => None,
    };
    let Some(Partner { config: cfg, queued }) = partner else {
        return Err(Error::not_found(format!("Forward remote {remote}"), "/mail-admin/fwd"));
    };
    let detail = pages::FwdPartnerDetail {
        id: remote.to_string(),
        to_calls: cfg.to_calls.join(","),
        at_calls: cfg.at_calls.join(","),
        ha_patterns: cfg.ha_patterns.join(","),
        fwd_interval: cfg.fwd_interval,
        max_block_size: cfg.max_fbb_block_size,
        allow_b1: cfg.allow_b1,
        reverse: cfg.reverse_flag,
        personal_only: cfg.personal_only,
        connect_script: cfg.connect_script.join("\n"),
        queue_len: queued,
    };
    Ok(pages::page_fwd_detail(&bbs_id(&state), &detail))
}

async fn handle_wp_list(_auth: SysopAuth, State(state): State<HttpState>) -> Page {
    let all_records = state.stores.wp.all_records()?;
    let mut records: Vec<pages::WpListEntry> = all_records
        .into_iter()
        .map(|r| pages::WpListEntry {
            call: r.callsign.into(),
            wp_type: format!("{:?}", r.wp_type),
            homebbs: r.first_homebbs,
            name: r.name,
            qth: r.first_qth,
            seen_count: r.seen_count,
        })
        .collect();
    records.sort_by(|a, b| a.call.cmp(&b.call));
    Ok(pages::page_wp_list(&bbs_id(&state), &records))
}

async fn handle_wp_detail(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(call): Path<String>,
) -> Page {
    let r = station::Callsign::of(&call)
        .ok()
        .map(|call| state.stores.wp.lookup(&call))
        .transpose()?
        .flatten()
        .ok_or_else(|| Error::not_found(format!("WP record {call}"), "/mail-admin/wp"))?;
    let wp = pages::WpDetail {
        call: r.callsign.into(),
        wp_type: format!("{:?}", r.wp_type),
        first_homebbs: r.first_homebbs,
        second_homebbs: r.second_homebbs,
        name: r.name,
        first_qth: r.first_qth,
        second_qth: r.second_qth,
        first_zip: r.first_zip,
        second_zip: r.second_zip,
        seen_count: r.seen_count,
        last_modified: date_or_never(r.last_modified),
        last_seen: date_or_never(r.last_seen),
    };
    Ok(pages::page_wp_detail(&bbs_id(&state), &wp))
}

async fn handle_housekeeping(_auth: SysopAuth, State(state): State<HttpState>) -> Markup {
    let bbs_id = bbs_id(&state);
    if let Some(m) = state.station.config.mail() {
        let view = pages::HkConfig {
            personal_read: u64::from(m.personal_lifetime_days),
            personal_unread: u64::from(m.personal_lifetime_days),
            personal_fwd: u64::from(m.personal_lifetime_days),
            personal_not_fwd: u64::from(m.personal_lifetime_days),
            bulletin_fwd: u64::from(m.bulletin_lifetime_days),
            bulletin_not_fwd: u64::from(m.bulletin_lifetime_days),
            traffic_delivered: u64::from(m.traffic_lifetime_days),
            traffic_fwd: u64::from(m.traffic_lifetime_days),
            traffic_unfwd: u64::from(m.traffic_lifetime_days),
            bid_lifetime: u64::from(m.bid_lifetime_days),
            maint_interval: m.maint.as_ref().map(|maint| maint.interval),
        };
        pages::page_housekeeping(&bbs_id, &view)
    } else {
        html! {
            h2 { "Mail subsystem is not configured" }
            a href="/mail-admin/" { "Back" }
        }
    }
}

/// Welcome message editor.
///
/// Reads/writes `WelcomeMsg.txt` in the mail data directory.
async fn handle_welcome(_auth: SysopAuth, State(state): State<HttpState>) -> Page {
    let welcome_path = mail_data_dir(&state).join("WelcomeMsg.txt");
    let welcome = match tokio::fs::read_to_string(&welcome_path).await {
        Ok(welcome) => welcome,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    Ok(pages::page_welcome(&bbs_id(&state), &welcome))
}

#[derive(Deserialize)]
struct WelcomeSaveForm {
    welcome: String,
}

async fn handle_welcome_save(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    axum::Form(form): axum::Form<WelcomeSaveForm>,
) -> Page {
    let welcome_path = mail_data_dir(&state).join("WelcomeMsg.txt");
    tokio::fs::write(&welcome_path, form.welcome.as_bytes()).await?;
    Ok(pages::page_saved("Welcome message", &bbs_id(&state)))
}

#[derive(Deserialize)]
struct NextForm {
    next: u32,
}

async fn handle_next_save(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    axum::Form(form): axum::Form<NextForm>,
) -> Page {
    match state.stores.messages.set_next_id(message::Id(form.next)) {
        Ok(()) => Ok(pages::page_saved("Next message number", &bbs_id(&state))),
        Err(StoreError::NextIdTaken { wanted, max }) => Ok(pages::page_refused(
            &bbs_id(&state),
            &format!("{wanted} is not above the last message number, {max}"),
        )),
        Err(e) => Err(e.into()),
    }
}

/// Format a `Timestamp` into a human-readable date string.
fn format_datetime(dt: jiff::Timestamp) -> String {
    dt.to_zoned(jiff::tz::TimeZone::UTC).strftime("%Y-%m-%d %H:%M").to_string()
}

fn date_or_never(at: Option<jiff::Timestamp>) -> String {
    at.map_or_else(|| "(never)".to_owned(), format_datetime)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moment_is_a_date_or_never() {
        assert_eq!(date_or_never(None), "(never)");
        assert_eq!(
            date_or_never(Some(jiff::Timestamp::from_second(86400).unwrap())),
            "1970-01-02 00:00"
        );
        assert_eq!(
            date_or_never(Some(jiff::Timestamp::from_second(1_705_318_200).unwrap())),
            "2024-01-15 11:30"
        );
    }

    #[tokio::test]
    async fn what_is_not_found_is_a_404_page_with_a_way_back() {
        let response = Error::not_found("Message 7", "/mail-admin/msgs").into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(
            std::str::from_utf8(&body).unwrap(),
            "<h2>Message 7 not found</h2><a href=\"/mail-admin/msgs\">Back</a>"
        );
    }

    #[test]
    fn a_store_failure_is_a_500() {
        let failed = Error::Store(StoreError::Io(std::io::Error::other("disk full")));
        assert_eq!(failed.into_response().status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
