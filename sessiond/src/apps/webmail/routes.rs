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
mod tests {
    use super::*;
    use crate::test_util::who;
    use std::fmt::Write as _;
    use tower::ServiceExt;

    fn ts(secs: i64) -> jiff::Timestamp {
        jiff::Timestamp::from_second(secs).unwrap()
    }

    fn webmail_as(caller: &str, sysop: bool) -> (Router, String) {
        let (_ts, router, cookie) = webmail_station(caller, sysop);
        (router, cookie)
    }

    fn webmail_station(
        caller: &str,
        sysop: bool,
    ) -> (crate::apps::test_helpers::TestStation, Router, String) {
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        let header = |msg_type, to: &str, subject: &str| {
            let mut header = crate::test_util::header(
                0,
                msg_type,
                "N7LEM",
                to,
                subject,
                jiff::Timestamp::UNIX_EPOCH,
            );
            header.attachments = vec![message::Attachment {
                name: "note.txt".into(),
                content_type: "text/plain".into(),
                size: 4,
            }];
            header
        };
        let personal = ts
            .messages
            .create_message_with_attachments(
                header(message::Type::Personal, "W1AW", "For W1AW only"),
                "the private body",
                &[b"note".to_vec()],
            )
            .unwrap();
        assert_eq!(personal, message::Id(1));
        let bulletin = ts
            .messages
            .create_message_with_attachments(
                header(message::Type::Bulletin, "ALL", "For everyone"),
                "the public body",
                &[b"note".to_vec()],
            )
            .unwrap();
        assert_eq!(bulletin, message::Id(2));

        let sessions = Arc::new(Mutex::new(SessionStore::new(StdRng::from_entropy())));
        let proven = if sysop { Proven::Sysop } else { Proven::Callsign };
        let key = sessions.lock().unwrap().create(&who(caller), proven);
        let auth = ts.auth.clone();
        let router = routes(WebMailState {
            node_id: "N7LEM".into(),
            data_dir: std::path::PathBuf::new(),
            messages: ts.messages.clone(),
            profiles: ts.profiles.clone(),
            wp: ts.wp.clone(),
            auth,
            bbs: Some((
                crate::apps::bbs::controller::tests_support::forward_for(
                    &ts.messages,
                    &ts.profiles,
                    &ts.wp,
                    &ts.hadr,
                ),
                crate::apps::bbs::controller::tests_support::bbs_config(),
            )),
            sessions,
            secure: false,
        });
        (ts, router, format!("webmail_session={key}"))
    }

