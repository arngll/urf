// SPDX-License-Identifier: MIT

//! Axum route handlers for the WebMail interface.
//!
//! All handlers query or mutate node state via decomposed handles.
//! Session authentication is cookie-based via `SessionStore`.

use std::sync::{Arc, Mutex};
use winnow::combinator::{opt, preceded};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::{rest, take_till};

use axum::Router;
use axum::body::Body;
use axum::extract::multipart::MultipartError;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect};
use axum::routing::get;
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use maud::{Markup, PreEscaped};
use rand::SeedableRng;
use rand::rngs::StdRng;
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::apps::bbs::controller::{Attached, Bbs, KillResult, Outgoing, Read, SendResult};
use crate::store::StoreError;
use crate::types::{message, station};

use super::pages::{self, MailHeader};
use super::session::SessionStore;
use crate::apps::session::Proven;

/// Check whether the request was made by htmx (partial content expected).
fn is_htmx(headers: &HeaderMap) -> bool {
    headers.get("hx-request").is_some()
}

/// Map a store result to an HTTP status code, logging errors.
fn unwrap_store_result<T>(result: Result<T, StoreError>) -> Result<T, StatusCode> {
    result.map_err(|e| {
        log::error!("store error: {e}");
        StatusCode::INTERNAL_SERVER_ERROR
    })
}

/// Shared application state for webmail routes.
#[derive(Clone)]
struct WebMailState {
    node_id: String,
    data_dir: std::path::PathBuf,
    messages: crate::store::message::Handle,
    profiles: crate::store::profile::Handle,
    wp: crate::store::wp::Handle,
    auth: crate::apps::auth::AuthService,
    bbs: Option<(crate::core::services::forward::ForwardHandle, crate::mail::BbsConfig)>,
    sessions: Arc<Mutex<SessionStore>>,
    secure: bool,
}

impl WebMailState {
    fn bbs(&self, operator: &station::Callsign, sysop: bool) -> Option<Bbs> {
        let (forward, config) = self.bbs.as_ref()?;
        Some(Bbs::new(
            operator.clone(),
            sysop,
            crate::apps::bbs::controller::Mail {
                messages: self.messages.clone(),
                profiles: self.profiles.clone(),
                wp: self.wp.clone(),
                forward: forward.clone(),
                config: config.clone(),
            },
        ))
    }
}

fn no_bbs(call: &str) -> Markup {
    pages::page_error(call, "This station runs no BBS")
}

/// Messages per page in the list view.
const PAGE_SIZE: usize = 35;

/// Build the webmail sub-router.
///
/// Returns a `Router` with all WebMail routes. The caller should mount this
/// at the appropriate path prefix.
pub(crate) fn router(http_state: crate::apps::http::HttpState) -> Router {
    routes(WebMailState {
        node_id: http_state.station.my_id.to_string(),
        data_dir: http_state.station.config.storage.data_dir.clone(),
        messages: http_state.stores.messages,
        profiles: http_state.stores.profiles,
        wp: http_state.stores.wp,
        auth: http_state.auth,
        bbs: http_state.services.forward.zip(http_state.services.bbs_config),
        secure: http_state.secure,
        sessions: Arc::new(Mutex::new(SessionStore::new(StdRng::from_entropy()))),
    })
}

fn routes(state: WebMailState) -> Router {
    let templates = template_files(&state);
    Router::new()
        .route("/", get(handle_root))
        .route("/login", get(handle_login_page).post(handle_login_submit))
        .route("/list", get(handle_list))
        .route("/read/{id}", get(handle_read))
        .route("/compose", get(handle_compose_page).post(handle_compose_submit))
        .route("/reply/{id}", get(handle_reply))
        .route("/forward/{id}", get(handle_forward))
        .route("/display-text/{id}", get(handle_display_text))
        .route("/delete/{id}", axum::routing::post(handle_delete))
        .route("/logout", axum::routing::post(handle_logout).get(handle_logout))
        .route("/attachment/{id}/{idx}", get(handle_attachment))
        .route("/webscript.js", get(handle_webscript_js))
        .nest("/WMFile", templates)
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024))
        .with_state(state)
}

