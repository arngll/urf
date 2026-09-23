// SPDX-License-Identifier: MIT

//! SMTP server state machine — pure logic, no I/O.
//!
//! Implements a minimal SMTP server (RFC 5321) with AUTH LOGIN (RFC 4954)
//! for receiving messages. Callsigns are extracted from email addresses
//! by stripping the `@domain` portion.
//!
//! ## Supported commands
//!
//! EHLO, HELO, AUTH LOGIN, MAIL FROM, RCPT TO, DATA, RSET, NOOP, QUIT.

/// SMTP session states.
#[derive(Debug, PartialEq)]
pub(crate) enum State {
    /// Waiting for connection (send greeting).
    Init,
    /// Ready for commands (post-EHLO).
    Ready,
    /// AUTH LOGIN: waiting for base64-encoded username.
    AuthUser,
    /// AUTH LOGIN: waiting for base64-encoded password.
    AuthPass(String),
    /// MAIL FROM received, collecting recipients.
    MailFrom(String),
    /// At least one RCPT TO received.
    RcptTo { from: String, to: Vec<String> },
    /// DATA mode: collecting message lines until lone ".".
    Data { from: String, to: Vec<String>, lines: Vec<String> },
}

/// Actions produced by the SMTP session for the caller to handle.
#[derive(Debug, PartialEq)]
pub(crate) enum Response {
    /// Send a reply line to the client.
    Reply(String),
    /// Verify credentials with the server wiring layer.
    VerifyAuth { username: String, password: String },
    /// Store a complete message.
    StoreMessage { from: String, to: Vec<String>, subject: String, body: String },
    /// Close the connection.
    Close,
}

/// An SMTP session state machine.
pub(crate) struct Session {
    state: State,
    /// Node callsign (used in greeting).
    node_id: String,
    /// Authenticated callsign (None until AUTH succeeds).
    authenticated_call: Option<station::Callsign>,
}

/// Extract a callsign from an email address or angle-bracket form.
///
/// `"<N7LEM@bbs.ampr.org>"` → `"N7LEM"`
/// `"N7LEM"` → `"N7LEM"`
/// `"n7lem@example.com"` → `"N7LEM"`
pub(crate) fn extract_callsign(addr: &str) -> String {
    let s = addr.trim();
    // Strip angle brackets
    let s = s.strip_prefix('<').unwrap_or(s);
    let s = s.strip_suffix('>').unwrap_or(s);
    // Strip @domain
    let s = if let Some(at_pos) = s.find('@') { &s[..at_pos] } else { s };
    s.to_ascii_uppercase()
}

impl Session {
    pub(crate) fn new(node_id: &str) -> Self {
        Self { state: State::Init, node_id: node_id.to_string(), authenticated_call: None }
    }

    /// Get the current state.
    #[cfg(test)]
    pub(crate) fn state(&self) -> &State {
        &self.state
    }

    /// Get the authenticated callsign (if any).
    #[cfg(test)]
    pub(crate) fn authenticated_call(&self) -> Option<&str> {
        self.authenticated_call.as_ref().map(station::Callsign::as_str)
    }

    /// Called when a client connects. Returns the greeting.
    pub(crate) fn on_connect(&mut self) -> Vec<Response> {
        self.state = State::Init;
        vec![Response::Reply(format!("220 {} noded SMTP Service Ready", self.node_id))]
    }

    /// Process one line of input from the client.
    pub(crate) fn process_line(&mut self, line: &str) -> Vec<Response> {
        match &self.state {
            State::Init | State::Ready | State::MailFrom(_) | State::RcptTo { .. } => {
                self.command(line)
            }
            State::AuthUser => self.handle_auth_user(line),
            State::AuthPass(_) => self.handle_auth_pass(line),
            State::Data { .. } => self.handle_data_line(line),
        }
    }

    fn command(&mut self, line: &str) -> Vec<Response> {
        use smtp_proto::Error;
        let mut receiver = smtp_proto::request::receiver::RequestReceiver::default();
        let bytes = format!("{line}\r\n");
        match receiver.ingest(&mut bytes.as_bytes().iter()) {
            Ok(request) => self.on_request(request),
            Err(Error::NeedsMoreData { .. }) => Vec::new(),
            Err(Error::UnknownCommand) => vec![Response::Reply("500 Unknown command".into())],
            Err(
                Error::InvalidSenderAddress
                | Error::InvalidRecipientAddress
                | Error::SyntaxError { .. }
                | Error::InvalidParameter { .. }
                | Error::UnsupportedParameter { .. },
            ) => vec![Response::Reply("501 Syntax error in parameters or arguments".into())],
            Err(Error::ResponseTooLong | Error::InvalidResponse { .. }) => {
                vec![Response::Reply("500 Syntax error".into())]
            }
        }
    }

