// SPDX-License-Identifier: ISC

//! Axum route handlers for the mail admin interface.
//!
//! All routes require sysop authentication by HTTP Basic auth.

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;

use maud::{Html, html};
use serde::Deserialize;

use messagesd_client::Refusal;
use messagesd_client::forward::Partner;
use messagesd_client::message::Requester;
use userd_client::{Unanswered, WriteError, unless_answered};

use crate::HttpState;
use internet_utils::rfc822::decoded;
use urf::station;
use urf_config::ForwardRemoteConfig;
use urf_mail::message;
use userd_client::auth::{Flags, Role, Roles};
use userd_client::profile::{Change, Profile};

use crate::auth::SysopAuth;

use super::pages;

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("store: {0}")]
    Messages(messagesd_client::Error),
    #[error("store: {0}")]
    Users(#[from] userd_client::Error),
    #[error(transparent)]
    Unanswered(#[from] Unanswered),
    #[error("{what} not found")]
    NotFound { what: String, back: &'static str },
}

impl Error {
    fn not_found(what: impl std::fmt::Display, back: &'static str) -> Self {
        Self::NotFound { what: what.to_string(), back }
    }
}

impl From<messagesd_client::Error> for Error {
    fn from(error: messagesd_client::Error) -> Self {
        match error {
            messagesd_client::Error::Refused(Refusal::NotFound(id)) => {
                Self::not_found(format!("Message {id}"), "/mail-admin/msgs")
            }
            error => Self::Messages(error),
        }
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
            Self::Messages(e) => {
                log::error!("mail admin: {self}");
                crate::messages_unread(e).into_response()
            }
            Self::Users(e) => {
                log::error!("mail admin: {self}");
                crate::users_unread(e).into_response()
            }
            Self::Unanswered(Unanswered) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
    }
}

type Page = Result<Html, Error>;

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
        .route("/user", get(handle_user_open))
        .route("/user/{call}", get(handle_user_detail).post(handle_user_save))
        .route("/fwd", get(handle_fwd_list))
        .route("/fwd/{call}", get(handle_fwd_detail))
        .route("/wp", get(handle_wp_list))
        .route("/wp/{call}", get(handle_wp_detail))
        .route("/hk", get(handle_housekeeping))
        .route("/next", axum::routing::post(handle_next_save))
        .with_state(state)
}

async fn handle_index(_auth: SysopAuth, State(state): State<HttpState>) -> Page {
    let msg_count = state.messagesd.messages.message_count().await?;
    let user_count = state.users.profiles.profile_count().await?;
    let next_id = state.messagesd.messages.next_id().await?;
    Ok(pages::page_index(state.station.bbs_id(), msg_count, user_count, next_id))
}

async fn partners(state: &HttpState) -> Result<Vec<Partner>, Error> {
    let mut partners = state.forward.partners().await?;
    partners.sort_by_key(|partner| partner.id.to_string());
    Ok(partners)
}

fn configuration(state: &HttpState, partner: station::Id) -> Option<&ForwardRemoteConfig> {
    state.station.config.mail()?.forward_remotes.iter().find(|config| config.id == partner)
}

async fn handle_status(_auth: SysopAuth, State(state): State<HttpState>) -> Page {
    let partners = partners(&state).await?;
    let fwd_queues: Vec<(station::Id, usize)> =
        partners.iter().map(|partner| (partner.id, partner.queued)).collect();
    let msg_count = state.messagesd.messages.message_count().await?;
    Ok(pages::page_status(state.station.bbs_id(), msg_count, partners.len(), &fwd_queues))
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
    let page_size = 50usize;
    let skip = (page_num - 1).saturating_mul(page_size);
    let found = state.messagesd.messages.search(&filter, skip, page_size).await?;
    let entries: Vec<&message::Entry> = found.entries.iter().collect();
    Ok(pages::page_msg_list(
        state.station.bbs_id(),
        &state.station.config.mail_charset(),
        &entries,
        found.total,
        page_num,
        page_size,
        &filter,
    ))
}

async fn msg_detail(state: &HttpState, msg_id: message::Id, sysop: Requester) -> Page {
    let header = state.messagesd.messages.get_header(msg_id, sysop).await?;
    let names = state.messagesd.messages.places(msg_id).await?;
    let body = state.messagesd.messages.read_body(msg_id, sysop).await?;
    Ok(pages::page_msg_detail(
        state.station.bbs_id(),
        &state.station.config.mail_charset(),
        &names,
        &header,
        &body,
    ))
}

async fn handle_msg_detail(
    SysopAuth { operator, .. }: SysopAuth,
    State(state): State<HttpState>,
    Path(msg_id): Path<message::Id>,
) -> Page {
    let sysop = Requester::Sysop(operator);
    msg_detail(&state, msg_id, sysop).await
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
    SysopAuth { operator, .. }: SysopAuth,
    State(state): State<HttpState>,
    Path(msg_id): Path<message::Id>,
    axum::Form(form): axum::Form<MsgActionForm>,
) -> Page {
    let sysop = Requester::Sysop(operator);
    let messages = &state.messagesd.messages;
    let done = match form.action {
        Action::Kill => messages.kill_message(msg_id, sysop).await,
        Action::Hold => messages.hold_message(msg_id, sysop).await,
        Action::Unhold => messages.unhold_message(msg_id, sysop).await,
    };
    match done {
        Ok(()) | Err(messagesd_client::Error::Refused(Refusal::WrongState(_))) => {
            msg_detail(&state, msg_id, sysop).await
        }
        Err(e) => Err(e.into()),
    }
}

/// Download message as text file.
async fn handle_msg_download(
    SysopAuth { operator, .. }: SysopAuth,
    State(state): State<HttpState>,
    Path(msg_id): Path<message::Id>,
) -> Result<Response, Error> {
    let sysop = Requester::Sysop(operator);
    let header = state.messagesd.messages.get_header(msg_id, sysop).await?;
    let body = state.messagesd.messages.read_body(msg_id, sysop).await?;
    let charset = &state.station.config.mail_charset();
    let text = format!(
        "From: {}\nTo: {}\nSubject: {}\nDate: {}\nType: {}\nStatus: {}\n\n{}",
        decoded(&header.from.to_bstring(), charset),
        decoded(&header.dst.to_bstring(), charset),
        decoded(&header.subject, charset),
        urf::time::shown(header.created),
        header.msg_type,
        header.status(),
        decoded(&body, charset),
    );
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(
            header::CONTENT_DISPOSITION,
            crate::attachment_disposition(&format!("SavedMsg{msg_id:05}.txt")),
        )
        .body(axum::body::Body::from(text))
        .unwrap())
}