const SESSION_COOKIE: &str = "webmail_session";

/// Check that the request has a valid session. Returns the caller's callsign
/// and sysop status, or None if not authenticated.
fn check_session(
    sessions: &Arc<Mutex<SessionStore>>,
    jar: &CookieJar,
) -> Option<(station::Callsign, bool)> {
    let key = jar.get(SESSION_COOKIE)?.value();
    let (call, proven) = sessions.lock().ok()?.authenticate(key)?;
    Some((call, proven.sysop()))
}

fn session_cookie(state: &WebMailState, key: String) -> Cookie<'static> {
    Cookie::build((SESSION_COOKIE, key))
        .path("/webmail")
        .http_only(true)
        .same_site(SameSite::Strict)
        .secure(state.secure)
        .build()
}

/// Convert a `message::Header` (from the store) to a `MailHeader` (for display).
fn to_mail_header(h: &message::Header) -> MailHeader {
    MailHeader {
        id: h.id.into(),
        msg_type: h.msg_type.to_string(),
        from: h.from.clone(),
        to: h.to.clone(),
        subject: h.subject.clone(),
        status: h.status().to_string(),
        date: format_timestamp(h.created),
    }
}

/// Format a `Timestamp` as a human-readable date string.
fn format_timestamp(dt: jiff::Timestamp) -> String {
    if dt == jiff::Timestamp::UNIX_EPOCH {
        return "---".to_string();
    }
    dt.to_zoned(jiff::tz::TimeZone::UTC).strftime("%Y-%m-%d %H:%M").to_string()
}

/// Parse the `@bbs` part from a "CALL@BBS" To field.
/// Returns (call, at_bbs).
fn parse_to_at(to: &str) -> (String, String) {
    let mut input = to;
    let (call, at) = (take_till::<_, _, ContextError>(0.., '@'), opt(preceded('@', rest)))
        .parse_next(&mut input)
        .unwrap_or((to, None));
    (
        call.trim().to_ascii_uppercase(),
        at.map(|at| at.trim().to_ascii_uppercase()).unwrap_or_default(),
    )
}

// -- Route handlers --

async fn handle_root() -> Redirect {
    Redirect::to("/webmail/login")
}

async fn handle_login_page(State(state): State<WebMailState>) -> Markup {
    let call = state.node_id.clone();
    pages::page_login(&call, None)
}

/// Query parameters for the login form.
#[derive(serde::Deserialize)]
struct LoginForm {
    call: String,
    password: String,
}

async fn handle_login_submit(
    State(state): State<WebMailState>,
    jar: CookieJar,
    axum::Form(form): axum::Form<LoginForm>,
) -> impl IntoResponse {
    let node_id = state.node_id.clone();
    let call = form.call.trim().to_ascii_uppercase();
    let password = form.password.clone();

    if call.is_empty() {
        return pages::page_login(&node_id, Some("Callsign is required")).into_response();
    }

    // Verify credentials via the unified auth service.
    let Ok(operator) = crate::types::station::Callsign::new(&call) else {
        return pages::page_login(&node_id, Some("Invalid callsign or password")).into_response();
    };
    match state.auth.verify_password(&operator, &password).await {
        crate::identity::Verified::Authenticated { sysop } => {
            let proven = if sysop { Proven::Sysop } else { Proven::Callsign };
            let session_key = if let Ok(mut store) = state.sessions.lock() {
                store.expire();
                let _ = state.profiles.record_login(&operator, jiff::Timestamp::now());
                store.create(&operator, proven)
            } else {
                return pages::page_login(&node_id, Some("Internal server error")).into_response();
            };
            let jar = jar.add(session_cookie(&state, session_key));
            (jar, Redirect::to("/webmail/list")).into_response()
        }
        crate::identity::Verified::Disabled => {
            pages::page_login(&node_id, Some("Account is disabled")).into_response()
        }
        crate::identity::Verified::Failed => {
            pages::page_login(&node_id, Some("Invalid callsign or password")).into_response()
        }
    }
}

