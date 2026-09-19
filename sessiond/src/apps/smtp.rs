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
pub enum State {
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
pub enum Response {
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
pub struct Session {
    state: State,
    /// Node callsign (used in greeting).
    node_id: String,
    /// Authenticated callsign (None until AUTH succeeds).
    authenticated_call: Option<String>,
}

/// Extract a callsign from an email address or angle-bracket form.
///
/// `"<N7LEM@bbs.ampr.org>"` → `"N7LEM"`
/// `"N7LEM"` → `"N7LEM"`
/// `"n7lem@example.com"` → `"N7LEM"`
pub fn extract_callsign(addr: &str) -> String {
    let s = addr.trim();
    // Strip angle brackets
    let s = s.strip_prefix('<').unwrap_or(s);
    let s = s.strip_suffix('>').unwrap_or(s);
    // Strip @domain
    let s = if let Some(at_pos) = s.find('@') { &s[..at_pos] } else { s };
    s.to_ascii_uppercase()
}

impl Session {
    pub fn new(node_id: &str) -> Self {
        Self { state: State::Init, node_id: node_id.to_string(), authenticated_call: None }
    }

    /// Get the current state.
    pub fn state(&self) -> &State {
        &self.state
    }

    /// Get the authenticated callsign (if any).
    pub fn authenticated_call(&self) -> Option<&str> {
        self.authenticated_call.as_deref()
    }

    /// Called when a client connects. Returns the greeting.
    pub fn on_connect(&mut self) -> Vec<Response> {
        self.state = State::Init;
        vec![Response::Reply(format!("220 {} noded SMTP Service Ready", self.node_id,))]
    }

    /// Process one line of input from the client.
    pub fn process_line(&mut self, line: &str) -> Vec<Response> {
        match &self.state {
            State::Init | State::Ready => self.handle_command(line),
            State::AuthUser => self.handle_auth_user(line),
            State::AuthPass(_) => self.handle_auth_pass(line),
            State::MailFrom(_) | State::RcptTo { .. } => self.handle_command(line),
            State::Data { .. } => self.handle_data_line(line),
        }
    }

    fn handle_command(&mut self, line: &str) -> Vec<Response> {
        let line = line.trim();
        let upper = line.to_ascii_uppercase();

        if upper.starts_with("EHLO") || upper.starts_with("HELO") {
            self.state = State::Ready;
            return vec![
                Response::Reply(format!("250-{} Hello", self.node_id)),
                Response::Reply("250-AUTH LOGIN".into()),
                Response::Reply("250 OK".into()),
            ];
        }

        if upper.starts_with("AUTH LOGIN") {
            self.state = State::AuthUser;
            // 334 VXNlcm5hbWU6 = base64("Username:")
            return vec![Response::Reply("334 VXNlcm5hbWU6".into())];
        }

        if upper.starts_with("MAIL FROM:") {
            let Some(login) = &self.authenticated_call else {
                return vec![Response::Reply("530 Authentication required".into())];
            };
            let addr = line[10..].trim();
            let call = extract_callsign(addr);
            if !call.eq_ignore_ascii_case(login) {
                return vec![Response::Reply(format!("553 {call} is not your callsign"))];
            }
            self.state = State::MailFrom(login.to_ascii_uppercase());
            return vec![Response::Reply("250 OK".into())];
        }

        if upper.starts_with("RCPT TO:") {
            let addr = line[8..].trim();
            let call = extract_callsign(addr);

            match std::mem::replace(&mut self.state, State::Ready) {
                State::MailFrom(from) => {
                    self.state = State::RcptTo { from, to: vec![call] };
                    return vec![Response::Reply("250 OK".into())];
                }
                State::RcptTo { from, mut to } => {
                    to.push(call);
                    self.state = State::RcptTo { from, to };
                    return vec![Response::Reply("250 OK".into())];
                }
                other => {
                    self.state = other;
                    return vec![Response::Reply("503 Bad sequence of commands".into())];
                }
            }
        }

        if upper == "DATA" {
            match std::mem::replace(&mut self.state, State::Ready) {
                State::RcptTo { from, to } => {
                    self.state = State::Data { from, to, lines: Vec::new() };
                    return vec![Response::Reply(
                        "354 Start mail input; end with <CRLF>.<CRLF>".into(),
                    )];
                }
                other => {
                    self.state = other;
                    return vec![Response::Reply("503 Bad sequence of commands".into())];
                }
            }
        }

        if upper == "RSET" {
            self.state = State::Ready;
            return vec![Response::Reply("250 OK".into())];
        }

        if upper == "NOOP" {
            return vec![Response::Reply("250 OK".into())];
        }

        if upper == "QUIT" {
            return vec![
                Response::Reply(format!("221 {} closing connection", self.node_id)),
                Response::Close,
            ];
        }

        vec![Response::Reply("500 Unknown command".into())]
    }