/// Download attachment.
async fn handle_msg_attachment(
    SysopAuth { operator, .. }: SysopAuth,
    State(state): State<HttpState>,
    Path((msg_id, idx)): Path<(message::Id, usize)>,
) -> Result<Response, Error> {
    let sysop = Requester::Sysop(operator);
    let header = state.messagesd.messages.get_header(msg_id, sysop).await?;
    let Some(attachment) = header.attachments.get(idx) else {
        return Err(Error::not_found(
            format!("Attachment {idx} of message {msg_id}"),
            "/mail-admin/msgs",
        ));
    };
    let data = state.messagesd.messages.read_attachment(msg_id, idx, sysop).await?;
    let name = decoded(&attachment.name, &state.station.config.mail_charset());
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_DISPOSITION, crate::attachment_disposition(&name))
        .body(axum::body::Body::from(data))
        .unwrap())
}

async fn handle_user_list(_auth: SysopAuth, State(state): State<HttpState>) -> Page {
    let profiles = state.users.profiles.all_profiles().await?;
    let mut users: Vec<pages::UserListEntry> = profiles
        .into_iter()
        .map(|p| pages::UserListEntry {
            call: p.call,
            name: p.name,
            homebbs: p.homebbs,
            hier: p.hier,
            last_connected: p.last_connected,
        })
        .collect();
    users.sort_by_key(|a| a.call);
    Ok(pages::page_user_list(state.station.bbs_id(), &state.station.config.mail_charset(), &users))
}