/// Query parameters for the message list.
#[derive(serde::Deserialize, Default)]
struct ListParams {
    #[serde(default = "default_page")]
    page: u32,
    #[serde(default)]
    filter: String,
    /// Type filter: B=bulletins, P=personal, T=traffic, Mine=my msgs, toMe, fromMe
    #[serde(default)]
    r#type: ListFilter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
enum ListFilter {
    B,
    P,
    T,
    Mine,
    #[serde(rename = "toMe")]
    ToMe,
    #[serde(rename = "fromMe")]
    FromMe,
    #[default]
    #[serde(other)]
    All,
}

impl ListFilter {
    fn as_str(self) -> &'static str {
        match self {
            Self::All => "",
            Self::B => "B",
            Self::P => "P",
            Self::T => "T",
            Self::Mine => "Mine",
            Self::ToMe => "toMe",
            Self::FromMe => "fromMe",
        }
    }

    fn admits(self, h: &message::Header, caller: &str) -> bool {
        match self {
            Self::All => true,
            Self::B => h.msg_type == message::Type::Bulletin,
            Self::P => h.msg_type == message::Type::Personal,
            Self::T => h.msg_type == message::Type::Traffic,
            Self::Mine => h.from.eq_ignore_ascii_case(caller) || h.to.eq_ignore_ascii_case(caller),
            Self::ToMe => h.to.eq_ignore_ascii_case(caller),
            Self::FromMe => h.from.eq_ignore_ascii_case(caller),
        }
    }
}

fn default_page() -> u32 {
    1
}

async fn handle_list(
    State(state): State<WebMailState>,
    jar: CookieJar,
    headers: HeaderMap,
    Query(params): Query<ListParams>,
) -> Result<Markup, StatusCode> {
    let Some((caller, sysop)) = check_session(&state.sessions, &jar) else {
        return Ok(pages::page_login(&state.node_id, Some("Session expired")));
    };
    let call = state.node_id.clone();
    let Some(bbs) = state.bbs(&caller, sysop) else {
        return Ok(no_bbs(&call));
    };

    let page = if params.page == 0 { 1 } else { params.page };
    let filter = params.filter.clone();
    let type_filter = params.r#type;

    let htmx = is_htmx(&headers);

    let result: Result<String, StoreError> = (|| {
        let all = bbs.select(&message::Selection::All)?;
        let caller_upper = caller.to_string();

        let visible: Vec<&message::Header> = all
            .iter()
            .rev()
            .filter(|h| type_filter.admits(h, &caller_upper))
            .filter(|h| {
                if filter.is_empty() {
                    true
                } else {
                    let f = filter.to_ascii_uppercase();
                    h.from.to_ascii_uppercase().contains(&f)
                        || h.to.to_ascii_uppercase().contains(&f)
                }
            })
            .collect();

        let total_count = visible.len();
        let total_pages = if total_count == 0 {
            1
        } else {
            u32::try_from(total_count.div_ceil(PAGE_SIZE)).unwrap_or(u32::MAX)
        };
        let page = page.min(total_pages);
        let skip = ((page - 1) as usize) * PAGE_SIZE;

        let page_headers: Vec<MailHeader> =
            visible.iter().skip(skip).take(PAGE_SIZE).map(|h| to_mail_header(h)).collect();

        if htmx {
            Ok(pages::list_content(
                &page_headers,
                page,
                total_pages,
                &params.filter,
                params.r#type.as_str(),
            )
            .into_string())
        } else {
            Ok(pages::page_list(
                &call,
                &page_headers,
                page,
                total_pages,
                &params.filter,
                params.r#type.as_str(),
            )
            .into_string())
        }
    })();

    Ok(PreEscaped(unwrap_store_result(result)?))
}