    /// Process a typed SMTP request parsed by `smtp-proto`.
    ///
    /// Handles command-mode requests (EHLO, MAIL FROM, RCPT TO, DATA,
    /// AUTH, RSET, NOOP, QUIT). DATA body collection and AUTH
    /// challenge-response remain in [`Self::process_line`].
    fn on_request(&mut self, req: smtp_proto::Request<Cow<'_, str>>) -> Vec<Response> {
        use smtp_proto::Request;

        match req {
            Request::Ehlo { host: _ } | Request::Helo { host: _ } => {
                self.state = State::Ready;
                vec![
                    Response::Reply(format!("250-{} Hello", self.node_id)),
                    Response::Reply("250-AUTH LOGIN".into()),
                    Response::Reply("250 OK".into()),
                ]
            }
            Request::Auth { mechanism: _, initial_response: _ } => {
                self.state = State::AuthUser;
                // 334 VXNlcm5hbWU6 = base64("Username:")
                vec![Response::Reply("334 VXNlcm5hbWU6".into())]
            }
            Request::Mail { from } => {
                let Some(login) = &self.authenticated_call else {
                    return vec![Response::Reply("530 Authentication required".into())];
                };
                let call = extract_callsign(&from.address);
                if !call.eq_ignore_ascii_case(login.as_str()) {
                    return vec![Response::Reply(format!("553 {call} is not your callsign"))];
                }
                self.state = State::MailFrom(login.as_str().to_owned());
                vec![Response::Reply("250 OK".into())]
            }
            Request::Rcpt { to } => {
                let call = extract_callsign(&to.address);
                match std::mem::replace(&mut self.state, State::Ready) {
                    State::MailFrom(from) => {
                        self.state = State::RcptTo { from, to: vec![call] };
                        vec![Response::Reply("250 OK".into())]
                    }
                    State::RcptTo { from, mut to } => {
                        to.push(call);
                        self.state = State::RcptTo { from, to };
                        vec![Response::Reply("250 OK".into())]
                    }
                    other => {
                        self.state = other;
                        vec![Response::Reply("503 Bad sequence of commands".into())]
                    }
                }
            }
            Request::Data => match std::mem::replace(&mut self.state, State::Ready) {
                State::RcptTo { from, to } => {
                    self.state = State::Data { from, to, lines: Vec::new() };
                    vec![Response::Reply("354 Start mail input; end with <CRLF>.<CRLF>".into())]
                }
                other => {
                    self.state = other;
                    vec![Response::Reply("503 Bad sequence of commands".into())]
                }
            },
            Request::Rset => {
                self.state = State::Ready;
                vec![Response::Reply("250 OK".into())]
            }
            Request::Noop { .. } => vec![Response::Reply("250 OK".into())],
            Request::Quit => vec![
                Response::Reply(format!("221 {} closing connection", self.node_id)),
                Response::Close,
            ],
            Request::Vrfy { .. }
            | Request::Expn { .. }
            | Request::Help { .. }
            | Request::Lhlo { .. }
            | Request::Bdat { .. }
            | Request::Etrn { .. }
            | Request::Atrn { .. }
            | Request::Burl { .. } => {
                vec![Response::Reply("502 Command not implemented".into())]
            }
            Request::StartTls => {
                vec![Response::Reply("502 STARTTLS not supported".into())]
            }
        }
    }

    fn handle_auth_user(&mut self, line: &str) -> Vec<Response> {
        use base64::Engine;
        let Some(decoded) = base64::engine::general_purpose::STANDARD
            .decode(line.trim())
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
        else {
            self.state = State::Ready;
            return vec![Response::Reply("501 Invalid base64".into())];
        };
        self.state = State::AuthPass(decoded);
        // 334 UGFzc3dvcmQ6 = base64("Password:")
        vec![Response::Reply("334 UGFzc3dvcmQ6".into())]
    }