#[derive(Deserialize)]
struct UserQuery {
    call: station::Callsign,
}

async fn handle_user_open(_auth: SysopAuth, Query(user): Query<UserQuery>) -> Redirect {
    Redirect::to(&format!("/mail-admin/user/{}", user.call))
}

async fn handle_user_detail(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(operator): Path<station::Callsign>,
) -> Page {
    let auth = &state.users.auth;
    let asked = async { Ok((auth.describe(&operator).await?, auth.ssh_keys(&operator).await?)) };
    let (account, ssh_keys) = unless_answered(operator, asked).await?;
    let p = state
        .users
        .profiles
        .get(&operator)
        .await?
        .unwrap_or_else(|| Profile::new(&operator, state.clock.now()));
    let charset = &state.station.config.mail_charset();
    let user = pages::UserDetail {
        call: p.call,
        name: decoded(&p.name, charset).into_owned(),
        homebbs: decoded(p.homebbs.as_deref().unwrap_or_default(), charset).into_owned(),
        hier: decoded(p.hier.as_deref().unwrap_or_default(), charset).into_owned(),
        qth: decoded(&p.qth, charset).into_owned(),
        zip: decoded(&p.zip, charset).into_owned(),
        page_len: p.page_len,
        roles: account.roles,
        is_expert: p.expert,
        last_connected: p.last_connected,
        flags: account.flags,
        ssh_keys,
    };
    Ok(pages::page_user_detail(state.station.bbs_id(), &user, None))
}

#[derive(Deserialize)]
struct UserSaveForm {
    name: String,
    homebbs: String,
    hier: String,
    qth: String,
    zip: String,
    page_len: u16,
    #[serde(default)]
    password: String,
    #[serde(default)]
    sysop: Option<String>,
    #[serde(default)]
    traffic_handler: Option<String>,
    #[serde(default)]
    expert: Option<String>,
    #[serde(default)]
    disabled: Option<String>,
    #[serde(default)]
    key_only: Option<String>,
    #[serde(default)]
    ssh_keys: String,
}

impl UserSaveForm {
    fn roles(&self) -> Roles {
        let ticked = [(Role::Sysop, &self.sysop), (Role::TrafficHandler, &self.traffic_handler)];
        ticked.into_iter().filter(|(_, ticked)| ticked.is_some()).map(|(role, _)| role).collect()
    }

    fn flags(&self) -> Flags {
        let mut flags = Flags::empty();
        flags.set(Flags::DISABLED, self.disabled.is_some());
        flags.set(Flags::KEY_ONLY, self.key_only.is_some());
        flags
    }

    fn profile(&self) -> Result<Change, String> {
        let homebbs = message::blank_or::parse(&self.homebbs)
            .map_err(|_| format!("{:?} is not a BBS", self.homebbs))?;
        let hier = message::blank_or::parse(&self.hier)
            .map_err(|_| format!("{:?} is not a hierarchical address", self.hier))?;
        Ok(Change {
            name: Some(self.name.as_str().into()),
            homebbs: Some(homebbs),
            hier: Some(hier),
            qth: Some(self.qth.as_str().into()),
            zip: Some(self.zip.as_str().into()),
            page_len: Some(self.page_len),
            expert: Some(self.expert.is_some()),
        })
    }

    fn into_writes(self, profile: Change) -> Vec<UserWrite> {
        let (roles, flags) = (self.roles(), self.flags());
        let mut writes = vec![UserWrite::Profile(profile)];
        for role in [Role::Sysop, Role::TrafficHandler] {
            writes.push(if roles.contains(role) {
                UserWrite::Grant(role)
            } else {
                UserWrite::Revoke(role)
            });
        }
        if !self.password.is_empty() {
            writes.push(UserWrite::Password(self.password));
        }
        writes.push(UserWrite::Flags(flags));
        writes.push(UserWrite::SshKeys(self.ssh_keys.trim().to_owned()));
        writes
    }