async fn handle_read(
    State(state): State<WebMailState>,
    jar: CookieJar,
    Path(id): Path<message::Id>,
) -> Result<Markup, StatusCode> {
    let Some((caller, sysop)) = check_session(&state.sessions, &jar) else {
        return Ok(pages::page_login(&state.node_id, Some("Session expired")));
    };

    let call = state.node_id.clone();
    let Some(mut bbs) = state.bbs(&caller, sysop) else {
        return Ok(no_bbs(&call));
    };
    let content = match unwrap_store_result(bbs.read(id))? {
        Read::Message(content) => content,
        Read::NotFound => return Ok(pages::page_error(&call, "Message not found")),
        Read::NotYours => {
            return Ok(pages::page_error(&call, "Not authorized to read this message"));
        }
    };
    let result: Result<String, StoreError> = (|| {
        let att_names: Vec<String> =
            content.header.attachments.iter().map(|a| a.name.clone()).collect();

        let visible_ids: Vec<message::Id> =
            bbs.select(&message::Selection::All)?.iter().rev().map(|h| h.id).collect();
        let pos = visible_ids.iter().position(|&mid| mid == id);
        let prev_id = pos.and_then(|p| if p > 0 { Some(visible_ids[p - 1].into()) } else { None });
        let next_id = pos.and_then(|p| visible_ids.get(p + 1).map(|&id| id.into()));

        let mh = to_mail_header(&content.header);
        Ok(pages::page_read(&call, &mh, &content.body, &att_names, prev_id, next_id).into_string())
    })();

    Ok(PreEscaped(unwrap_store_result(result)?))
}

/// Serve attachment file downloads.
async fn handle_attachment(
    State(state): State<WebMailState>,
    jar: CookieJar,
    Path((id, idx)): Path<(message::Id, usize)>,
) -> Result<impl IntoResponse, StatusCode> {
    let Some((caller, sysop)) = check_session(&state.sessions, &jar) else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    let Some(bbs) = state.bbs(&caller, sysop) else {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    };
    let (descriptor, data) = match unwrap_store_result(bbs.attachment(id, idx))? {
        Attached::Data { descriptor, bytes } => (descriptor, bytes),
        Attached::NotFound => return Err(StatusCode::NOT_FOUND),
        Attached::NotYours => return Err(StatusCode::FORBIDDEN),
    };
    let content_type = descriptor.content_type;
    let name = descriptor.name;

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        content_type.parse().unwrap_or_else(|_| "application/octet-stream".parse().unwrap()),
    );
    resp_headers.insert(
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"{name}\"")
            .parse()
            .unwrap_or_else(|_| "attachment".parse().unwrap()),
    );

    Ok((resp_headers, Body::from(data)).into_response())
}

async fn handle_compose_page(
    State(state): State<WebMailState>,
    jar: CookieJar,
) -> Result<Markup, StatusCode> {
    let Some((_caller, _sysop)) = check_session(&state.sessions, &jar) else {
        return Ok(pages::page_login(&state.node_id, Some("Session expired")));
    };

    let call = state.node_id.clone();
    Ok(pages::page_compose(&call, "", "", "", None, "P", ""))
}

/// Maximum size of a single attachment in bytes (2 MiB).
const MAX_ATTACHMENT_SIZE: usize = 2 * 1024 * 1024;

/// Maximum total size of all attachments combined in bytes (10 MiB).
const MAX_TOTAL_ATTACHMENT_SIZE: usize = 10 * 1024 * 1024;

/// Maximum number of file attachments per message.
const MAX_ATTACHMENT_COUNT: usize = 10;

/// Parsed multipart compose form fields.
#[derive(Debug)]
struct ComposeFields {
    to: String,
    subject: String,
    body: String,
    msg_type: Option<message::Type>,
    bid: String,
    attachments: Vec<crate::mail::Attachment>,
}