    /// Process a typed SMTP request parsed by `smtp-proto`.
    ///
    /// Handles command-mode requests (EHLO, MAIL FROM, RCPT TO, DATA,
    /// AUTH, RSET, NOOP, QUIT). DATA body collection and AUTH
    /// challenge-response remain in [`Self::process_line`].
    pub fn on_request(&mut self, req: smtp_proto::Request<Cow<'_, str>>) -> Vec<Response> {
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
                if self.authenticated_call.is_none() {
                    return vec![Response::Reply("530 Authentication required".into())];
                }
                let call = extract_callsign(&from.address);
                self.state = State::MailFrom(call);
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
            Request::Vrfy { .. } | Request::Expn { .. } | Request::Help { .. } => {
                vec![Response::Reply("502 Command not implemented".into())]
            }
            Request::StartTls => {
                vec![Response::Reply("502 STARTTLS not supported".into())]
            }
            _ => vec![Response::Reply("500 Unknown command".into())],
        }
    }

    fn handle_auth_user(&mut self, line: &str) -> Vec<Response> {
        use base64::Engine;
        let decoded = match base64::engine::general_purpose::STANDARD
            .decode(line.trim())
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
        {
            Some(s) => s,
            None => {
                self.state = State::Ready;
                return vec![Response::Reply("501 Invalid base64".into())];
            }
        };
        self.state = State::AuthPass(decoded);
        // 334 UGFzc3dvcmQ6 = base64("Password:")
        vec![Response::Reply("334 UGFzc3dvcmQ6".into())]
    }

    fn handle_auth_pass(&mut self, line: &str) -> Vec<Response> {
        use base64::Engine;
        let username = match std::mem::replace(&mut self.state, State::Ready) {
            State::AuthPass(u) => u,
            _ => unreachable!(),
        };

        let password = match base64::engine::general_purpose::STANDARD
            .decode(line.trim())
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
        {
            Some(s) => s,
            None => {
                return vec![Response::Reply("501 Invalid base64".into())];
            }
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
    pub fn confirm_auth(&mut self, accepted: bool) -> Vec<Response> {
        if accepted {
            // The username was stored in the VerifyAuth response; caller passes it back.
            // We need to extract it from the pending state — but since we already
            // transitioned to Ready, the caller must pass the username.
            // Actually, we set the state to Ready in handle_auth_pass, so the caller
            // should pass the username from VerifyAuth.
            vec![Response::Reply("235 Authentication successful".into())]
        } else {
            vec![Response::Reply("535 Authentication failed".into())]
        }
    }

    /// Set the authenticated callsign (called by server wiring after confirm_auth).
    pub fn set_authenticated_call(&mut self, call: String) {
        self.authenticated_call = Some(call);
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
    let mut subject = String::new();
    let mut in_headers = true;
    let mut body_lines = Vec::new();

    for line in lines {
        if in_headers {
            if line.is_empty() {
                in_headers = false;
                continue;
            }
            let upper = line.to_ascii_uppercase();
            if upper.starts_with("SUBJECT:") {
                subject = line[8..].trim().to_string();
            }
        } else {
            body_lines.push(line.as_str());
        }
    }

    // If there were no headers (no blank line), treat everything as body
    if in_headers && subject.is_empty() {
        return (String::new(), lines.iter().map(|l| l.as_str()).collect::<Vec<_>>().join("\n"));
    }

    (subject, body_lines.join("\n"))
}

// --- Server wiring ---

use std::borrow::Cow;

use futures_util::StreamExt;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::codec::{Framed, LinesCodec};
use tokio_util::sync::CancellationToken;

use crate::core::services::forward::ForwardHandle;
use crate::types::{message, station};

use crate::apps::auth;
use crate::apps::tls::TlsState;
use crate::apps::util;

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

    let join = if let Some(tls) = tls {
        util::tls_accept_loop(listener, "SMTPS", cancel, tls, move |stream, addr, permit| {
            let auth = auth.clone();
            let node_id = node_id.clone();
            let forward = forward.clone();
            async move {
                log::info!("SMTPS: connection from {addr}");
                if let Err(e) =
                    handle_smtp_connection(stream, &auth, &node_id, forward.as_ref()).await
                {
                    log::debug!("SMTPS {addr}: {e}");
                }
                log::info!("SMTPS: {addr} disconnected");
                drop(permit);
            }
        })
    } else {
        util::tcp_accept_loop(listener, "SMTP", cancel, move |stream, addr, permit| {
            let auth = auth.clone();
            let node_id = node_id.clone();
            let forward = forward.clone();
            async move {
                log::info!("SMTP: connection from {addr}");
                if let Err(e) =
                    handle_smtp_connection(stream, &auth, &node_id, forward.as_ref()).await
                {
                    log::debug!("SMTP {addr}: {e}");
                }
                log::info!("SMTP: {addr} disconnected");
                drop(permit);
            }
        })
    };

    Ok(join)
}

async fn handle_smtp_connection<S>(
    stream: S,
    auth: &auth::AuthService,
    node_id: &station::Id,
    forward: Option<&ForwardHandle>,
) -> Result<(), Box<dyn std::error::Error>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut session = Session::new(&node_id.to_string());

    // Send greeting
    let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(4096));
    let actions = session.on_connect();
    send_smtp_responses(framed.get_mut(), &actions).await?;