    fn into_detail(
        self,
        call: station::Callsign,
        last_connected: Option<jiff::Timestamp>,
    ) -> pages::UserDetail {
        pages::UserDetail {
            call,
            roles: self.roles(),
            flags: self.flags(),
            is_expert: self.expert.is_some(),
            last_connected,
            name: self.name,
            homebbs: self.homebbs,
            hier: self.hier,
            qth: self.qth,
            zip: self.zip,
            page_len: self.page_len,
            ssh_keys: self.ssh_keys,
        }
    }
}

enum UserWrite {
    Profile(Change),
    Grant(Role),
    Revoke(Role),
    Password(String),
    Flags(Flags),
    SshKeys(String),
}

impl UserWrite {
    fn fields(&self) -> &'static str {
        match self {
            Self::Profile(_) => "Profile and Expert",
            Self::Grant(Role::Sysop) | Self::Revoke(Role::Sysop) => "Sysop",
            Self::Grant(Role::TrafficHandler) | Self::Revoke(Role::TrafficHandler) => {
                "Traffic handler"
            }
            Self::Password(_) => "Password",
            Self::Flags(_) => "Disabled and Key only",
            Self::SshKeys(_) => "SSH keys",
        }
    }

    async fn make(
        &self,
        users: &userd_client::Client,
        operator: &station::Callsign,
    ) -> Result<(), WriteError> {
        match self {
            Self::Profile(change) => users.profiles.change(operator, change).await,
            Self::Grant(role) => users.auth.grant(operator, *role).await,
            Self::Revoke(role) => users.auth.revoke(operator, *role).await,
            Self::Password(plain) => users.auth.set_password(operator, plain).await,
            Self::Flags(flags) => users.auth.set_flags(operator, *flags).await,
            Self::SshKeys(keys) => users.auth.set_ssh_keys(operator, keys).await,
        }
    }
}

async fn handle_user_save(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(operator): Path<station::Callsign>,
    axum::Form(form): axum::Form<UserSaveForm>,
) -> Result<Response, Error> {
    let change = match form.profile() {
        Ok(change) => change,
        Err(why) => {
            let profile = state.users.profiles.get(&operator).await?;
            let user = form.into_detail(operator, profile.and_then(|p| p.last_connected));
            let page = pages::page_user_detail(state.station.bbs_id(), &user, Some(&why));
            return Ok(page.into_response());
        }
    };
    let mut changed = Vec::new();
    for write in form.into_writes(change) {
        match write.make(&state.users, &operator).await {
            Ok(()) => changed.push(write.fields()),
            Err(unanswered @ WriteError::Unanswered) => {
                let fields = write.fields();
                log::warn!("mail admin: {operator}: {fields}: {unanswered}");
                let bbs_id = state.station.bbs_id();
                let page = pages::page_user_partly_saved(bbs_id, &operator, fields, &changed);
                return Ok((StatusCode::SERVICE_UNAVAILABLE, page).into_response());
            }
            Err(WriteError::Failed(e)) => return Err(e.into()),
        }
    }
    Ok(pages::page_saved("User profile", state.station.bbs_id()).into_response())
}

async fn handle_fwd_list(_auth: SysopAuth, State(state): State<HttpState>) -> Page {
    let partners: Vec<pages::FwdPartnerEntry> = partners(&state)
        .await?
        .into_iter()
        .map(|Partner { id, queued }| pages::FwdPartnerEntry {
            id,
            queue_len: queued,
            config: configuration(&state, id),
        })
        .collect();
    Ok(pages::page_fwd_list(state.station.bbs_id(), &partners))
}