#[derive(Debug, thiserror::Error)]
enum ComposeError {
    #[error("Failed to read form data: {0}")]
    Form(MultipartError),
    #[error("Failed to read '{name}' field: {source}")]
    Field { name: &'static str, source: MultipartError },
    #[error("Failed to read attachment: {0}")]
    Attachment(MultipartError),
    #[error("Too many attachments (maximum {})", MAX_ATTACHMENT_COUNT)]
    TooManyAttachments,
    #[error("Attachment '{name}' exceeds maximum size of {} bytes", MAX_ATTACHMENT_SIZE)]
    AttachmentTooLarge { name: String },
    #[error("Total attachment size exceeds maximum of {} bytes", MAX_TOTAL_ATTACHMENT_SIZE)]
    AttachmentsTooLarge,
    #[error("Message type {0:?} is not B, P or T")]
    MessageType(String),
}

/// Parse a multipart form submission into [`ComposeFields`].
///
/// Returns an error if any field cannot be read, if the multipart stream
/// is corrupt, or if attachment limits are exceeded.
async fn parse_compose_multipart(mut multipart: Multipart) -> Result<ComposeFields, ComposeError> {
    let mut fields = ComposeFields {
        to: String::new(),
        subject: String::new(),
        body: String::new(),
        msg_type: None,
        bid: String::new(),
        attachments: Vec::new(),
    };

    let mut total_attachment_bytes: usize = 0;

    loop {
        let field = match multipart.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => {
                log::error!("multipart form read error: {e}");
                return Err(ComposeError::Form(e));
            }
        };

        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "to" => fields.to = text_of(field, "to").await?,
            "subject" => fields.subject = text_of(field, "subject").await?,
            "body" => fields.body = text_of(field, "body").await?,
            "msg_type" => {
                let given = text_of(field, "msg_type").await?;
                fields.msg_type = match given.trim() {
                    "" => None,
                    letter => {
                        let mut chars = letter.chars();
                        match (chars.next().and_then(message::Type::from_char), chars.next()) {
                            (Some(kind), None) => Some(kind),
                            _ => return Err(ComposeError::MessageType(given)),
                        }
                    }
                };
            }
            "bid" => fields.bid = text_of(field, "bid").await?,
            "reply_id" => {
                // Consumed but not used for compose logic.
                let _ = field.text().await;
            }
            // C uses myFile[] for multiple; we accept both "attachment" and "attachment[]"
            "attachment" | "attachment[]" => {
                if fields.attachments.len() >= MAX_ATTACHMENT_COUNT {
                    return Err(ComposeError::TooManyAttachments);
                }

                let file_name = field.file_name().unwrap_or("").to_string();
                let content_type =
                    field.content_type().unwrap_or("application/octet-stream").to_string();

                let data = field.bytes().await.map_err(ComposeError::Attachment)?;

                // Skip empty attachments or those with no filename.
                if data.is_empty() || file_name.is_empty() {
                    continue;
                }

                if data.len() > MAX_ATTACHMENT_SIZE {
                    return Err(ComposeError::AttachmentTooLarge { name: file_name });
                }

                total_attachment_bytes += data.len();
                if total_attachment_bytes > MAX_TOTAL_ATTACHMENT_SIZE {
                    return Err(ComposeError::AttachmentsTooLarge);
                }

                fields.attachments.push(crate::mail::Attachment::new(
                    file_name,
                    content_type,
                    data,
                ));
            }
            _ => {
                // Drain unknown fields to advance the multipart stream.
                let _ = field.bytes().await;
            }
        }
    }

    Ok(fields)
}

async fn text_of(
    field: axum::extract::multipart::Field<'_>,
    name: &'static str,
) -> Result<String, ComposeError> {
    field.text().await.map_err(|source| ComposeError::Field { name, source })
}

