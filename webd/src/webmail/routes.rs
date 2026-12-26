// SPDX-License-Identifier: ISC

//! Axum route handlers for the WebMail interface.
//!
//! The handlers read and change the stores through handles.  Session
//! authentication is cookie-based via `SessionStore`.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::multipart::MultipartError;
use axum::extract::{ConnectInfo, FromRequestParts, Multipart, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Redirect};
use axum::routing::get;
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use maud::Html;
use rand::rngs::StdRng;
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;

use messagesd_client::Refusal;
use messagesd_client::delivery::Accepted;
use messagesd_client::forward::Rejection;
use messagesd_client::message::{AttachmentContent, MessageContent, Requester, Scope};
use urf::station;
use urf_mail::message;
use urf_mail::prefixed;
use userd_client::{Unanswered, unless_answered};

use super::pages;
use super::session::{Access, SessionStore};
use crate::connections::Arrived;
use crate::sync::Mutex;
use userd_client::auth::Flags;

mod traffic;

/// Check whether the request was made by htmx (partial content expected).
fn is_htmx(headers: &HeaderMap) -> bool {
    headers.get("hx-request").is_some()
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("store: {0}")]
    Messages(#[from] messagesd_client::Error),
    #[error("store: {0}")]
    Users(#[from] userd_client::Error),
}

impl IntoResponse for Error {
    fn into_response(self) -> axum::response::Response {
        let status = match &self {
            Self::Messages(e) => crate::messages_unread(e),
            Self::Users(e) => crate::users_unread(e),
        };
        if status.is_server_error() {
            log::error!("webmail: {self}");
        }
        status.into_response()
    }
}

fn refused(call: &station::Id, why: messagesd_client::Error, doing: &str) -> Result<Html, Error> {
    let said = match &why {
        messagesd_client::Error::Refused(Refusal::NotFound(_) | Refusal::NoneAt(_)) => {
            "Message not found".to_owned()
        }
        messagesd_client::Error::Refused(Refusal::NotYours(_)) => {
            format!("Not authorized to {doing} this message")
        }
        _ => return Err(why.into()),
    };
    Ok(pages::page_error(call, &said))
}

/// Shared application state for webmail routes.
#[derive(Clone)]
struct WebMailState {
    clock: urf::time::Clock,
    node_id: station::Id,
    data_dir: std::path::PathBuf,
    messages: messagesd_client::message::Handle,
    traffic: messagesd_client::traffic::Handle,
    profiles: userd_client::profile::Handle,
    auth: userd_client::auth::AuthService,
    forward: Option<messagesd_client::forward::Handle>,
    sessions: Arc<Mutex<SessionStore>>,
}

fn no_bbs(call: &station::Id) -> Html {
    pages::page_error(call, "This station runs no BBS")
}

/// Messages per page in the list view.
const PAGE_SIZE: usize = 35;

/// Build the webmail sub-router.
///
/// Returns a `Router` with all WebMail routes. The caller should mount this
/// at the appropriate path prefix.
pub(crate) fn router(http_state: crate::HttpState) -> Router {
    let forward = http_state.bbs_forward();
    routes(WebMailState {
        clock: http_state.clock,
        node_id: http_state.station.my_id,
        data_dir: http_state.station.config.storage.data_dir.clone(),
        messages: http_state.messagesd.messages,
        traffic: http_state.messagesd.traffic,
        profiles: http_state.users.profiles,
        auth: http_state.users.auth,
        forward,
        sessions: Arc::new(Mutex::new(SessionStore::new(rand::make_rng::<StdRng>()))),
    })
}

fn routes(state: WebMailState) -> Router {
    let templates = template_files(&state);
    Router::new()
        .route("/", get(handle_root))
        .route("/login", get(handle_login_page).post(handle_login_submit))
        .route("/list", get(handle_list))
        .route("/sent", get(handle_sent))
        .route("/traffic", get(traffic::handle_report))
        .route("/read/{*name}", get(handle_read))
        .route("/compose", get(handle_compose_page).post(handle_compose_submit))
        .route("/reply/{*name}", get(handle_reply))
        .route("/forward/{*name}", get(handle_forward))
        .route("/display-text/{*name}", get(handle_display_text))
        .route("/delete/{*name}", axum::routing::post(handle_delete))
        .route("/logout", axum::routing::post(handle_logout))
        .route("/attachment/{idx}/{*name}", get(handle_attachment))
        .route("/webscript.js", get(handle_webscript_js))
        .nest("/WMFile", templates)
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024))
        .with_state(state)
}

