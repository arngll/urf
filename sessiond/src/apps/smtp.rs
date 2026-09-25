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
    MailFrom(station::Callsign),
    /// At least one RCPT TO received.
    RcptTo { from: station::Callsign, to: Vec<message::Recipient> },
    /// DATA mode: collecting message lines until lone ".".
    Data { from: station::Callsign, to: Vec<message::Recipient>, lines: Vec<String> },
}

/// Actions produced by the SMTP session for the caller to handle.
#[derive(Debug, PartialEq)]
pub(crate) enum Response {
    /// Send a reply line to the client.
    Reply(String),
    /// Verify credentials with the server wiring layer.
    VerifyAuth { operator: station::Callsign, password: String },
    /// Store a complete message.
    StoreMessage {
        from: station::Callsign,
        to: Vec<message::Recipient>,
        subject: String,
        body: String,
    },
    /// Close the connection.
    Close,
}

/// An SMTP session state machine.
pub(crate) struct Session {
    state: State,
    /// Node callsign (used in greeting).
    node_id: station::Id,
    /// Authenticated callsign (None until AUTH succeeds).
    authenticated_call: Option<station::Callsign>,
}

impl Session {
    pub(crate) fn new(node_id: station::Id) -> Self {
        Self { state: State::Init, node_id, authenticated_call: None }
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
        match std::mem::replace(&mut self.state, State::Ready) {
            state @ (State::Init | State::Ready | State::MailFrom(_) | State::RcptTo { .. }) => {
                self.state = state;
                self.command(line)
            }
            State::AuthUser => self.handle_auth_user(line),
            State::AuthPass(username) => Self::handle_auth_pass(&username, line),
            State::Data { from, to, lines } => self.handle_data_line(from, to, lines, line),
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
                if crate::mail::rfc822::operator(&from.address).as_ref() != Ok(login) {
                    let call = crate::mail::rfc822::local_part(&from.address).to_ascii_uppercase();
                    return vec![Response::Reply(format!("553 {call} is not your callsign"))];
                }
                self.state = State::MailFrom(login.clone());
                vec![Response::Reply("250 OK".into())]
            }
            Request::Rcpt { to } => {
                let call = message::Recipient::from(crate::mail::rfc822::local_part(&to.address));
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

    fn handle_auth_pass(username: &str, line: &str) -> Vec<Response> {
        use base64::Engine;
        let Some(password) = base64::engine::general_purpose::STANDARD
            .decode(line.trim())
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
        else {
            return vec![Response::Reply("501 Invalid base64".into())];
        };

        let Ok(operator) = station::Callsign::new(username) else {
            return vec![Response::Reply("535 Authentication failed".into())];
        };
        if password.is_empty() {
            return vec![Response::Reply("535 Authentication failed".into())];
        }

        // Return VerifyAuth for the server wiring layer to check credentials.
        // The caller must then call confirm_auth() with the result.
        vec![Response::VerifyAuth { operator, password }]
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

    fn handle_data_line(
        &mut self,
        from: station::Callsign,
        to: Vec<message::Recipient>,
        mut lines: Vec<String>,
        line: &str,
    ) -> Vec<Response> {
        if line.trim() == "." {
            // End of data — extract the message
            let (subject, body) = parse_email_data(&lines);
            vec![Response::StoreMessage { from, to, subject, body }]
        } else {
            // Accumulate line
            lines.push(crate::mail::wire::unstuffed(line).to_owned());
            self.state = State::Data { from, to, lines };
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

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::core::services::forward::ForwardHandle;
use crate::types::{message, station};

use crate::apps::auth;
use crate::apps::serve::{self, Error, Lines};

/// Start the SMTP server as a background tokio task.
pub async fn start_smtp_server(
    binding: serve::Binding,
    auth: auth::AuthService,
    node_id: station::Id,
    forward: Option<ForwardHandle>,
) -> Result<JoinHandle<()>, std::io::Error> {
    let serve::Binding { addr, cancel, tls } = binding;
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

async fn handle_smtp_connection<S>(
    stream: S,
    auth: &auth::AuthService,
    node_id: &station::Id,
    forward: Option<&ForwardHandle>,
) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut conn = Connection {
        lines: Lines::new(stream),
        session: Session::new(node_id.clone()),
        auth,
        node_id,
        forward,
        clock: crate::types::time::Clock::system(),
    };

    // Send greeting
    let actions = conn.session.on_connect();
    send_smtp_responses(&mut conn.lines, &actions).await?;

    while let Some(result) = conn.lines.next().await {
        let line = result?;
        let actions = conn.session.process_line(&line);
        conn.execute(&actions).await?;
    }

    Ok(())
}

async fn send_smtp_responses<S>(
    lines: &mut Lines<S>,
    actions: &[Response],
) -> Result<(), std::io::Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    for action in actions {
        if let Response::Reply(text) = action {
            lines.line(text).await?;
        }
    }
    Ok(())
}

struct Connection<'a, S> {
    lines: Lines<S>,
    session: Session,
    auth: &'a auth::AuthService,
    node_id: &'a station::Id,
    forward: Option<&'a ForwardHandle>,
    clock: crate::types::time::Clock,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<'_, S> {
    /// Execute SMTP response actions, handling side-effects for VerifyAuth and
    /// StoreMessage in addition to sending Reply text.
    async fn execute(&mut self, actions: &[Response]) -> Result<(), Error> {
        for action in actions {
            match action {
                Response::Reply(text) => self.lines.line(text).await?,
                Response::VerifyAuth { operator, password } => {
                    let accepted = matches!(
                        self.auth.verify_password(operator, password).await,
                        crate::identity::Verified::Authenticated { .. }
                    );

                    if accepted {
                        log::info!("SMTP: auth success for {operator}");
                    } else {
                        log::info!("SMTP: auth failed for {operator}");
                    }
                    let confirm_actions = self.session.confirm_auth(accepted.then_some(operator));
                    send_smtp_responses(&mut self.lines, &confirm_actions).await?;
                }
                Response::StoreMessage { from, to, subject, body } => {
                    log::debug!("SMTP: message from {from} to {to:?} subject={subject:?}");
                    let Some(fwd) = self.forward else {
                        self.lines.line("451 Forwarding not configured").await?;
                        continue;
                    };
                    let received_at = self.clock.now();
                    let body = bytes::Bytes::copy_from_slice(body.as_bytes());
                    let mut succeeded = 0u32;
                    let mut failed_recipients = Vec::new();
                    for (idx, recipient) in to.iter().enumerate() {
                        let bid = bid(self.node_id, received_at, idx);
                        let delivery = crate::mail::Delivery {
                            msg_type: message::Type::Personal,
                            from: from.as_str().into(),
                            to: recipient.clone(),
                            at_bbs: None,
                            bid: Some(bid),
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
                        self.lines.line("250 OK Message accepted").await?;
                    } else {
                        // Nothing was committed — safe for the client to retry.
                        self.lines
                            .line("451 Requested action aborted: local error in processing")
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
}

fn bid(node: &station::Id, at: jiff::Timestamp, idx: usize) -> message::Bid {
    message::Bid::new(&format!("{node}_SMTP_{}_{idx}", at.as_millisecond()))
        .expect("a BID the node makes has no spaces")
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    #[tokio::test]
    async fn smtp_stores_the_bid_at_the_connection_time() {
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        let forward = crate::apps::bbs::controller::tests_support::forward_for(
            &ts.messages,
            &ts.profiles,
            &ts.wp,
            &ts.hadr,
        );
        let (stream, _peer) = tokio::io::duplex(4096);
        let mut conn = Connection {
            lines: Lines::new(stream),
            session: Session::new(ts.my_id.clone()),
            auth: &ts.auth,
            node_id: &ts.my_id,
            forward: Some(&forward),
            clock: crate::types::time::Clock::fixed(jiff::Timestamp::constant(
                1_700_000_000,
                500_000_000,
            )),
        };
        conn.execute(&[Response::StoreMessage {
            from: crate::test_util::who("W1AW"),
            to: vec!["N7LEM".into()],
            subject: "Clock".into(),
            body: "A message".into(),
        }])
        .await
        .unwrap();
        let headers = ts.messages.all_headers().unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].bid.as_ref().unwrap().as_str(), "N7LEM_SMTP_1700000000500_0");
    }
    #[test]
    fn a_received_messages_bid_names_the_station_the_millisecond_and_the_recipient() {
        let node = station::Id::parse("N7LEM").unwrap();
        assert_eq!(
            bid(&node, jiff::Timestamp::constant(1_700_000_000, 500_000_000), 2).as_str(),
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
        let mut session = Session::new(station::Id::parse("N7LEM").unwrap());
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
            vec![Response::VerifyAuth { operator: sysop(), password: "secret".into() }]
        );
        assert_eq!(session.confirm_auth(Some(&sysop())), reply("235 Authentication successful"));
        session
    }

    #[test]
    fn the_greeting_names_the_node() {
        let mut session = Session::new(station::Id::parse("N7LEM").unwrap());
        assert_eq!(session.on_connect(), reply("220 N7LEM noded SMTP Service Ready"));
    }

    #[test]
    fn ehlo_offers_auth_login_in_any_case() {
        for hello in ["EHLO client.local", "ehlo client.local", "HELO client.local"] {
            let mut session = Session::new(station::Id::parse("N7LEM").unwrap());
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
            vec![Response::VerifyAuth { operator: sysop(), password: "secret".into() }]
        );
        assert_eq!(session.confirm_auth(Some(&sysop())), reply("235 Authentication successful"));
        assert_eq!(session.authenticated_call(), Some("SYSOP"));
        assert_eq!(*session.state(), State::Ready);
    }

    #[test]
    fn an_invalid_callsign_fails_before_credentials_are_verified() {
        for name in ["", "TOOLONG", "N7LEM-1", "N7 LEM", "é", "a@b"] {
            let mut session = connected();
            assert_eq!(session.process_line("AUTH LOGIN"), reply("334 VXNlcm5hbWU6"));
            assert_eq!(session.process_line(&b64(name.as_bytes())), reply("334 UGFzc3dvcmQ6"));
            assert_eq!(session.process_line(&b64(b"secret")), reply("535 Authentication failed"));
            assert_eq!(*session.state(), State::Ready);
            assert_eq!(session.authenticated_call(), None);
        }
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
            vec![Response::VerifyAuth { operator: sysop(), password: "wrongpass".into() }]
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
                from: crate::test_util::who("SYSOP"),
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
            State::RcptTo {
                from: crate::test_util::who("SYSOP"),
                to: vec!["VK2DOT".into(), "W1AW".into()]
            }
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
                from: crate::test_util::who("SYSOP"),
                to: vec!["VK2DOT".into()],
                subject: "Hello World".into(),
                body: "This is the body\nSecond line".into(),
            }]
        );
        assert_eq!(*session.state(), State::Ready);
    }

    #[test]
    #[ignore]
    fn a_mime_message_stores_its_text_part() {
        let mut session = authenticated();
        session.process_line("MAIL FROM:<sysop@bbs.local>");
        session.process_line("RCPT TO:<vk2dot@bbs.local>");
        session.process_line("DATA");
        for line in [
            "Subject: Report",
            "MIME-Version: 1.0",
            "Content-Type: multipart/mixed; boundary=\"b\"",
            "",
            "--b",
            "Content-Type: text/plain",
            "",
            "See the file.",
            "--b",
            "Content-Type: text/plain; name=\"wx.txt\"",
            "Content-Disposition: attachment; filename=\"wx.txt\"",
            "",
            "Sunny",
            "--b--",
        ] {
            session.process_line(line);
        }
        assert_eq!(
            session.process_line("."),
            vec![Response::StoreMessage {
                from: crate::test_util::who("SYSOP"),
                to: vec!["VK2DOT".into()],
                subject: "Report".into(),
                body: "See the file.".into(),
            }]
        );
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
                from: crate::test_util::who("SYSOP"),
                to: vec!["DST".into()],
                subject: "Dots".into(),
                body: ".leading dot\nnormal line".into(),
            }]
        );
    }
}