async fn handle_fwd_detail(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(remote): Path<station::Id>,
) -> Page {
    let not_found = || Error::not_found(format!("Forward remote {remote}"), "/mail-admin/fwd");
    let Partner { id, queued } = state.forward.partner(&remote).await?.ok_or_else(not_found)?;
    let cfg = configuration(&state, id).ok_or_else(not_found)?;
    let charset = &state.station.config.mail_charset();
    let detail = pages::FwdPartnerDetail {
        id: remote,
        to_calls: cfg.to_calls.iter().map(|to| decoded(to, charset)).collect::<Vec<_>>().join(","),
        at_calls: cfg.at_calls.iter().map(ToString::to_string).collect::<Vec<_>>().join(","),
        ha_patterns: cfg.ha_patterns.join(","),
        fwd_interval: cfg.fwd_interval,
        max_block_size: cfg.max_fbb_block_size,
        protocol: cfg.protocol(),
        forwarding: cfg.forwarding,
        reverse: cfg.reverse.is_some(),
        personal_only: cfg.personal_only,
        connect_script: cfg.connect_script.join("\n"),
        queue_len: queued,
    };
    Ok(pages::page_fwd_detail(state.station.bbs_id(), &detail))
}

async fn handle_wp_list(_auth: SysopAuth, State(state): State<HttpState>) -> Page {
    let all_records = state.users.wp.all_records().await?;
    let mut records: Vec<pages::WpListEntry> = all_records
        .into_iter()
        .map(|r| pages::WpListEntry {
            call: r.callsign,
            wp_type: r.wp_type,
            homebbs: r.first_homebbs,
            name: r.name,
            qth: r.first_qth,
            seen_count: r.seen_count,
        })
        .collect();
    records.sort_by_key(|a| a.call);
    Ok(pages::page_wp_list(state.station.bbs_id(), &state.station.config.mail_charset(), &records))
}

async fn handle_wp_detail(
    _auth: SysopAuth,
    State(state): State<HttpState>,
    Path(call): Path<station::Callsign>,
) -> Page {
    let r = Some(state.users.wp.lookup(&call).await)
        .transpose()?
        .flatten()
        .ok_or_else(|| Error::not_found(format!("WP record {call}"), "/mail-admin/wp"))?;
    let wp = pages::WpDetail {
        call: r.callsign,
        wp_type: r.wp_type,
        first_homebbs: r.first_homebbs,
        second_homebbs: r.second_homebbs,
        name: r.name,
        first_qth: r.first_qth,
        second_qth: r.second_qth,
        first_zip: r.first_zip,
        second_zip: r.second_zip,
        seen_count: r.seen_count,
        last_modified: r.last_modified,
        last_seen: r.last_seen,
    };
    Ok(pages::page_wp_detail(state.station.bbs_id(), &state.station.config.mail_charset(), &wp))
}