const SESSION_COOKIE: &str = "webmail_session";

/// Check that the request has a valid session. Returns the caller's callsign,
/// or None if not authenticated.
fn check_session(
    sessions: &Mutex<SessionStore>,
    jar: &CookieJar,
    access: Access,
) -> Option<station::Callsign> {
    let key = jar.get(SESSION_COOKIE)?.value();
    sessions.lock().ok()?.authenticate(key, access)
}

fn end_session(sessions: &Mutex<SessionStore>, jar: &CookieJar) {
    if let Some(key) = jar.get(SESSION_COOKIE)
        && let Ok(mut store) = sessions.lock()
    {
        store.remove(key.value());
    }
}

#[derive(serde::Deserialize)]
struct ReloadMark {
    reload: Option<String>,
}

fn access(uri: &Uri) -> Access {
    match Query::<ReloadMark>::try_from_uri(uri) {
        Ok(Query(ReloadMark { reload: Some(_) })) => Access::ByReload,
        _ => Access::ByUser,
    }
}

/// The user that the session cookie identifies.
///
/// If there is no live session, a GET request gets the login page, and
/// any other request gets a redirect to it.
struct Caller {
    operator: station::Callsign,
    requester: Requester,
}

impl Caller {
    async fn of(
        state: &WebMailState,
        jar: &CookieJar,
        uri: &Uri,
    ) -> Result<Option<Self>, Unanswered> {
        let Some(operator) = check_session(&state.sessions, jar, access(uri)) else {
            return Ok(None);
        };
        let account = unless_answered(operator, state.auth.describe(&operator)).await?;
        if account.flags.contains(Flags::DISABLED) {
            end_session(&state.sessions, jar);
            return Ok(None);
        }
        let requester = Requester::logged_in(operator, account.roles);
        Ok(Some(Self { operator, requester }))
    }
}

impl FromRequestParts<WebMailState> for Caller {
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &WebMailState,
    ) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_headers(&parts.headers);
        match Self::of(state, &jar, &parts.uri).await {
            Ok(Some(caller)) => Ok(caller),
            Ok(None) if parts.method == axum::http::Method::GET => {
                Err(pages::page_login(&state.node_id, Some("Session expired")).into_response())
            }
            Ok(None) => Err(Redirect::to("/webmail/login").into_response()),
            Err(Unanswered) => Err(StatusCode::SERVICE_UNAVAILABLE.into_response()),
        }
    }
}

/// The caller's mailbox: the BBS opened as that user.
struct Mailbox {
    caller: station::Callsign,
    requester: Requester,
    messages: messagesd_client::message::Handle,
    forward: messagesd_client::forward::Handle,
    clock: urf::time::Clock,
}

impl FromRequestParts<WebMailState> for Mailbox {
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &WebMailState,
    ) -> Result<Self, Self::Rejection> {
        let Caller { operator, requester } = Caller::from_request_parts(parts, state).await?;
        let Some(forward) = state.forward.clone() else {
            return Err(no_bbs(&state.node_id).into_response());
        };
        Ok(Self {
            caller: operator,
            requester,
            messages: state.messages.clone(),
            forward,
            clock: state.clock.clone(),
        })
    }
}

impl Mailbox {
    async fn select(
        &self,
        which: &message::Selection,
    ) -> Result<Vec<message::Entry>, messagesd_client::Error> {
        let scope = Scope { requester: self.requester, killed: which.killed() };
        self.messages.select(which, &scope).await
    }

    async fn read(&self, name: &message::Name) -> Result<MessageContent, messagesd_client::Error> {
        let read = self.messages.read(name, self.requester).await?;
        if let Err(e) = self.messages.mark_shown(name, self.clock.now(), self.requester).await {
            log::warn!("webmail: marking message {name} read by {}: {e}", self.caller);
        }
        Ok(read)
    }

    async fn stored(&self, id: message::Id) {
        if let Err(e) = self.messages.mark_sent(id, &self.caller).await {
            log::warn!("webmail: marking message {id} seen by {}, who sent it: {e}", self.caller);
        }
        if let Err(e) = self.forward.route_pending().await {
            log::warn!("webmail: message stored but the forward task did not answer: {e}");
        }
    }
}

fn session_cookie(key: String, secure: bool) -> Cookie<'static> {
    Cookie::build((SESSION_COOKIE, key))
        .path("/webmail")
        .http_only(true)
        .same_site(SameSite::Strict)
        .secure(secure)
        .build()
}