    async fn request(
        router: &Router,
        method: &str,
        uri: &str,
        cookie: &str,
    ) -> (StatusCode, String) {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", cookie)
            .body(Body::empty())
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn a_login_sets_a_session_cookie_that_is_secure_only_over_tls() {
        for (secure, expected) in [
            (false, "; HttpOnly; SameSite=Strict; Path=/webmail"),
            (true, "; HttpOnly; SameSite=Strict; Secure; Path=/webmail"),
        ] {
            let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
            ts.identity.set_password(&who("K1ABC"), "hunter2").await.unwrap();
            let router = routes(WebMailState {
                node_id: "N7LEM".into(),
                data_dir: std::path::PathBuf::new(),
                messages: ts.messages.clone(),
                profiles: ts.profiles.clone(),
                wp: ts.wp.clone(),
                auth: ts.auth.clone(),
                bbs: None,
                sessions: Arc::new(Mutex::new(SessionStore::new(StdRng::from_entropy()))),
                secure,
            });
            let request = axum::http::Request::builder()
                .method("POST")
                .uri("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("call=k1abc&password=hunter2"))
                .unwrap();
            let response = router.oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            let cookie = response.headers().get("set-cookie").unwrap().to_str().unwrap();
            let (key, attributes) = cookie.split_once(';').unwrap();
            assert_eq!(key.len(), "webmail_session=".len() + 32, "{cookie}");
            assert_eq!(format!(";{attributes}"), expected, "secure={secure}");
        }
    }

    #[tokio::test]
    async fn template_files_are_for_a_session_only() {
        let (webmail, cookie) = webmail_as("VK2DOT", false);
        assert_eq!(
            request(&webmail, "GET", "/WMFile/Std/style.css", "").await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            request(&webmail, "GET", "/WMFile/Std/style.css", &cookie).await.0,
            StatusCode::NOT_FOUND,
            "a session is let in, and nothing is there to find"
        );
    }

    #[tokio::test]
    async fn a_stranger_cannot_read_anothers_personal_message() {
        let (webmail, cookie) = webmail_as("VK2DOT", false);
        for uri in ["/read/1", "/reply/1", "/forward/1"] {
            let (status, body) = request(&webmail, "GET", uri, &cookie).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert!(body.contains("Not authorized to read this message"), "{uri}: {body}");
            assert!(!body.contains("the private body"), "{uri}: {body}");
        }
        for uri in ["/display-text/1", "/attachment/1/0"] {
            let (status, body) = request(&webmail, "GET", uri, &cookie).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {body}");
        }
        let (_, body) = request(&webmail, "GET", "/list", &cookie).await;
        assert!(!body.contains("For W1AW only"), "{body}");
        assert!(body.contains("For everyone"), "{body}");
    }

    #[tokio::test]
    async fn the_recipient_and_the_sysop_read_a_personal_message() {
        for (caller, sysop) in [("W1AW", false), ("N7LEM", false), ("VK2DOT", true)] {
            let (webmail, cookie) = webmail_as(caller, sysop);
            let (status, body) = request(&webmail, "GET", "/read/1", &cookie).await;
            assert_eq!(status, StatusCode::OK);
            assert!(body.contains("the private body"), "{caller}: {body}");
            let (status, body) = request(&webmail, "GET", "/display-text/1", &cookie).await;
            assert_eq!(status, StatusCode::OK, "{caller}: {body}");
            let (status, _) = request(&webmail, "GET", "/attachment/1/0", &cookie).await;
            assert_eq!(status, StatusCode::OK, "{caller}");
            let (_, body) = request(&webmail, "GET", "/list", &cookie).await;
            assert!(body.contains("For W1AW only"), "{caller}: {body}");
        }
    }

    #[tokio::test]
    async fn anyone_reads_a_bulletin() {
        let (webmail, cookie) = webmail_as("VK2DOT", false);
        let (status, body) = request(&webmail, "GET", "/read/2", &cookie).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("the public body"), "{body}");
        let (status, _) = request(&webmail, "GET", "/attachment/2/0", &cookie).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_user_may_not_delete_a_bulletin_they_did_not_send() {
        let (ts, webmail, cookie) = webmail_station("VK2DOT", false);
        let (status, body) = request(&webmail, "POST", "/delete/2", &cookie).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("Not authorized to delete this message"), "{body}");
        assert!(!ts.messages.get_header(message::Id(2)).unwrap().unwrap().killed);
    }

    #[tokio::test]
    async fn reading_a_bulletin_does_not_mark_it_read() {
        let (ts, webmail, cookie) = webmail_station("VK2DOT", false);
        let (status, body) = request(&webmail, "GET", "/read/2", &cookie).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("the public body"), "{body}");
        assert_eq!(ts.messages.get_header(message::Id(2)).unwrap().unwrap().read_at, None);
    }

    #[test]
    fn format_timestamp_epoch() {
        assert_eq!(format_timestamp(jiff::Timestamp::UNIX_EPOCH), "---");
    }

    #[test]
    fn format_timestamp_known() {
        // 2024-01-15 00:00:00 UTC = 1705276800
        let s = format_timestamp(ts(1_705_276_800));
        assert!(s.starts_with("2024-01-15"));
    }

    #[test]
    fn format_timestamp_next_day() {
        let s = format_timestamp(ts(86400));
        assert!(s.starts_with("1970-01-02"));
    }

    #[test]
    fn to_mail_header_conversion() {
        let mut h = crate::test_util::header(
            42,
            message::Type::Personal,
            "N7LEM",
            "VK2DOT",
            "Test",
            jiff::Timestamp::UNIX_EPOCH,
        );
        h.body_length = 5;
        let mh = to_mail_header(&h);
        assert_eq!(mh.id, 42);
        assert_eq!(mh.msg_type, "P");
        assert_eq!(mh.status, "N");
        assert_eq!(mh.from, "N7LEM");
        assert_eq!(mh.to, "VK2DOT");
        assert_eq!(mh.subject, "Test");
    }

    #[test]
    fn parse_to_at_simple_call() {
        let (call, at) = parse_to_at("VK2DOT");
        assert_eq!(call, "VK2DOT");
        assert_eq!(at, "");
    }

    #[test]
    fn parse_to_at_with_bbs() {
        let (call, at) = parse_to_at("VK2DOT@VK2RZA.#SYD.NSW.AUS.OC");
        assert_eq!(call, "VK2DOT");
        assert_eq!(at, "VK2RZA.#SYD.NSW.AUS.OC");
    }

    #[test]
    fn parse_to_at_lowercase() {
        let (call, at) = parse_to_at("n7lem@w1aw");
        assert_eq!(call, "N7LEM");
        assert_eq!(at, "W1AW");
    }

    #[test]
    fn parse_to_at_empty() {
        let (call, at) = parse_to_at("");
        assert_eq!(call, "");
        assert_eq!(at, "");
    }