    fn handle_auth_pass(&mut self, line: &str) -> Vec<Response> {
        use base64::Engine;
        let State::AuthPass(username) = std::mem::replace(&mut self.state, State::Ready) else {
            unreachable!()
        };

        let Some(password) = base64::engine::general_purpose::STANDARD
            .decode(line.trim())
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
        else {
            return vec![Response::Reply("501 Invalid base64".into())];
        };

        if username.is_empty() || password.is_empty() {
            return vec![Response::Reply("535 Authentication failed".into())];
        }

        // Return VerifyAuth for the server wiring layer to check credentials.
        // The caller must then call confirm_auth() with the result.
        vec![Response::VerifyAuth { username: username.to_ascii_uppercase(), password }]
    }

    /// Confirm or reject authentication after VerifyAuth.
    ///
    /// Called by the server wiring layer after checking credentials.
    pub(crate) fn confirm_auth(&mut self, proved: Option<&station::Callsign>) -> Vec<Response> {
        match proved {
            Some(operator) => {
                self.authenticated_call = Some(operator.clone());
                vec![Response::Reply("235 Authentication successful".into())]
            }
            None => vec![Response::Reply("535 Authentication failed".into())],
        }
    }

    fn handle_data_line(&mut self, line: &str) -> Vec<Response> {
        if line.trim() == "." {
            // End of data — extract the message
            match std::mem::replace(&mut self.state, State::Ready) {
                State::Data { from, to, lines } => {
                    let (subject, body) = parse_email_data(&lines);
                    vec![Response::StoreMessage { from, to, subject, body }]
                }
                _ => unreachable!(),
            }
        } else {
            // Accumulate line
            if let State::Data { lines, .. } = &mut self.state {
                // Dot-unstuffing: line starting with ".." → "."
                if let Some(rest) = line.strip_prefix("..") {
                    lines.push(format!(".{rest}"));
                } else {
                    lines.push(line.to_string());
                }
            }
            Vec::new()
        }
    }
}

/// Parse collected DATA lines into (subject, body).
///
/// Extracts `Subject:` from email headers. Body starts after the first
/// blank line.
fn parse_email_data(lines: &[String]) -> (String, String) {
    let text = lines.join("\n");
    let mut input = text.as_str();
    let headers: Vec<&str> = repeat(
        0..,
        terminated(take_till::<_, _, ContextError>(1.., '\n'), alt(('\n'.void(), eof.void()))),
    )
    .parse_next(&mut input)
    .unwrap_or_default();
    let blank = opt::<_, _, ContextError, _>('\n').parse_next(&mut input).unwrap_or(None);
    let subject = headers
        .iter()
        .find_map(|header| {
            preceded(Caseless("Subject:"), rest::<_, ContextError>).parse(*header).ok()
        })
        .map(|subject| subject.trim().to_owned())
        .unwrap_or_default();
    if blank.is_none() && subject.is_empty() {
        return (String::new(), text);
    }
    (subject, input.to_owned())
}

// --- Server wiring ---

use std::borrow::Cow;
use winnow::ascii::Caseless;
use winnow::combinator::{alt, eof, opt, preceded, repeat, terminated};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::{rest, take_till};

use futures_util::StreamExt;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::codec::{Framed, LinesCodec};
use tokio_util::sync::CancellationToken;

use crate::core::services::forward::ForwardHandle;
use crate::types::{message, station};

use crate::apps::auth;
use crate::apps::serve;
use crate::apps::tls::TlsState;

/// Start the SMTP server as a background tokio task.
pub async fn start_smtp_server(
    addr: std::net::SocketAddr,
    auth: auth::AuthService,
    node_id: station::Id,
    forward: Option<ForwardHandle>,
    cancel: CancellationToken,
    tls: Option<TlsState>,
) -> Result<JoinHandle<()>, std::io::Error> {
    let listener = TcpListener::bind(addr).await?;
    let scheme = if tls.is_some() { "SMTPS" } else { "SMTP" };
    log::info!("{scheme} server listening on {}", listener.local_addr().unwrap_or(addr));

    Ok(serve::connections(listener, scheme, cancel, tls, move |stream, _addr| {
        let auth = auth.clone();
        let node_id = node_id.clone();
        let forward = forward.clone();
        async move { handle_smtp_connection(stream, &auth, &node_id, forward.as_ref()).await }
    }))
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Line(#[from] tokio_util::codec::LinesCodecError),
}

async fn handle_smtp_connection<S>(
    stream: S,
    auth: &auth::AuthService,
    node_id: &station::Id,
    forward: Option<&ForwardHandle>,
) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut session = Session::new(&node_id.to_string());

    // Send greeting
    let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(4096));
    let actions = session.on_connect();
    send_smtp_responses(framed.get_mut(), &actions).await?;

    while let Some(result) = framed.next().await {
        let line = result?;
        let actions = session.process_line(&line);
        execute_smtp_actions(framed.get_mut(), &mut session, &actions, auth, node_id, forward)
            .await?;
    }

    Ok(())
}