// -- Route handlers --

async fn handle_root() -> Redirect {
    Redirect::to("/webmail/login")
}

async fn handle_login_page(State(state): State<WebMailState>) -> Html {
    let call = state.node_id;
    pages::page_login(&call, None)
}

/// The fields of the login form.
#[derive(serde::Deserialize)]
struct LoginForm {
    call: String,
    password: String,
}

async fn handle_login_submit(
    State(state): State<WebMailState>,
    ConnectInfo(arrived): ConnectInfo<Arrived>,
    jar: CookieJar,
    axum::Form(form): axum::Form<LoginForm>,
) -> impl IntoResponse {
    let node_id = &state.node_id;
    let call = form.call.trim();
    let password = form.password.clone();

    if call.is_empty() {
        return pages::page_login(node_id, Some("Callsign is required")).into_response();
    }

    // Verify credentials via the unified auth service.
    let Ok(operator) = urf::station::Callsign::new(call) else {
        return pages::page_login(node_id, Some("Invalid callsign or password")).into_response();
    };
    let checked = state.auth.log_in("WebMail", &operator, &password);
    match unless_answered(operator, checked).await {
        Ok(Ok(_)) => {
            let _ = state.profiles.record_login(&operator, state.clock.now()).await;
            let session_key = if let Ok(mut store) = state.sessions.lock() {
                store.expire();
                store.create(&operator)
            } else {
                return pages::page_login(node_id, Some("Internal server error")).into_response();
            };
            let jar = jar.add(session_cookie(session_key, arrived.secure));
            (jar, Redirect::to("/webmail/list")).into_response()
        }
        Ok(Err(userd_client::auth::Refused::Disabled)) => {
            pages::page_login(node_id, Some("Account is disabled")).into_response()
        }
        Ok(Err(userd_client::auth::Refused::WrongPassword)) => {
            pages::page_login(node_id, Some("Invalid callsign or password")).into_response()
        }
        Err(Unanswered) => {
            let page = pages::page_login(node_id, Some("Nobody can log in now; try again later"));
            (StatusCode::SERVICE_UNAVAILABLE, page).into_response()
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
    r#type: pages::ListFilter,
}

fn default_page() -> u32 {
    1
}

async fn handle_list(
    State(state): State<WebMailState>,
    mailbox: Mailbox,
    headers: HeaderMap,
    Query(params): Query<ListParams>,
) -> Result<Html, Error> {
    listed(&state, &mailbox, &headers, params, pages::Place::Messages).await
}

async fn handle_sent(
    State(state): State<WebMailState>,
    mailbox: Mailbox,
    headers: HeaderMap,
    Query(params): Query<ListParams>,
) -> Result<Html, Error> {
    listed(&state, &mailbox, &headers, params, pages::Place::Sent).await
}

async fn listed(
    state: &WebMailState,
    mailbox: &Mailbox,
    headers: &HeaderMap,
    ListParams { page, filter, r#type: kind }: ListParams,
    place: pages::Place,
) -> Result<Html, Error> {
    let caller = &mailbox.caller;
    let which = match place {
        pages::Place::Messages => message::Selection::All,
        pages::Place::Sent => message::Selection::Area(message::Area::sent_by(caller)),
    };
    let all = mailbox.select(&which).await?;

    let visible: Vec<&message::Entry> = all
        .iter()
        .rev()
        .filter(|entry| kind.admits(&entry.header, caller.as_str()))
        .filter(|message::Entry { header: h, .. }| {
            if filter.is_empty() {
                true
            } else {
                let f = filter.to_ascii_uppercase();
                h.from.to_string().to_ascii_uppercase().contains(&f)
                    || h.dst.to_string().to_ascii_uppercase().contains(&f)
            }
        })
        .collect();

    let total_count = visible.len();
    let total_pages = if total_count == 0 {
        1
    } else {
        u32::try_from(total_count.div_ceil(PAGE_SIZE)).unwrap_or(u32::MAX)
    };
    let page = page.clamp(1, total_pages);
    let skip = ((page - 1) as usize) * PAGE_SIZE;

    let entries: Vec<&message::Entry> =
        visible.iter().copied().skip(skip).take(PAGE_SIZE).collect();

    let listing = pages::Listing {
        place,
        entries: &entries,
        page,
        pages: total_pages,
        filter: &filter,
        kind,
    };
    Ok(if is_htmx(headers) {
        pages::list_content(&listing)
    } else {
        pages::page_list(&state.node_id, &listing)
    })
}

async fn handle_read(
    State(state): State<WebMailState>,
    mailbox: Mailbox,
    Path(name): Path<message::Name>,
) -> Result<Html, Error> {
    let call = &state.node_id;
    let content = match mailbox.read(&name).await {
        Ok(content) => content,
        Err(why) => return refused(call, why, "read"),
    };
    let att_names: Vec<String> =
        content.header.attachments.iter().map(|a| a.name.to_string()).collect();

    let area = &content.name.area;
    let beside = match area.owner() {
        Some(_) => message::Selection::Area(area.clone()),
        None => message::Selection::All,
    };
    let visible: Vec<message::Name> =
        mailbox.select(&beside).await?.into_iter().rev().map(|entry| entry.name).collect();
    let pos = visible.iter().position(|name| *name == content.name);
    let prev = pos.and_then(|p| visible.get(p.checked_sub(1)?));
    let next = pos.and_then(|p| visible.get(p + 1));

    Ok(pages::page_read(call, &content, &att_names, prev, next))
}

/// Serve attachment file downloads.
async fn handle_attachment(
    mailbox: Mailbox,
    Path((idx, name)): Path<(usize, message::Name)>,
) -> Result<impl IntoResponse, Error> {
    let AttachmentContent { descriptor, bytes } =
        mailbox.messages.attachment(&name, idx, mailbox.requester).await?;
    let content_type = descriptor.content_type;
    let name = descriptor.name;

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        content_type.parse().unwrap_or_else(|_| "application/octet-stream".parse().unwrap()),
    );
    resp_headers.insert(header::CONTENT_DISPOSITION, crate::attachment_disposition(name.as_str()));

    Ok((resp_headers, Body::from(bytes)).into_response())
}

async fn handle_compose_page(
    State(state): State<WebMailState>,
    _caller: Caller,
) -> Result<Html, Error> {
    Ok(pages::page_compose(&state.node_id, "", "", "", None, message::Type::Personal, ""))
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
    attachments: Vec<urf_mail::Attachment>,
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
            // LinBPQ's form uses myFile[] for multiple files; we accept
            // both "attachment" and "attachment[]".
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

                fields.attachments.push(urf_mail::Attachment::new(
                    file_name.into(),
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

fn addressed(to: &str) -> Result<message::Destination, String> {
    if to.trim().is_empty() {
        return Err("Recipient (To) is required".to_owned());
    }
    message::Destination::parse(to).map_err(|e| e.to_string())
}

fn given_bid(text: &str) -> Result<Option<message::Bid>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    message::Bid::new(text)
        .map(Some)
        .ok_or_else(|| "A BID is at most twelve characters and has no spaces".to_owned())
}

fn guessed_kind(dst: &message::Destination) -> message::Type {
    match dst {
        // If the form did not say, guess that a short name with only
        // letters is a bulletin category.
        message::Destination::Station { to, .. }
            if to.len() <= 6
                && to.chars().all(|c| c.is_ascii_uppercase())
                && !to.contains(|c: char| c.is_ascii_digit() || c == '-') =>
        {
            message::Type::Bulletin
        }
        _ => message::Type::Personal,
    }
}

async fn handle_compose_submit(
    State(state): State<WebMailState>,
    mailbox: Mailbox,
    multipart: Multipart,
) -> Result<impl IntoResponse, Error> {
    let fields = match parse_compose_multipart(multipart).await {
        Ok(f) => f,
        Err(e) => {
            let call = &state.node_id;
            return Ok(pages::page_error(call, &e.to_string()).into_response());
        }
    };

    let named = addressed(&fields.to).and_then(|dst| Ok((dst, given_bid(&fields.bid)?)));
    let (dst, bid) = match named {
        Ok(named) => named,
        Err(why) => return Ok(pages::page_error(&state.node_id, &why).into_response()),
    };

    let delivery = urf_mail::Delivery {
        // Use the type from the form, or guess it from the recipient.
        msg_type: fields.msg_type.unwrap_or_else(|| guessed_kind(&dst)),
        from: (&mailbox.caller).into(),
        dst,
        bid,
        subject: fields.subject.into(),
        body: fields.body.into(),
        attachments: fields.attachments,
    };
    let why = match mailbox.messages.submit(delivery).await {
        Ok(Accepted::Stored(id) | Accepted::Held(id)) => {
            mailbox.stored(id).await;
            return Ok(Redirect::to("/webmail/list").into_response());
        }
        Err(Rejection::Filtered) => "The message was rejected by a filter".to_owned(),
        Err(Rejection::NoGateway) => "Internet mail is not configured on this BBS".to_owned(),
        Err(rejection) => rejection.to_string(),
    };
    Ok(pages::page_error(&state.node_id, &why).into_response())
}

async fn handle_reply(
    State(state): State<WebMailState>,
    mailbox: Mailbox,
    Path(name): Path<message::Name>,
) -> Result<Html, Error> {
    let call = &state.node_id;
    let content = match mailbox.read(&name).await {
        Ok(content) => content,
        Err(why) => return refused(call, why, "read"),
    };
    let header = &content.header;
    let quoted: String =
        content.text().lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n");

    let reply_to = if header.from.is(&mailbox.caller) {
        header.dst.to_string()
    } else {
        header.from.to_string()
    };

    let subject = prefixed(header.subject.as_str(), "Re:");

    Ok(pages::page_compose(
        call,
        &reply_to,
        &subject,
        &quoted,
        Some(header.id),
        message::Type::Personal,
        "",
    ))
}

/// Forward a message — pre-fills compose with original body and "FW:" subject.
async fn handle_forward(
    State(state): State<WebMailState>,
    mailbox: Mailbox,
    Path(name): Path<message::Name>,
) -> Result<Html, Error> {
    let call = &state.node_id;
    let content = match mailbox.read(&name).await {
        Ok(content) => content,
        Err(why) => return refused(call, why, "read"),
    };
    let header = &content.header;
    let fwd_body = format!(
        "---- Forwarded message from {} ----\n{}\n---- End forwarded message ----",
        header.from,
        content.text(),
    );

    let subject = prefixed(header.subject.as_str(), "FW:");

    Ok(pages::page_compose(call, "", &subject, &fwd_body, None, header.msg_type, ""))
}

/// Display a message as raw text (no HTML formatting).
async fn handle_display_text(
    mailbox: Mailbox,
    Path(name): Path<message::Name>,
) -> Result<impl IntoResponse, Error> {
    let content = mailbox.read(&name).await?;
    let header = &content.header;
    let text = format!(
        "From: {}\r\nTo: {}\r\nSubject: {}\r\nType: {}\r\nDate: {}\r\n\r\n{}",
        header.from,
        header.dst,
        header.subject,
        header.msg_type,
        pages::date(header.created),
        content.text(),
    );

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(header::CONTENT_TYPE, "text/plain; charset=utf-8".parse().unwrap());
    Ok((resp_headers, text))
}

async fn handle_delete(
    State(state): State<WebMailState>,
    mailbox: Mailbox,
    headers: HeaderMap,
    Path(name): Path<message::Name>,
) -> Result<impl IntoResponse, Error> {
    let htmx = is_htmx(&headers);
    let call = &state.node_id;
    match mailbox.messages.kill_message(name, mailbox.requester).await {
        Ok(()) => {
            if htmx {
                Ok("".into_response())
            } else {
                Ok(Redirect::to("/webmail/list").into_response())
            }
        }
        Err(why) => Ok(refused(call, why, "delete")?.into_response()),
    }
}

async fn handle_logout(State(state): State<WebMailState>, jar: CookieJar) -> impl IntoResponse {
    end_session(&state.sessions, &jar);
    let jar = jar.remove(Cookie::build(SESSION_COOKIE).path("/webmail"));
    (jar, Redirect::to("/webmail/login"))
}

/// Serve the WebMail JavaScript file (auto-refresh, window helpers).
async fn handle_webscript_js() -> impl IntoResponse {
    let js = r"// WebMail client-side helpers
// Auto-refresh the message list every 300 seconds.
(function() {
    if (/^\/webmail\/(list|sent)$/.test(window.location.pathname)) {
        setTimeout(function() {
            const marked = new URL(window.location.href);
            marked.searchParams.set('reload', '1');
            window.location.replace(marked);
        }, 300000);
    }
})();

// Navigate to compose page.
function newmsg() {
    window.location.href = '/webmail/compose';
}

// Navigate to reply page for a given message.
function replyMsg(area, number) {
    window.location.href =
        '/webmail/reply' + area.split('/').map(encodeURIComponent).join('/') + '/' + number;
}
";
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
    match Caller::of(&state, &jar, request.uri()).await {
        Ok(Some(_)) => next.run(request).await,
        Ok(None) => StatusCode::UNAUTHORIZED.into_response(),
        Err(Unanswered) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

#[cfg(all(test, webd_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