async fn handle_housekeeping(_auth: SysopAuth, State(state): State<HttpState>) -> Html {
    let bbs_id = state.station.bbs_id();
    if let Some(m) = state.station.config.mail() {
        let view = pages::HkConfig {
            personal: u64::from(m.lifetimes.personal),
            bulletin: u64::from(m.lifetimes.bulletin),
            traffic: u64::from(m.lifetimes.traffic),
            bid_lifetime: u64::from(m.lifetimes.bid),
            maint_interval: m.maint.as_ref().map(|maint| maint.interval),
        };
        pages::page_housekeeping(bbs_id, &view)
    } else {
        html! {
            h2 { "Mail subsystem is not configured" }
            a href="/mail-admin/" { "Back" }
        }
    }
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
    match state.messagesd.messages.set_next_id(message::Id(form.next)).await {
        Ok(()) => Ok(pages::page_saved("Next message number", state.station.bbs_id())),
        Err(messagesd_client::Error::Refused(Refusal::NextIdTaken { wanted, max })) => {
            Ok(pages::page_refused(
                state.station.bbs_id(),
                &format!("{wanted} is not above the last message number, {max}"),
            ))
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use urf_config::{AbtpPartner, Forwarding};

    use super::*;

    #[tokio::test]
    async fn what_is_not_found_is_a_404_page_with_a_way_back() {
        let missing: messagesd_client::Error = Refusal::NotFound(message::Id(7)).into();
        let response = Error::from(missing).into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(
            std::str::from_utf8(&body).unwrap(),
            "<h2>Message 7 not found</h2><a href=\"/mail-admin/msgs\">Back</a>"
        );
    }

    async fn asked_of(state: &HttpState, id: message::Id, action: Action) -> StatusCode {
        let sysop = SysopAuth {
            node_id: state.station.my_id,
            operator: urf::station::testing::who("KZ2X"),
        };
        let form = axum::Form(MsgActionForm { action });
        let page = handle_msg_action(sysop, State(state.clone()), Path(id), form).await;
        page.into_response().status()
    }

    #[tokio::test]
    async fn a_message_in_the_state_the_sysop_asks_for_is_shown_and_a_missing_one_is_a_404() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let state = crate::test_util::state_for(&ts);
        let new = message::testing::new_message(
            message::Type::Personal,
            "W1AW",
            "K1ABC",
            "Hi",
            message::testing::NOW,
        );
        let one = ts.store.messages.create_message(new, "body").unwrap();
        for action in [Action::Unhold, Action::Hold, Action::Hold, Action::Kill, Action::Kill] {
            assert_eq!(asked_of(&state, one, action).await, StatusCode::OK);
        }
        let header = ts.messagesd.messages.get_header(one, Requester::Station).await.unwrap();
        assert_eq!((header.held(), header.killed), (true, true));
        assert_eq!(asked_of(&state, message::Id(7), Action::Hold).await, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_message_that_is_not_utf_8_is_downloaded_as_utf_8_from_the_configured_character_set()
    {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let state = crate::test_util::state_for(&ts);
        let mut new = message::testing::new_message(
            message::Type::Bulletin,
            "W1AW",
            "ALL",
            "",
            message::testing::NOW,
        );
        new.subject = b"Tr\xE8s bien".into();
        new.attachments =
            vec![urf_mail::Attachment::octet_stream(b"\xE9t\xE9.bin".into(), vec![1, 2])];
        let id = ts.store.messages.create_message(new, b"\xC7a va ?").unwrap();
        let sysop = || SysopAuth {
            node_id: state.station.my_id,
            operator: urf::station::testing::who("KZ2X"),
        };

        let text = handle_msg_download(sysop(), State(state.clone()), Path(id)).await.unwrap();
        assert_eq!(text.headers()[header::CONTENT_TYPE], "text/plain; charset=utf-8");
        let text = axum::body::to_bytes(text.into_body(), 1024).await.unwrap();
        assert_eq!(
            std::str::from_utf8(&text).unwrap(),
            "From: W1AW\nTo: ALL\nSubject: Très bien\nDate: 2023-11-14 22:13\nType: B\n\
             Status: N\n\nÇa va ?"
        );

        let file = handle_msg_attachment(sysop(), State(state.clone()), Path((id, 0)));
        assert_eq!(
            file.await.unwrap().headers()[header::CONTENT_DISPOSITION],
            "attachment; filename=\"t.bin\"; filename*=UTF-8''%C3%A9t%C3%A9.bin"
        );
    }

    fn forwarding_to(partner: ForwardRemoteConfig) -> (SysopAuth, HttpState) {
        let mut config = urf_config::testing::config_with_bbs();
        let mail = config.services.as_mut().and_then(|services| services.bbs.as_mut()).unwrap();
        mail.forward_remotes = vec![partner];
        let (ts, _cancel) = testkit::messagesd::spawn_station_with_config(config);
        let state = crate::test_util::state_for(&ts);
        let sysop = SysopAuth {
            node_id: state.station.my_id,
            operator: urf::station::testing::who("KZ2X"),
        };
        (sysop, state)
    }

    async fn page_about(partner: ForwardRemoteConfig) -> String {
        let remote = partner.id;
        let (sysop, state) = forwarding_to(partner);
        handle_fwd_detail(sysop, State(state), Path(remote)).await.unwrap().into_string()
    }

    #[tokio::test]
    async fn the_list_of_partners_shows_the_timer_that_the_configuration_gives_each() {
        let w1aw = ForwardRemoteConfig {
            fwd_interval: Some(Duration::from_secs(7200)),
            ..ForwardRemoteConfig::new(urf::station::testing::id("W1AW"))
        };
        let (sysop, state) = forwarding_to(w1aw);
        let html = handle_fwd_list(sysop, State(state)).await.unwrap().into_string();
        assert!(
            html.contains(
                "<tr><td><a href=\"/mail-admin/fwd/W1AW\">W1AW</a></td><td>0</td><td>2h</td><td>Yes</td></tr>"
            ),
            "{html}"
        );
    }

    #[tokio::test]
    async fn the_page_about_a_partner_forwarded_to_fbb_style_shows_all_that_its_sid_may_offer() {
        let html = page_about(ForwardRemoteConfig {
            forwarding: Forwarding::Fbb { allow_b1: false, allow_b2: true, allow_didadit: false },
            ..ForwardRemoteConfig::new(urf::station::testing::id("W1AW"))
        })
        .await;
        assert!(
            html.contains(
                "<div class=\"field\"><label>When We Call:</label><span>FBB</span></div>\
                 <div class=\"field\"><label>Allow B1 (LZH):</label><span>false</span></div>\
                 <div class=\"field\"><label>Allow B2:</label><span>true</span></div>\
                 <div class=\"field\"><label>Allow DIDADIT:</label><span>false</span></div>\
                 <div class=\"field\"><label>Reverse Forward:</label>"
            ),
            "{html}"
        );
    }

    #[tokio::test]
    async fn the_page_about_a_partner_forwarded_to_mbl_style_shows_how_a_message_ends() {
        let html = page_about(ForwardRemoteConfig {
            forwarding: Forwarding::Mbl { ctrl_z: true },
            ..ForwardRemoteConfig::new(urf::station::testing::id("W1AW"))
        })
        .await;
        assert!(
            html.contains(
                "<div class=\"field\"><label>When We Call:</label><span>MBL</span></div>\
                 <div class=\"field\"><label>Message Ends With:</label><span>Ctrl-Z</span></div>\
                 <div class=\"field\"><label>Reverse Forward:</label>"
            ),
            "{html}"
        );
    }

    #[tokio::test]
    async fn the_page_about_a_partner_called_by_abtp_shows_that_and_what_it_is_offered_when_it_calls()
     {
        let html = page_about(ForwardRemoteConfig {
            abtp: Some(AbtpPartner {
                password: urf_mail::abtp::Password::new("s3cret").unwrap(),
                id: Some(urf::station::testing::id("VK2DOT-3")),
            }),
            ..ForwardRemoteConfig::new(urf::station::testing::id("VK2DOT"))
        })
        .await;
        assert!(
            html.contains(
                "<div class=\"field\"><label>When We Call:</label><span>ABTP at VK2DOT-3</span></div>\
                 <div class=\"field\"><label>Allow B1 (LZH):</label><span>false</span></div>\
                 <div class=\"field\"><label>Allow B2:</label><span>false</span></div>\
                 <div class=\"field\"><label>Allow DIDADIT:</label><span>false</span></div>\
                 <div class=\"field\"><label>Reverse Forward:</label>"
            ),
            "{html}"
        );
        assert!(!html.contains("s3cret"), "{html}");
    }

    #[test]
    fn a_service_that_does_not_answer_is_a_503() {
        let no_reply = || urf::calls::Error::NoReply(urf::calls::WITHIN);
        let failed = [
            Error::Messages(messagesd_client::Error::Call(no_reply())),
            Error::Users(userd_client::Error::Call(no_reply())),
        ];
        for error in failed {
            let what = error.to_string();
            let status = error.into_response().status();
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{what}");
        }
    }
}