async fn handle_compose_submit(
    State(state): State<WebMailState>,
    jar: CookieJar,
    multipart: Multipart,
) -> Result<impl IntoResponse, StatusCode> {
    let Some((caller, sysop)) = check_session(&state.sessions, &jar) else {
        return Ok(Redirect::to("/webmail/login").into_response());
    };

    let fields = match parse_compose_multipart(multipart).await {
        Ok(f) => f,
        Err(e) => {
            let call = state.node_id.clone();
            return Ok(pages::page_error(&call, &e.to_string()).into_response());
        }
    };

    let (to, at_bbs) = parse_to_at(&fields.to);
    let subject = fields.subject;
    let body = fields.body;
    let bid = fields.bid.trim().to_string();

    if to.is_empty() {
        let call = state.node_id.clone();
        return Ok(pages::page_error(&call, "Recipient (To) is required").into_response());
    }

    // Use the msg_type from the form, falling back to heuristic
    let msg_type = fields.msg_type.unwrap_or_else(|| {
        // Heuristic fallback: short all-alpha → bulletin
        if to.len() <= 6
            && to.chars().all(|c| c.is_ascii_uppercase())
            && !to.contains(|c: char| c.is_ascii_digit() || c == '-')
        {
            message::Type::Bulletin
        } else {
            message::Type::Personal
        }
    });

    let call = state.node_id.clone();
    let Some(mut bbs) = state.bbs(&caller, sysop) else {
        return Ok(no_bbs(&call).into_response());
    };
    let outgoing = Outgoing {
        kind: msg_type,
        to,
        at: at_bbs,
        bid,
        subject,
        body,
        attachments: fields.attachments,
    };
    match bbs.store(outgoing) {
        Ok(SendResult::Saved(_) | SendResult::Held(_)) => {
            if let Err(e) = bbs.forward().route_pending().await {
                log::warn!("webmail: message stored but the forward task did not answer: {e}");
            }
            Ok(Redirect::to("/webmail/list").into_response())
        }
        Ok(SendResult::Rejected) => {
            Ok(pages::page_error(&call, "The message was rejected by a filter").into_response())
        }
        Err(e) => Ok(pages::page_error(&call, &e.to_string()).into_response()),
    }
}

async fn handle_reply(
    State(state): State<WebMailState>,
    jar: CookieJar,
    Path(id): Path<message::Id>,
) -> Result<Markup, StatusCode> {
    let Some((caller, sysop)) = check_session(&state.sessions, &jar) else {
        return Ok(pages::page_login(&state.node_id, Some("Session expired")));
    };

    let call = state.node_id.clone();
    let Some(mut bbs) = state.bbs(&caller, sysop) else {
        return Ok(no_bbs(&call));
    };
    let content = match unwrap_store_result(bbs.read(id))? {
        Read::Message(content) => content,
        Read::NotFound => return Ok(pages::page_error(&call, "Message not found")),
        Read::NotYours => {
            return Ok(pages::page_error(&call, "Not authorized to read this message"));
        }
    };
    let header = content.header;
    let quoted: String =
        content.body.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n");

    let reply_to = if header.from.eq_ignore_ascii_case(&caller) {
        header.to.clone()
    } else {
        header.from.clone()
    };

    let subject = if header.subject.to_ascii_uppercase().starts_with("RE:") {
        header.subject.clone()
    } else {
        format!("Re: {}", header.subject)
    };

    Ok(pages::page_compose(&call, &reply_to, &subject, &quoted, Some(id.into()), "P", ""))
}

/// Forward a message — pre-fills compose with original body and "FW:" subject.
async fn handle_forward(
    State(state): State<WebMailState>,
    jar: CookieJar,
    Path(id): Path<message::Id>,
) -> Result<Markup, StatusCode> {
    let Some((caller, sysop)) = check_session(&state.sessions, &jar) else {
        return Ok(pages::page_login(&state.node_id, Some("Session expired")));
    };

    let call = state.node_id.clone();
    let Some(mut bbs) = state.bbs(&caller, sysop) else {
        return Ok(no_bbs(&call));
    };
    let content = match unwrap_store_result(bbs.read(id))? {
        Read::Message(content) => content,
        Read::NotFound => return Ok(pages::page_error(&call, "Message not found")),
        Read::NotYours => {
            return Ok(pages::page_error(&call, "Not authorized to read this message"));
        }
    };
    let header = content.header;
    let fwd_body = format!(
        "---- Forwarded message from {} ----\n{}\n---- End forwarded message ----",
        header.from, content.body,
    );

    let subject = if header.subject.to_ascii_uppercase().starts_with("FW:") {
        header.subject.clone()
    } else {
        format!("FW: {}", header.subject)
    };

    let msg_type = header.msg_type.to_string();
    Ok(pages::page_compose(&call, "", &subject, &fwd_body, None, &msg_type, ""))
}