    let mut receiver = smtp_proto::request::receiver::RequestReceiver::default();

    while let Some(result) = framed.next().await {
        let line = result?;

        // DATA and AUTH states use raw line processing.
        if matches!(session.state(), State::Data { .. } | State::AuthUser | State::AuthPass(_)) {
            let actions = session.process_line(&line);
            execute_smtp_actions(framed.get_mut(), &mut session, &actions, auth, node_id, forward)
                .await?;
            continue;
        }

        // Command mode: feed the line to smtp-proto for typed parsing.
        let cmd_bytes = format!("{line}\r\n");
        let mut iter = cmd_bytes.as_bytes().iter();
        match receiver.ingest(&mut iter) {
            Ok(request) => {
                let actions = session.on_request(request);
                execute_smtp_actions(
                    framed.get_mut(),
                    &mut session,
                    &actions,
                    auth,
                    node_id,
                    forward,
                )
                .await?;
            }
            Err(smtp_proto::Error::NeedsMoreData { .. }) => {}
            Err(_) => {
                framed.get_mut().write_all(b"500 Syntax error\r\n").await?;
            }
        }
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
) -> Result<(), Box<dyn std::error::Error>>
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
                    session.set_authenticated_call(username.clone());
                } else {
                    log::info!("SMTP: auth failed for {username}");
                }
                let confirm_actions = session.confirm_auth(accepted);
                send_smtp_responses(stream, &confirm_actions).await?;
            }
            Response::StoreMessage { from, to, subject, body } => {
                log::debug!("SMTP: message from {from} to {to:?} subject={subject:?}");
                let Some(fwd) = forward else {
                    stream.write_all(b"451 Forwarding not configured\r\n").await?;
                    continue;
                };
                let node_id_str = node_id.to_string();
                let timestamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis();
                let mut succeeded = 0u32;
                let mut failed_recipients = Vec::new();
                for (idx, recipient) in to.iter().enumerate() {
                    let bid = format!("{node_id_str}_SMTP_{timestamp}_{idx}");
                    if let Err(e) = fwd
                        .receive_message(
                            message::Type::Personal,
                            from.clone(),
                            recipient.clone(),
                            String::new(),
                            bid,
                            subject.clone(),
                            body.as_bytes().to_vec(),
                            Vec::new(),
                        )
                        .await
                    {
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

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    fn b64(input: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(input)
    }

    /// Helper: run AUTH LOGIN flow and confirm auth, returning an authenticated session.
    fn do_auth(session: &mut Session) {
        session.process_line("AUTH LOGIN");
        session.process_line(&b64(b"sysop"));
        let actions = session.process_line(&b64(b"secret"));
        match &actions[0] {
            Response::VerifyAuth { username, .. } => {
                session.set_authenticated_call(username.clone());
                session.confirm_auth(true);
            }
            _ => panic!("expected VerifyAuth"),
        }
    }

    #[test]
    fn greeting() {
        let mut session = Session::new("N7LEM");
        let actions = session.on_connect();
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("220")),
            _ => panic!("expected Reply"),
        }
    }

    #[test]
    fn ehlo() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        let actions = session.process_line("EHLO client.local");
        assert!(actions.len() >= 2);
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("250")),
            _ => panic!("expected Reply"),
        }
        assert_eq!(*session.state(), State::Ready);
    }

    #[test]
    fn helo() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        let actions = session.process_line("HELO client.local");
        assert!(!actions.is_empty());
        assert_eq!(*session.state(), State::Ready);
    }

    #[test]
    fn auth_login_flow() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");

        // AUTH LOGIN
        let actions = session.process_line("AUTH LOGIN");
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("334")),
            _ => panic!("expected 334"),
        }
        assert_eq!(*session.state(), State::AuthUser);

        // Username (base64 for "sysop")
        let user_b64 = b64(b"sysop");
        let actions = session.process_line(&user_b64);
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("334")),
            _ => panic!("expected 334"),
        }

        // Password (base64 for "secret") → VerifyAuth
        let pass_b64 = b64(b"secret");
        let actions = session.process_line(&pass_b64);
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::VerifyAuth { username, password } => {
                assert_eq!(username, "SYSOP");
                assert_eq!(password, "secret");
            }
            _ => panic!("expected VerifyAuth"),
        }

        // Simulate server confirming auth
        session.set_authenticated_call("SYSOP".into());
        let actions = session.confirm_auth(true);
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("235")),
            _ => panic!("expected 235"),
        }
        assert_eq!(session.authenticated_call(), Some("SYSOP"));
        assert_eq!(*session.state(), State::Ready);
    }

    #[test]
    fn auth_fail_empty() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");
        session.process_line("AUTH LOGIN");

        // Empty username → still prompts for password
        let actions = session.process_line(&b64(b""));
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("334")),
            _ => panic!("expected 334 for password prompt"),
        }

        // Empty password → rejected before VerifyAuth
        let actions = session.process_line(&b64(b""));
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("535")),
            _ => panic!("expected 535"),
        }
    }

    #[test]
    fn auth_rejected() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");
        session.process_line("AUTH LOGIN");
        session.process_line(&b64(b"sysop"));
        let actions = session.process_line(&b64(b"wrongpass"));
        match &actions[0] {
            Response::VerifyAuth { .. } => {}
            _ => panic!("expected VerifyAuth"),
        }
        let actions = session.confirm_auth(false);
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("535")),
            _ => panic!("expected 535"),
        }
        assert!(session.authenticated_call().is_none());
    }

    #[test]
    fn mail_from_requires_auth() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");

        let actions = session.process_line("MAIL FROM:<sysop@bbs.local>");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("530")),
            _ => panic!("expected 530"),
        }
    }

    #[test]
    fn the_sender_is_the_login_and_no_one_else() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");
        do_auth(&mut session);

        let actions = session.process_line("MAIL FROM:<n7lem@bbs.local>");
        assert_eq!(actions, vec![Response::Reply("553 N7LEM is not your callsign".into())]);

        session.process_line("MAIL FROM:<Sysop@bbs.local>");
        session.process_line("RCPT TO:<vk2dot@bbs.local>");
        session.process_line("DATA");
        session.process_line("Subject: Test");
        session.process_line("");
        session.process_line("Body text");
        let actions = session.process_line(".");
        let Some(Response::StoreMessage { from, .. }) =
            actions.iter().find(|a| matches!(a, Response::StoreMessage { .. }))
        else {
            panic!("{actions:?}")
        };
        assert_eq!(from, "SYSOP");
    }

    #[test]
    fn mail_from_after_auth() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");
        do_auth(&mut session);

        let actions = session.process_line("MAIL FROM:<sysop@bbs.local>");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("250")),
            _ => panic!("expected 250"),
        }
    }

    #[test]
    fn rcpt_to_single() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");
        do_auth(&mut session);
        session.process_line("MAIL FROM:<sysop@bbs.local>");

        let actions = session.process_line("RCPT TO:<vk2dot@bbs.local>");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("250")),
            _ => panic!("expected 250"),
        }
    }

    #[test]
    fn rcpt_to_multiple() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");
        do_auth(&mut session);
        session.process_line("MAIL FROM:<sysop@bbs.local>");

        session.process_line("RCPT TO:<vk2dot@bbs.local>");
        session.process_line("RCPT TO:<w1aw@bbs.local>");

        match &session.state {
            State::RcptTo { to, .. } => {
                assert_eq!(to.len(), 2);
                assert_eq!(to[0], "VK2DOT");
                assert_eq!(to[1], "W1AW");
            }
            _ => panic!("expected RcptTo state"),
        }
    }

    #[test]
    fn data_collection() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");
        do_auth(&mut session);
        session.process_line("MAIL FROM:<sysop@bbs.local>");
        session.process_line("RCPT TO:<vk2dot@bbs.local>");

        let actions = session.process_line("DATA");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("354")),
            _ => panic!("expected 354"),
        }

        // Send headers + body
        assert!(session.process_line("Subject: Hello World").is_empty());
        assert!(session.process_line("").is_empty()); // blank line
        assert!(session.process_line("This is the body").is_empty());
        assert!(session.process_line("Second line").is_empty());

        // End with "."
        let actions = session.process_line(".");
        // State machine produces StoreMessage only — the success/failure reply
        // is generated by the executor based on actual forwarding outcome.
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::StoreMessage { from, to, subject, body } => {
                assert_eq!(from, "SYSOP");
                assert_eq!(to, &["VK2DOT"]);
                assert_eq!(subject, "Hello World");
                assert_eq!(body, "This is the body\nSecond line");
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn rset() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");
        do_auth(&mut session);
        session.process_line("MAIL FROM:<sysop@bbs.local>");

        let actions = session.process_line("RSET");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("250")),
            _ => panic!("expected 250"),
        }
        assert_eq!(*session.state(), State::Ready);
    }

    #[test]
    fn noop() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");

        let actions = session.process_line("NOOP");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("250")),
            _ => panic!("expected 250"),
        }
    }

    #[test]
    fn quit() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");

        let actions = session.process_line("QUIT");
        assert_eq!(actions.len(), 2);
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("221")),
            _ => panic!("expected 221"),
        }
        assert_eq!(actions[1], Response::Close);
    }

    #[test]
    fn full_flow() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO client");
        do_auth(&mut session);
        session.process_line("MAIL FROM:<sysop@bbs.local>");
        session.process_line("RCPT TO:<vk2dot@node.local>");
        session.process_line("DATA");
        session.process_line("Subject: Test");
        session.process_line("");
        session.process_line("Body text");
        let actions = session.process_line(".");

        assert!(actions.iter().any(|a| matches!(a, Response::StoreMessage { .. })));

        let actions = session.process_line("QUIT");
        assert!(actions.iter().any(|a| matches!(a, Response::Close)));
    }

    #[test]
    fn unauth_mail_from_rejected() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");

        let actions = session.process_line("MAIL FROM:<bad@test>");
        match &actions[0] {
            Response::Reply(s) => assert!(s.contains("530")),
            _ => panic!("expected 530"),
        }
    }

    #[test]
    fn case_insensitive_commands() {
        let mut session = Session::new("N7LEM");
        session.on_connect();

        let actions = session.process_line("ehlo test");
        assert!(!actions.is_empty());
        assert_eq!(*session.state(), State::Ready);

        let actions = session.process_line("noop");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("250")),
            _ => panic!("expected 250"),
        }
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
    fn dot_unstuffing() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("EHLO test");
        do_auth(&mut session);
        session.process_line("MAIL FROM:<sysop@bbs.local>");
        session.process_line("RCPT TO:<dst@test>");
        session.process_line("DATA");
        session.process_line("Subject: Dots");
        session.process_line("");
        session.process_line("..leading dot");
        session.process_line("normal line");
        let actions = session.process_line(".");

        match actions.iter().find(|a| matches!(a, Response::StoreMessage { .. })).unwrap() {
            Response::StoreMessage { body, .. } => {
                assert!(body.contains(".leading dot"));
                assert!(!body.contains("..leading dot"));
            }
            _ => unreachable!(),
        }
    }
}