    #[test]
    fn parse_to_at_at_only() {
        let (call, at) = parse_to_at("@BBS");
        assert_eq!(call, "");
        assert_eq!(at, "BBS");
    }

    /// Build a raw multipart/form-data body from a list of parts.
    ///
    /// Each part is `(field_name, optional_filename, data)`.
    fn build_multipart_body(parts: &[(&str, Option<&str>, &[u8])]) -> (String, Vec<u8>) {
        let boundary = "----TestBoundary12345";
        let mut body = Vec::new();
        for (name, filename, data) in parts {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            if let Some(fname) = filename {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{fname}\"\r\n\
                         Content-Type: application/octet-stream\r\n\r\n"
                    )
                    .as_bytes(),
                );
            } else {
                body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                );
            }
            body.extend_from_slice(data);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        let content_type = format!("multipart/form-data; boundary={boundary}");
        (content_type, body)
    }

    /// Parse a multipart form body through a real axum router with a generous
    /// body limit, so application-level size checks are exercised.
    async fn test_parse(parts: &[(&str, Option<&str>, &[u8])]) -> Result<ComposeFields, String> {
        use axum::response::IntoResponse;
        use tower::ServiceExt;

        // Handler that exercises parse_compose_multipart and returns the
        // result as a simple text protocol: "OK" or "ERR:<message>".
        async fn handler(multipart: Multipart) -> impl IntoResponse {
            match parse_compose_multipart(multipart).await {
                Ok(f) => {
                    // Encode fields as simple text lines for assertions.
                    let mut out = format!(
                        "OK\nto={}\nsubject={}\nbody={}\nmsg_type={}\nbid={}\n",
                        f.to,
                        f.subject,
                        f.body,
                        f.msg_type.map_or(String::new(), |kind| kind.to_string()),
                        f.bid,
                    );
                    for att in &f.attachments {
                        let _ = writeln!(
                            out,
                            "att={}|{}|{}",
                            att.name,
                            att.content_type,
                            att.data.len()
                        );
                    }
                    (StatusCode::OK, out)
                }
                Err(e) => (StatusCode::BAD_REQUEST, format!("ERR:{e}")),
            }
        }

        let app = axum::Router::new()
            .route("/test", axum::routing::post(handler))
            .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024));

        let (content_type, body) = build_multipart_body(parts);
        let request = axum::http::Request::builder()
            .method("POST")
            .uri("/test")
            .header("content-type", content_type)
            .body(Body::from(body))
            .unwrap();

        let response = app.oneshot(request).await.unwrap();
        let status = response.status();
        let body_bytes =
            axum::body::to_bytes(response.into_body(), 64 * 1024 * 1024).await.unwrap();
        let text = String::from_utf8_lossy(&body_bytes);

        if status == StatusCode::OK {
            // Parse the text protocol back into ComposeFields.
            let mut fields = ComposeFields {
                to: String::new(),
                subject: String::new(),
                body: String::new(),
                msg_type: None,
                bid: String::new(),
                attachments: Vec::new(),
            };
            for line in text.lines().skip(1) {
                if let Some(val) = line.strip_prefix("to=") {
                    fields.to = val.to_string();
                } else if let Some(val) = line.strip_prefix("subject=") {
                    fields.subject = val.to_string();
                } else if let Some(val) = line.strip_prefix("body=") {
                    fields.body = val.to_string();
                } else if let Some(val) = line.strip_prefix("msg_type=") {
                    fields.msg_type = val.chars().next().and_then(message::Type::from_char);
                } else if let Some(val) = line.strip_prefix("bid=") {
                    fields.bid = val.to_string();
                } else if let Some(val) = line.strip_prefix("att=") {
                    let parts: Vec<&str> = val.splitn(3, '|').collect();
                    if parts.len() == 3 {
                        let size: usize = parts[2].parse().unwrap_or(0);
                        fields.attachments.push(crate::mail::Attachment::new(
                            parts[0].to_string(),
                            parts[1].to_string(),
                            vec![0u8; size],
                        ));
                    }
                }
            }
            Ok(fields)
        } else {
            let msg = text.strip_prefix("ERR:").unwrap_or(&text);
            Err(msg.to_string())
        }
    }

    #[tokio::test]
    async fn compose_parse_all_fields() {
        let fields = test_parse(&[
            ("to", None, b"W1AW@BBS"),
            ("subject", None, b"Hello"),
            ("body", None, b"Message body"),
            ("msg_type", None, b"P"),
            ("bid", None, b"12345_N7LEM"),
        ])
        .await
        .unwrap();

        assert_eq!(fields.to, "W1AW@BBS");
        assert_eq!(fields.subject, "Hello");
        assert_eq!(fields.body, "Message body");
        assert_eq!(fields.msg_type, Some(message::Type::Personal));
        assert_eq!(fields.bid, "12345_N7LEM");
        assert!(fields.attachments.is_empty());
    }

    #[tokio::test]
    async fn a_message_type_that_is_not_a_letter_of_the_three_is_refused() {
        let err = test_parse(&[("to", None, b"W1AW"), ("msg_type", None, b"X")]).await.unwrap_err();
        assert_eq!(err, "Message type \"X\" is not B, P or T");
        let fields = test_parse(&[("to", None, b"W1AW"), ("msg_type", None, b"")]).await.unwrap();
        assert_eq!(fields.msg_type, None);
    }

    #[test]
    fn a_list_filter_is_read_as_the_pages_spell_it_and_written_back_the_same() {
        for (spelled, filter) in [
            ("", ListFilter::All),
            ("B", ListFilter::B),
            ("P", ListFilter::P),
            ("T", ListFilter::T),
            ("Mine", ListFilter::Mine),
            ("toMe", ListFilter::ToMe),
            ("fromMe", ListFilter::FromMe),
        ] {
            let read: ListFilter = serde_json::from_value(serde_json::json!(spelled)).unwrap();
            assert_eq!(read, filter, "{spelled}");
            assert_eq!(filter.as_str(), spelled);
        }
        let read: ListFilter = serde_json::from_value(serde_json::json!("nonsense")).unwrap();
        assert_eq!(read, ListFilter::All);
    }

    #[tokio::test]
    async fn compose_parse_with_attachment() {
        let fields = test_parse(&[
            ("to", None, b"W1AW"),
            ("subject", None, b"Test"),
            ("body", None, b"Body"),
            ("attachment", Some("test.txt"), b"file contents"),
        ])
        .await
        .unwrap();

        assert_eq!(fields.attachments.len(), 1);
        assert_eq!(fields.attachments[0].name, "test.txt");
        assert_eq!(fields.attachments[0].content_type, "application/octet-stream");
        assert_eq!(fields.attachments[0].data.len(), b"file contents".len());
    }

    #[tokio::test]
    async fn compose_parse_empty_attachment_skipped() {
        let fields = test_parse(&[
            ("to", None, b"W1AW"),
            ("subject", None, b"Test"),
            ("body", None, b"Body"),
            ("attachment", Some("empty.txt"), b""),
        ])
        .await
        .unwrap();

        assert!(fields.attachments.is_empty());
    }

    #[tokio::test]
    async fn compose_parse_attachment_no_filename_skipped() {
        let fields = test_parse(&[
            ("to", None, b"W1AW"),
            ("subject", None, b"Test"),
            ("body", None, b"Body"),
            ("attachment", Some(""), b"data"),
        ])
        .await
        .unwrap();

        assert!(fields.attachments.is_empty());
    }

    #[tokio::test]
    async fn compose_parse_too_many_attachments() {
        let mut parts: Vec<(&str, Option<&str>, &[u8])> =
            vec![("to", None, b"W1AW"), ("subject", None, b"Test"), ("body", None, b"Body")];
        // Add MAX_ATTACHMENT_COUNT + 1 attachments
        let filenames: Vec<String> =
            (0..=MAX_ATTACHMENT_COUNT).map(|i| format!("file{i}.txt")).collect();
        for fname in &filenames {
            parts.push(("attachment", Some(fname.as_str()), b"data"));
        }

        let result = test_parse(&parts).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Too many attachments"));
    }

    #[tokio::test]
    async fn compose_parse_attachment_too_large() {
        let big = vec![0u8; MAX_ATTACHMENT_SIZE + 1];
        let parts: Vec<(&str, Option<&str>, &[u8])> = vec![
            ("to", None, b"W1AW"),
            ("subject", None, b"Test"),
            ("body", None, b"Body"),
            ("attachment", Some("big.bin"), &big),
        ];

        let result = test_parse(&parts).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("exceeds maximum size"));
    }

    #[tokio::test]
    async fn compose_parse_total_attachment_size_exceeded() {
        // Use attachments just under the per-file limit but exceeding total
        let chunk_size = MAX_ATTACHMENT_SIZE;
        let count = (MAX_TOTAL_ATTACHMENT_SIZE / chunk_size) + 1;
        let chunk = vec![0u8; chunk_size];

        let mut parts: Vec<(&str, Option<&str>, &[u8])> =
            vec![("to", None, b"W1AW"), ("subject", None, b"Test"), ("body", None, b"Body")];
        let filenames: Vec<String> = (0..count).map(|i| format!("chunk{i}.bin")).collect();
        for fname in &filenames {
            parts.push(("attachment", Some(fname.as_str()), &chunk));
        }

        let result = test_parse(&parts).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Total attachment size exceeds"));
    }
}