/// Display a message as raw text (no HTML formatting).
async fn handle_display_text(
    State(state): State<WebMailState>,
    jar: CookieJar,
    Path(id): Path<message::Id>,
) -> Result<impl IntoResponse, StatusCode> {
    let Some((caller, sysop)) = check_session(&state.sessions, &jar) else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    let Some(mut bbs) = state.bbs(&caller, sysop) else {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    };
    let content = match unwrap_store_result(bbs.read(id))? {
        Read::Message(content) => content,
        Read::NotFound => return Err(StatusCode::NOT_FOUND),
        Read::NotYours => return Err(StatusCode::FORBIDDEN),
    };
    let header = content.header;
    let text = format!(
        "From: {}\r\nTo: {}\r\nSubject: {}\r\nType: {}\r\nDate: {}\r\n\r\n{}",
        header.from,
        header.to,
        header.subject,
        header.msg_type,
        format_timestamp(header.created),
        content.body,
    );

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(header::CONTENT_TYPE, "text/plain; charset=utf-8".parse().unwrap());
    Ok((resp_headers, text))
}

async fn handle_delete(
    State(state): State<WebMailState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(id): Path<message::Id>,
) -> Result<impl IntoResponse, StatusCode> {
    let Some((caller, sysop)) = check_session(&state.sessions, &jar) else {
        return Ok(Redirect::to("/webmail/login").into_response());
    };

    let htmx = is_htmx(&headers);
    let call = state.node_id.clone();
    let Some(mut bbs) = state.bbs(&caller, sysop) else {
        return Ok(no_bbs(&call).into_response());
    };
    match bbs.kill(id) {
        Ok(KillResult::Killed(_)) => {
            if htmx {
                Ok("".into_response())
            } else {
                Ok(Redirect::to("/webmail/list").into_response())
            }
        }
        Ok(KillResult::NotYours) => {
            Ok(pages::page_error(&call, "Not authorized to delete this message").into_response())
        }
        Err(StoreError::NotFound(_)) => {
            Ok(pages::page_error(&call, "Message not found").into_response())
        }
        Err(e) => {
            log::error!("webmail kill {id}: {e}");
            Err(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

async fn handle_logout(State(state): State<WebMailState>, jar: CookieJar) -> impl IntoResponse {
    if let Some(key) = jar.get(SESSION_COOKIE)
        && let Ok(mut store) = state.sessions.lock()
    {
        store.remove(key.value());
    }
    let jar = jar.remove(Cookie::build(SESSION_COOKIE).path("/webmail"));
    (jar, Redirect::to("/webmail/login"))
}

/// Serve the WebMail JavaScript file (auto-refresh, window helpers).
async fn handle_webscript_js() -> impl IntoResponse {
    let js = r#"// WebMail client-side helpers
// Auto-refresh the message list every 300 seconds.
(function() {
    if (window.location.pathname.indexOf('/webmail/list') >= 0) {
        setTimeout(function() { window.location.reload(); }, 300000);
    }
})();

// Navigate to compose page.
function newmsg() {
    window.location.href = '/webmail/compose';
}

// Navigate to reply page for a given message.
function replyMsg(id) {
    window.location.href = '/webmail/reply/' + id;
}
"#;
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, "application/javascript".parse().unwrap());
    headers.insert(header::CACHE_CONTROL, "public, max-age=60".parse().unwrap());
    (headers, js)
}

/// Template resource files under `{data_dir}/HTML`, for a session.
///
/// URL pattern: `/webmail/WMFile/{FormSet}/{DirName}/{filename}`
fn template_files(state: &WebMailState) -> Router<WebMailState> {
    Router::new()
        .fallback_service(ServeDir::new(state.data_dir.join("HTML")))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=60"),
        ))
        .layer(axum::middleware::from_fn_with_state(state.clone(), require_session))
}

async fn require_session(
    State(state): State<WebMailState>,
    jar: CookieJar,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    if check_session(&state.sessions, &jar).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests;