async fn send_smtp_responses<S>(stream: &mut S, actions: &[Response]) -> Result<(), std::io::Error>
where
    S: AsyncWrite + Unpin,
{
    for action in actions {
        if let Response::Reply(text) = action {
            stream.write_all(format!("{text}\r\n").as_bytes()).await?;
        }
    }
    Ok(())
}

/// Execute SMTP response actions, handling side-effects for VerifyAuth and
/// StoreMessage in addition to sending Reply text.
async fn execute_smtp_actions<S>(
    stream: &mut S,
    session: &mut Session,
    actions: &[Response],
    auth: &auth::AuthService,
    node_id: &station::Id,
    forward: Option<&ForwardHandle>,
) -> Result<(), Error>
where
    S: AsyncWrite + Unpin,
{
    for action in actions {
        match action {
            Response::Reply(text) => {
                stream.write_all(format!("{text}\r\n").as_bytes()).await?;
            }
            Response::VerifyAuth { username, password } => {
                let operator = crate::types::station::Callsign::new(username);
                let accepted = match &operator {
                    Err(_) => false,
                    Ok(operator) => matches!(
                        auth.verify_password(operator, password).await,
                        crate::identity::Verified::Authenticated { .. }
                    ),
                };

                if accepted {
                    log::info!("SMTP: auth success for {username}");
                } else {
                    log::info!("SMTP: auth failed for {username}");
                }
                let confirm_actions =
                    session.confirm_auth(operator.as_ref().ok().filter(|_| accepted));
                send_smtp_responses(stream, &confirm_actions).await?;
            }
            Response::StoreMessage { from, to, subject, body } => {
                log::debug!("SMTP: message from {from} to {to:?} subject={subject:?}");
                let Some(fwd) = forward else {
                    stream.write_all(b"451 Forwarding not configured\r\n").await?;
                    continue;
                };
                let received_at = jiff::Timestamp::now();
                let body = bytes::Bytes::copy_from_slice(body.as_bytes());
                let mut succeeded = 0u32;
                let mut failed_recipients = Vec::new();
                for (idx, recipient) in to.iter().enumerate() {
                    let bid = bid(node_id, received_at, idx);
                    let delivery = crate::mail::Delivery {
                        msg_type: message::Type::Personal,
                        from: from.clone(),
                        to: recipient.clone(),
                        at_bbs: String::new(),
                        bid,
                        subject: subject.clone(),
                        body: body.clone(),
                        attachments: Vec::new(),
                    };
                    if let Err(e) = fwd.receive_message(delivery).await {
                        log::error!("SMTP: failed to forward message to {recipient}: {e}");
                        failed_recipients.push(recipient.as_str());
                    } else {
                        succeeded += 1;
                    }
                }
                if succeeded > 0 {
                    // At least one recipient was delivered.  Respond 250
                    // so the client does not retry already-committed
                    // messages.  BID dedup handles retries safely.
                    if !failed_recipients.is_empty() {
                        log::warn!(
                            "SMTP: partial delivery — {succeeded} OK, {} failed: {}",
                            failed_recipients.len(),
                            failed_recipients.join(", "),
                        );
                    }
                    stream.write_all(b"250 OK Message accepted\r\n").await?;
                } else {
                    // Nothing was committed — safe for the client to retry.
                    stream
                        .write_all(b"451 Requested action aborted: local error in processing\r\n")
                        .await?;
                }
            }
            Response::Close => {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn bid(node: &station::Id, at: jiff::Timestamp, idx: usize) -> String {
    format!("{node}_SMTP_{}_{idx}", at.as_millisecond())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    #[test]
    fn a_received_messages_bid_names_the_station_the_millisecond_and_the_recipient() {
        let node = station::Id::parse("N7LEM").unwrap();
        assert_eq!(
            bid(&node, jiff::Timestamp::constant(1_700_000_000, 500_000_000), 2),
            "N7LEM_SMTP_1700000000500_2"
        );
    }

    fn b64(input: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(input)
    }

    fn reply(text: &str) -> Vec<Response> {
        vec![Response::Reply(text.to_owned())]
    }

    fn sysop() -> station::Callsign {
        station::Callsign::new("SYSOP").unwrap()
    }

    fn connected() -> Session {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");
        session
    }

    fn authenticated() -> Session {
        let mut session = connected();
        assert_eq!(session.process_line("AUTH LOGIN"), reply("334 VXNlcm5hbWU6"));
        assert_eq!(session.process_line(&b64(b"sysop")), reply("334 UGFzc3dvcmQ6"));
        assert_eq!(
            session.process_line(&b64(b"secret")),
            vec![Response::VerifyAuth { username: "SYSOP".into(), password: "secret".into() }]
        );
        assert_eq!(session.confirm_auth(Some(&sysop())), reply("235 Authentication successful"));
        session
    }

    #[test]
    fn the_greeting_names_the_node() {
        let mut session = Session::new("N7LEM");
        assert_eq!(session.on_connect(), reply("220 N7LEM noded SMTP Service Ready"));
    }

    #[test]
    fn ehlo_offers_auth_login_in_any_case() {
        for hello in ["EHLO client.local", "ehlo client.local", "HELO client.local"] {
            let mut session = Session::new("N7LEM");
            session.on_connect();
            assert_eq!(
                session.process_line(hello),
                vec![
                    Response::Reply("250-N7LEM Hello".into()),
                    Response::Reply("250-AUTH LOGIN".into()),
                    Response::Reply("250 OK".into()),
                ],
                "{hello}"
            );
            assert_eq!(*session.state(), State::Ready);
        }
    }

    #[test]
    fn auth_login_asks_for_the_name_then_the_password_then_has_them_verified() {
        let mut session = connected();
        assert_eq!(session.process_line("AUTH LOGIN"), reply("334 VXNlcm5hbWU6"));
        assert_eq!(*session.state(), State::AuthUser);
        assert_eq!(session.process_line(&b64(b"sysop")), reply("334 UGFzc3dvcmQ6"));
        assert_eq!(
            session.process_line(&b64(b"secret")),
            vec![Response::VerifyAuth { username: "SYSOP".into(), password: "secret".into() }]
        );
        assert_eq!(session.confirm_auth(Some(&sysop())), reply("235 Authentication successful"));
        assert_eq!(session.authenticated_call(), Some("SYSOP"));
        assert_eq!(*session.state(), State::Ready);
    }

    #[test]
    fn an_empty_name_or_password_fails_before_anything_is_verified() {
        let mut session = connected();
        session.process_line("AUTH LOGIN");
        assert_eq!(session.process_line(&b64(b"")), reply("334 UGFzc3dvcmQ6"));
        assert_eq!(session.process_line(&b64(b"")), reply("535 Authentication failed"));
    }

    #[test]
    fn what_is_not_base64_is_a_501() {
        let mut session = connected();
        session.process_line("AUTH LOGIN");
        assert_eq!(session.process_line("not base64!"), reply("501 Invalid base64"));
        assert_eq!(*session.state(), State::Ready);
    }

    #[test]
    fn a_login_the_station_refuses_is_535() {
        let mut session = connected();
        session.process_line("AUTH LOGIN");
        session.process_line(&b64(b"sysop"));
        assert_eq!(
            session.process_line(&b64(b"wrongpass")),
            vec![Response::VerifyAuth { username: "SYSOP".into(), password: "wrongpass".into() }]
        );
        assert_eq!(session.confirm_auth(None), reply("535 Authentication failed"));
        assert_eq!(session.authenticated_call(), None);
    }

    #[test]
    fn mail_from_needs_a_login() {
        let mut session = connected();
        assert_eq!(
            session.process_line("MAIL FROM:<sysop@bbs.local>"),
            reply("530 Authentication required")
        );
    }

    #[test]
    fn the_sender_is_the_login_and_no_one_else() {
        let mut session = authenticated();
        assert_eq!(
            session.process_line("MAIL FROM:<n7lem@bbs.local>"),
            reply("553 N7LEM is not your callsign")
        );
        assert_eq!(session.process_line("MAIL FROM:<Sysop@bbs.local>"), reply("250 OK"));
        session.process_line("RCPT TO:<vk2dot@bbs.local>");
        session.process_line("DATA");
        session.process_line("Subject: Test");
        session.process_line("");
        session.process_line("Body text");
        assert_eq!(
            session.process_line("."),
            vec![Response::StoreMessage {
                from: "SYSOP".into(),
                to: vec!["VK2DOT".into()],
                subject: "Test".into(),
                body: "Body text".into(),
            }]
        );
    }

    #[test]
    fn a_command_smtp_proto_does_not_know_is_500_and_bad_arguments_are_501() {
        let mut session = authenticated();
        assert_eq!(session.process_line("FROB"), reply("500 Unknown command"));
        assert_eq!(
            session.process_line("MAIL FROM:<sysop"),
            reply("501 Syntax error in parameters or arguments")
        );
        assert_eq!(session.process_line("BDAT 12"), reply("502 Command not implemented"));
        assert_eq!(session.process_line("STARTTLS"), reply("502 STARTTLS not supported"));
    }

    #[test]
    fn recipients_accumulate_until_data() {
        let mut session = authenticated();
        assert_eq!(session.process_line("MAIL FROM:<sysop@bbs.local>"), reply("250 OK"));
        assert_eq!(session.process_line("RCPT TO:<vk2dot@bbs.local>"), reply("250 OK"));
        assert_eq!(session.process_line("RCPT TO:<w1aw@bbs.local>"), reply("250 OK"));
        assert_eq!(
            session.state,
            State::RcptTo { from: "SYSOP".into(), to: vec!["VK2DOT".into(), "W1AW".into()] }
        );
    }

    #[test]
    fn rcpt_and_data_out_of_order_are_503() {
        let mut session = authenticated();
        assert_eq!(
            session.process_line("RCPT TO:<vk2dot@bbs.local>"),
            reply("503 Bad sequence of commands")
        );
        assert_eq!(session.process_line("DATA"), reply("503 Bad sequence of commands"));
    }

    #[test]
    fn the_body_is_collected_silently_and_stored_at_the_dot() {
        let mut session = authenticated();
        session.process_line("MAIL FROM:<sysop@bbs.local>");
        session.process_line("RCPT TO:<vk2dot@bbs.local>");
        assert_eq!(
            session.process_line("DATA"),
            reply("354 Start mail input; end with <CRLF>.<CRLF>")
        );
        for line in ["Subject: Hello World", "", "This is the body", "Second line"] {
            assert_eq!(session.process_line(line), Vec::new(), "{line:?}");
        }
        assert_eq!(
            session.process_line("."),
            vec![Response::StoreMessage {
                from: "SYSOP".into(),
                to: vec!["VK2DOT".into()],
                subject: "Hello World".into(),
                body: "This is the body\nSecond line".into(),
            }]
        );
        assert_eq!(*session.state(), State::Ready);
    }

    #[test]
    fn rset_forgets_the_envelope() {
        let mut session = authenticated();
        session.process_line("MAIL FROM:<sysop@bbs.local>");
        assert_eq!(session.process_line("RSET"), reply("250 OK"));
        assert_eq!(*session.state(), State::Ready);
    }

    #[test]
    fn noop_is_250_and_quit_closes() {
        let mut session = connected();
        assert_eq!(session.process_line("noop"), reply("250 OK"));
        assert_eq!(
            session.process_line("QUIT"),
            vec![Response::Reply("221 N7LEM closing connection".into()), Response::Close]
        );
    }

    #[test]
    fn extract_callsign_variants() {
        assert_eq!(extract_callsign("<N7LEM@bbs.local>"), "N7LEM");
        assert_eq!(extract_callsign("n7lem@example.com"), "N7LEM");
        assert_eq!(extract_callsign("N7LEM"), "N7LEM");
        assert_eq!(extract_callsign("<VK2DOT>"), "VK2DOT");
        assert_eq!(extract_callsign("  w1aw@test  "), "W1AW");
    }

    #[test]
    fn a_leading_double_dot_is_one_dot() {
        let mut session = authenticated();
        session.process_line("MAIL FROM:<sysop@bbs.local>");
        session.process_line("RCPT TO:<dst@test>");
        session.process_line("DATA");
        session.process_line("Subject: Dots");
        session.process_line("");
        session.process_line("..leading dot");
        session.process_line("normal line");
        assert_eq!(
            session.process_line("."),
            vec![Response::StoreMessage {
                from: "SYSOP".into(),
                to: vec!["DST".into()],
                subject: "Dots".into(),
                body: ".leading dot\nnormal line".into(),
            }]
        );
    }
}
