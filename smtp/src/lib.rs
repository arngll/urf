// SPDX-License-Identifier: ISC

//! SMTP server state machine — pure logic, no I/O.
//!
//! Implements a minimal SMTP server (RFC 5321) with AUTH LOGIN (RFC 4954)
//! for receiving messages.
//!
//! ## Supported commands
//!
//! EHLO, HELO, AUTH LOGIN, MAIL FROM, RCPT TO, DATA, RSET, NOOP, QUIT.

/// SMTP session states.
#[derive(Debug, PartialEq)]
pub(crate) enum State {
    /// Connected, but EHLO has not been received.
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
    RcptTo { from: station::Callsign, to: Vec<message::Destination> },
    /// DATA mode: collecting message lines until lone ".".
    Data { from: station::Callsign, to: Vec<message::Destination>, message: IncomingMessage },
}

/// Actions produced by the SMTP session for the caller to handle.
#[derive(Debug, PartialEq)]
pub(crate) enum Response {
    /// Send a reply line to the client.
    Reply(String),
    /// Verify credentials with the server wiring layer.
    VerifyAuth {
        operator: station::Callsign,
        password: String,
    },
    RefuseAuth,
    AskRecipient(message::Destination),
    /// Store a complete message.
    StoreMessage {
        from: station::Callsign,
        to: Vec<message::Destination>,
        message_id: Option<String>,
        subject: message::Subject,
        body: BString,
        attachments: Vec<urf_mail::Attachment>,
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
    pub(crate) fn on_connect(&mut self) -> String {
        self.state = State::Init;
        format!("220 {} ubb SMTP Service Ready", self.node_id)
    }

    /// Process one line of input from the client.
    pub(crate) fn process_line(&mut self, line: &(impl AsRef<[u8]> + ?Sized)) -> Vec<Response> {
        let line = line.as_ref();
        match std::mem::replace(&mut self.state, State::Ready) {
            state @ (State::Init | State::Ready | State::MailFrom(_) | State::RcptTo { .. }) => {
                self.state = state;
                self.command(line)
            }
            State::AuthUser => self.handle_auth_user(line),
            State::AuthPass(username) => Self::handle_auth_pass(&username, line),
            State::Data { from, to, message } => self.handle_data_line(from, to, message, line),
        }
    }

    fn command(&mut self, line: &[u8]) -> Vec<Response> {
        use smtp_proto::Error;
        let mut receiver = smtp_proto::request::receiver::RequestReceiver::default();
        if !line.is_utf8() {
            return vec![Response::Reply("501 Syntax error in parameters or arguments".into())];
        }
        let bytes = [line, b"\r\n"].concat();
        match receiver.ingest(&mut bytes.iter()) {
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
                    Response::Reply(format!("250-SIZE {LARGEST}")),
                    Response::Reply("250-AUTH LOGIN".into()),
                    Response::Reply("250 OK".into()),
                ]
            }
            Request::Auth { .. }
                if self.authenticated_call.is_some()
                    || matches!(self.state, State::MailFrom(_) | State::RcptTo { .. }) =>
            {
                vec![Response::Reply("503 Bad sequence of commands".into())]
            }
            Request::Auth { mechanism: _, initial_response } if !initial_response.is_empty() => {
                self.handle_auth_user(initial_response.as_bytes())
            }
            Request::Auth { .. } => {
                self.state = State::AuthUser;
                // 334 VXNlcm5hbWU6 = base64("Username:")
                vec![Response::Reply("334 VXNlcm5hbWU6".into())]
            }
            Request::Mail { from } => self.mail(&from.address, from.size),
            Request::Rcpt { to } => self.rcpt(&to.address),
            Request::Data => self.data(),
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

    fn mail(&mut self, address: &str, size: usize) -> Vec<Response> {
        let Some(login) = &self.authenticated_call else {
            return vec![Response::Reply("530 Authentication required".into())];
        };
        if internet_utils::rfc822::operator(address).as_ref() != Ok(login) {
            let call = internet_utils::rfc822::local_part(address).to_ascii_uppercase();
            return vec![Response::Reply(format!("553 {call} is not your callsign"))];
        }
        if size > LARGEST {
            return vec![Response::Reply(TOO_LARGE.into())];
        }
        self.state = State::MailFrom(*login);
        vec![Response::Reply("250 OK".into())]
    }

    fn data(&mut self) -> Vec<Response> {
        match std::mem::replace(&mut self.state, State::Ready) {
            State::RcptTo { from, to } => {
                self.state = State::Data { from, to, message: IncomingMessage::new(LARGEST) };
                vec![Response::Reply("354 Start mail input; end with <CRLF>.<CRLF>".into())]
            }
            other => {
                self.state = other;
                vec![Response::Reply("503 Bad sequence of commands".into())]
            }
        }
    }

    fn rcpt(&self, address: &str) -> Vec<Response> {
        match &self.state {
            State::RcptTo { to, .. } if to.len() == MOST_COPIES => {
                vec![Response::Reply("452 Too many recipients".into())]
            }
            State::MailFrom(_) | State::RcptTo { .. } => match recipient(address, &self.node_id) {
                Ok(dst) => vec![Response::AskRecipient(dst)],
                Err(refused) => vec![Response::Reply(refused)],
            },
            State::Init
            | State::Ready
            | State::AuthUser
            | State::AuthPass(_)
            | State::Data { .. } => vec![Response::Reply("503 Bad sequence of commands".into())],
        }
    }

    pub(crate) fn answer_recipient(
        &mut self,
        dst: message::Destination,
        answer: Result<(), String>,
    ) -> String {
        if let Err(refused) = answer {
            return refused;
        }
        self.state = match std::mem::replace(&mut self.state, State::Ready) {
            State::MailFrom(from) => State::RcptTo { from, to: vec![dst] },
            State::RcptTo { from, mut to } => {
                to.push(dst);
                State::RcptTo { from, to }
            }
            other => other,
        };
        "250 OK".to_owned()
    }

    fn handle_auth_user(&mut self, line: &[u8]) -> Vec<Response> {
        use base64::Engine;
        let Some(decoded) = base64::engine::general_purpose::STANDARD
            .decode(line.trim_ascii())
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

    fn handle_auth_pass(username: &str, line: &[u8]) -> Vec<Response> {
        use base64::Engine;
        let Some(password) = base64::engine::general_purpose::STANDARD
            .decode(line.trim_ascii())
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
        else {
            return vec![Response::Reply("501 Invalid base64".into())];
        };

        let Ok(operator) = username.parse::<station::Callsign>() else {
            return vec![Response::RefuseAuth];
        };
        if password.is_empty() {
            return vec![Response::RefuseAuth];
        }

        // Return VerifyAuth for the server wiring layer to check credentials.
        // The caller must then call confirm_auth() with the result.
        vec![Response::VerifyAuth { operator, password }]
    }

    /// Confirm or reject authentication after VerifyAuth.
    pub(crate) fn confirm_auth(&mut self, proved: Option<&station::Callsign>) -> &'static str {
        match proved {
            Some(operator) => {
                self.authenticated_call = Some(*operator);
                "235 Authentication successful"
            }
            None => "535 Authentication failed",
        }
    }

    fn handle_data_line(
        &mut self,
        from: station::Callsign,
        to: Vec<message::Destination>,
        mut message: IncomingMessage,
        line: &[u8],
    ) -> Vec<Response> {
        if line == b"." {
            // End of data — extract the message
            let Ok(message) = message.finish() else {
                return vec![Response::Reply(TOO_LARGE.into())];
            };
            let internet_utils::rfc822::Content { message_id, subject, body, attachments } =
                internet_utils::rfc822::Content::parse(&message);
            vec![Response::StoreMessage { from, to, message_id, subject, body, attachments }]
        } else {
            message.push(line);
            self.state = State::Data { from, to, message };
            Vec::new()
        }
    }
}

fn recipient(address: &str, node_id: &station::Id) -> Result<message::Destination, String> {
    let mut input = address;
    let slash: Result<&str, ContextError> = Caseless("smtp/").parse_next(&mut input);
    let dst = match slash {
        Ok(_) => input.parse().map(message::Destination::Email).map_err(Into::into),
        Err(_) => message::Destination::parse(address),
    }
    .map_err(|e| format!("553 {e}"))?;
    let dst = match dst {
        message::Destination::Station { to, at } => {
            let to = internet_utils::rfc822::addressee(&to).ok_or_else(|| {
                format!("553 {}", message::NotADestination::Station(address.into()))
            })?;
            message::Destination::Station { to, at }
        }
        email @ message::Destination::Email(_) => email,
    };
    Ok(match dst {
        message::Destination::Station { to, at: Some(at) } if at.is_at_bbs(node_id.operator()) => {
            message::Destination::Station { to, at: None }
        }
        dst => dst,
    })
}

fn refusal(why: &Unsent) -> String {
    let code = match why {
        Unsent::NotSendable(_) => 553,
        Unsent::NoGateway | Unsent::NotProved(_) => 550,
        Unsent::Unanswered => 451,
    };
    format!("{code} {why}")
}

// --- Server wiring ---

#[cfg(feature = "fuzz")]
pub mod fuzz;

use std::borrow::Cow;
use std::ops::ControlFlow;
use std::time::Duration;

use bstr::{BString, ByteSlice as _};
use tokio::io::{AsyncRead, AsyncWrite};
use winnow::ascii::Caseless;
use winnow::error::ContextError;
use winnow::prelude::*;

use urf::station;
use urf_mail::{Caller, message};

use internet_utils::MOST_COPIES;
use internet_utils::serve::Error;
use internet_utils::serve::Lines;
use internet_utils::wire::IncomingMessage;
use messagesd_client::LARGEST;
use messagesd_client::delivery::Unsent;
use userd_client::{Checked, PasswordLogin, auth};

const SILENCE: Duration = Duration::from_secs(300);
const TOO_LARGE: &str = "552 Message exceeds maximum size";
const NOT_DONE: &str = "451 Requested action aborted: local error in processing";

pub fn unavailable(node_id: &station::Id) -> String {
    format!("421 {node_id} Service not available, closing transmission channel")
}

fn too_many_failed(node_id: &station::Id) -> String {
    format!("421 {node_id} Too many failed logins, closing transmission channel")
}

fn silent_too_long(node_id: &station::Id) -> String {
    let silence = urf::duration::friendly(SILENCE);
    format!("421 {node_id} Nothing received for {silence}, closing transmission channel")
}

pub async fn serve<S>(
    stream: S,
    auth: &auth::AuthService,
    node_id: &station::Id,
    messages: &messagesd_client::message::Handle,
) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut conn = Connection {
        lines: Lines::new(stream, SILENCE),
        session: Session::new(*node_id),
        password_login: PasswordLogin::new(auth.clone(), "SMTP"),
        node_id,
        messages,
        clock: urf::time::Clock::system(),
    };

    let greeting = conn.session.on_connect();
    conn.lines.line(&greeting).await?;

    while let Some(result) = conn.lines.next().await {
        let line = match result {
            Err(Error::Silent(_)) => {
                conn.lines.line(&silent_too_long(node_id)).await?;
                break;
            }
            result => result?,
        };
        let actions = conn.session.process_line(&line);
        if conn.execute(&actions).await?.is_break() {
            break;
        }
    }

    Ok(conn.lines.flush().await?)
}

struct Connection<'a, S> {
    lines: Lines<S>,
    session: Session,
    password_login: PasswordLogin,
    node_id: &'a station::Id,
    messages: &'a messagesd_client::message::Handle,
    clock: urf::time::Clock,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<'_, S> {
    /// Execute SMTP response actions, handling side-effects for VerifyAuth and
    /// StoreMessage in addition to sending Reply text.
    async fn execute(&mut self, actions: &[Response]) -> Result<ControlFlow<()>, Error> {
        for action in actions {
            match action {
                Response::Reply(text) => self.lines.line(text).await?,
                Response::VerifyAuth { operator, password } => {
                    match self.password_login.check(operator, password).await {
                        Checked::LoggedIn(_) => {
                            self.lines.line(self.session.confirm_auth(Some(operator))).await?;
                        }
                        Checked::Refused(next) => return self.refuse_login(next).await,
                        Checked::Unanswered => {
                            self.lines.line(&unavailable(self.node_id)).await?;
                            return Ok(ControlFlow::Break(()));
                        }
                    }
                }
                Response::RefuseAuth => {
                    let next = self.password_login.refuse().await;
                    return self.refuse_login(next).await;
                }
                Response::AskRecipient(dst) => {
                    let answer = self.may_be_sent_to(dst).await;
                    let answer = self.session.answer_recipient(dst.clone(), answer);
                    self.lines.line(&answer).await?;
                }
                Response::StoreMessage { from, to, message_id, subject, body, attachments } => {
                    log::debug!("SMTP: message from {from} to {to:?} subject={subject:?}");
                    let received_at = self.clock.now();
                    let body = bytes::Bytes::copy_from_slice(body);
                    let from = message::Originator::from(from);
                    let deliveries = to.iter().map(|recipient| {
                        let bid = internet_utils::bid::of(
                            message::Origin::Smtp,
                            self.node_id,
                            &from,
                            recipient,
                            received_at,
                            message_id.as_deref(),
                        );
                        urf_mail::Delivery {
                            msg_type: message::Type::Personal,
                            from: from.clone(),
                            dst: recipient.clone(),
                            bid: Some(bid),
                            subject: subject.clone(),
                            body: body.clone(),
                            attachments: attachments.clone(),
                        }
                    });
                    let answer = store_all(self.messages, deliveries.collect()).await;
                    self.lines.line(answer).await?;
                }
                Response::Close => {
                    return Ok(ControlFlow::Break(()));
                }
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    async fn may_be_sent_to(&self, dst: &message::Destination) -> Result<(), String> {
        match self.messages.address(Caller::Proved, message::Type::Personal, dst).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(why)) => Err(refusal(&why)),
            Err(e) => {
                log::error!("SMTP: asking about the recipient {:?}: {e}", dst.to_bstring());
                Err(NOT_DONE.to_owned())
            }
        }
    }

    async fn refuse_login(&mut self, next: ControlFlow<()>) -> Result<ControlFlow<()>, Error> {
        if next.is_break() {
            self.lines.line(&too_many_failed(self.node_id)).await?;
        } else {
            self.lines.line(self.session.confirm_auth(None)).await?;
        }
        Ok(next)
    }
}

async fn store_all(
    messages: &messagesd_client::message::Handle,
    deliveries: Vec<urf_mail::Delivery>,
) -> &'static str {
    let mut answer = "250 OK Message accepted";
    for delivery in deliveries {
        let recipient = delivery.dst.to_bstring();
        match internet_utils::bid::stored(messages, delivery).await {
            Ok(()) => {}
            Err(e) if e.is_too_large() => return TOO_LARGE,
            Err(e) => {
                log::error!("SMTP: failed to store the message to {recipient:?}: {e}");
                answer = NOT_DONE;
            }
        }
    }
    answer
}

#[cfg(test)]
mod model;

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use messagesd_client::message::Requester;

    #[tokio::test]
    async fn quit_is_answered_and_the_connection_closed() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (server, mut client) = tokio::io::duplex(4096);
        let node_id = "N7LEM".parse::<station::Id>().unwrap();
        let served = tokio::spawn(async move {
            serve(server, &ts.users.auth, &node_id, &ts.messagesd.messages).await.is_ok()
        });
        client.write_all(b"QUIT\r\n").await.unwrap();
        let mut said = String::new();
        tokio::time::timeout(std::time::Duration::from_secs(10), client.read_to_string(&mut said))
            .await
            .expect("the server closes the connection after QUIT")
            .unwrap();
        assert_eq!(said, "220 N7LEM ubb SMTP Service Ready\r\n221 N7LEM closing connection\r\n");
        assert!(served.await.unwrap());
    }

    #[tokio::test]
    async fn the_goodbye_is_flushed_before_the_connection_closes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (near, mut client) = tokio::io::duplex(4096);
        client.write_all(b"QUIT\r\n").await.unwrap();
        let near = tokio::io::BufWriter::new(near);
        serve(near, &ts.users.auth, &ts.my_id, &ts.messagesd.messages).await.unwrap();
        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        assert_eq!(said, "220 N7LEM ubb SMTP Service Ready\r\n221 N7LEM closing connection\r\n");
    }

    async fn said_before_falling_silent(commands: &str) -> (String, std::time::Duration) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (near, mut client) = tokio::io::duplex(4096);
        client.write_all(commands.as_bytes()).await.unwrap();
        let start = tokio::time::Instant::now();
        let served = serve(near, &ts.users.auth, &ts.my_id, &ts.messagesd.messages);
        tokio::time::timeout(std::time::Duration::from_secs(3600), served)
            .await
            .expect("the server gives the client up")
            .unwrap();
        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        (said, start.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_silent_for_five_minutes_is_421_and_the_connection_closes() {
        let (said, took) = said_before_falling_silent("NOOP\r\n").await;
        assert_eq!(
            said,
            "220 N7LEM ubb SMTP Service Ready\r\n\
             250 OK\r\n\
             421 N7LEM Nothing received for 5m, closing transmission channel\r\n"
        );
        assert_eq!(took, std::time::Duration::from_secs(300));
    }

    #[tokio::test(start_paused = true)]
    async fn a_login_that_userd_does_not_answer_within_five_seconds_is_421() {
        use tokio::io::AsyncWriteExt;
        use urf::telemetry::testing::{keep_warnings, warnings_about};
        keep_warnings();
        let (users, _asked) = userd::test_util::client_withholding(&["LogIn"]);
        let (near, mut client) = tokio::io::duplex(4096);
        client.write_all(b"AUTH LOGIN\r\nRzRLTFg=\r\naHVudGVyMg==\r\nNOOP\r\n").await.unwrap();
        let asked = tokio::time::Instant::now();
        let messages = messagesd::test_util::served().client.messages;
        serve(near, &users.auth, &urf::station::testing::id("N7LEM"), &messages).await.unwrap();
        assert_eq!(asked.elapsed(), std::time::Duration::from_secs(5));
        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        assert_eq!(
            said,
            "220 N7LEM ubb SMTP Service Ready\r\n\
             334 VXNlcm5hbWU6\r\n\
             334 UGFzc3dvcmQ6\r\n\
             421 N7LEM Service not available, closing transmission channel\r\n"
        );
        assert_eq!(
            warnings_about("G4KLX"),
            ["G4KLX cannot be checked: userd did not answer within 5s"]
        );
    }

    async fn failed_logins(name: &str, count: usize, then: &str) -> (String, std::time::Duration) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let operator = urf::station::testing::who("K1ABC");
        ts.users.auth.set_password(&operator, "hunter2").await.unwrap();
        let (near, mut client) = tokio::io::duplex(4096);
        let login = format!("AUTH LOGIN {}\r\n{}\r\n", b64(name.as_bytes()), b64(b"wrong"));
        client.write_all((login.repeat(count) + then).as_bytes()).await.unwrap();
        let start = tokio::time::Instant::now();
        serve(near, &ts.users.auth, &ts.my_id, &ts.messagesd.messages).await.unwrap();
        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        (said, start.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn the_fourth_wrong_password_is_answered_after_five_seconds() {
        let (said, took) = failed_logins("K1ABC", 4, "QUIT\r\n").await;
        let refused = "334 UGFzc3dvcmQ6\r\n535 Authentication failed\r\n".repeat(4);
        assert_eq!(
            said,
            format!(
                "220 N7LEM ubb SMTP Service Ready\r\n{refused}221 N7LEM closing connection\r\n"
            )
        );
        assert_eq!(took, std::time::Duration::from_secs(5));
    }

    #[tokio::test(start_paused = true)]
    async fn the_tenth_wrong_password_is_421_and_the_connection_closes() {
        let (said, took) = failed_logins("K1ABC", 10, "QUIT\r\n").await;
        let refused = "334 UGFzc3dvcmQ6\r\n535 Authentication failed\r\n".repeat(9);
        assert_eq!(
            said,
            format!(
                "220 N7LEM ubb SMTP Service Ready\r\n{refused}334 UGFzc3dvcmQ6\r\n\
                 421 N7LEM Too many failed logins, closing transmission channel\r\n"
            )
        );
        assert_eq!(took, std::time::Duration::from_secs(105));
    }

    #[tokio::test(start_paused = true)]
    async fn a_login_under_a_name_that_is_no_callsign_counts_as_a_failed_one() {
        let (said, took) = failed_logins("first.last", 4, "QUIT\r\n").await;
        let refused = "334 UGFzc3dvcmQ6\r\n535 Authentication failed\r\n".repeat(4);
        assert_eq!(
            said,
            format!(
                "220 N7LEM ubb SMTP Service Ready\r\n{refused}221 N7LEM closing connection\r\n"
            )
        );
        assert_eq!(took, std::time::Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_login_while_userd_does_not_answer_is_421_and_the_connection_closes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
        let away = userd_client::Client::at(&nowhere).auth;
        let (near, mut client) = tokio::io::duplex(4096);
        client.write_all(b"AUTH LOGIN\r\nSzFBQkM=\r\naHVudGVyMg==\r\nNOOP\r\n").await.unwrap();
        let messages = messagesd::test_util::served().client.messages;
        serve(near, &away, &urf::station::testing::id("N7LEM"), &messages).await.unwrap();
        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        assert_eq!(
            said,
            "220 N7LEM ubb SMTP Service Ready\r\n\
             334 VXNlcm5hbWU6\r\n\
             334 UGFzc3dvcmQ6\r\n\
             421 N7LEM Service not available, closing transmission channel\r\n"
        );
    }

    #[tokio::test]
    async fn a_message_in_latin_1_with_a_long_line_is_stored_as_it_was_written() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let operator = urf::station::testing::who("K1ABC");
        ts.users.auth.set_password(&operator, "hunter2").await.unwrap();
        let long = "a".repeat(5000);
        let commands = [
            b"EHLO client.example\r\nAUTH LOGIN\r\nSzFBQkM=\r\naHVudGVyMg==\r\n".as_slice(),
            b"MAIL FROM:<k1abc@n7lem>\r\nRCPT TO:<w1aw@n7lem>\r\nDATA\r\n",
            b"Subject: Menu\r\nContent-Type: text/plain; charset=iso-8859-1\r\n\r\n",
            b"caf\xe9\r\n",
            long.as_bytes(),
            b"\r\n.\r\nQUIT\r\n",
        ]
        .concat();
        let (near, mut client) = tokio::io::duplex(4096);
        let server = serve(near, &ts.users.auth, &ts.my_id, &ts.messagesd.messages);
        let client = async move {
            client.write_all(&commands).await.unwrap();
            let mut said = String::new();
            client.read_to_string(&mut said).await.unwrap();
            said
        };
        let (served, said) = tokio::join!(server, client);
        served.unwrap();
        assert_eq!(
            said,
            "220 N7LEM ubb SMTP Service Ready\r\n\
             250-N7LEM Hello\r\n\
             250-SIZE 67108864\r\n\
             250-AUTH LOGIN\r\n\
             250 OK\r\n\
             334 VXNlcm5hbWU6\r\n\
             334 UGFzc3dvcmQ6\r\n\
             235 Authentication successful\r\n\
             250 OK\r\n\
             250 OK\r\n\
             354 Start mail input; end with <CRLF>.<CRLF>\r\n\
             250 OK Message accepted\r\n\
             221 N7LEM closing connection\r\n"
        );
        assert_eq!(
            ts.messagesd.messages.read_body(message::Id(1), Requester::Station).await.unwrap(),
            [b"caf\xe9\n", long.as_bytes()].concat()
        );
    }

    #[test]
    fn a_subject_is_stored_as_it_was_written() {
        for (written, stored) in [
            (&b"Tr\xE8s bien"[..], &b"Tr\xE8s bien"[..]),
            (b"=?iso-8859-1?Q?Tr=E8s_bien?=", b"=?iso-8859-1?Q?Tr=E8s_bien?="),
            ("Très bien".as_bytes(), b"Tr\xC3\xA8s bien"),
        ] {
            let mut session = authenticated();
            for line in ["MAIL FROM:<sysop@n7lem>", "RCPT TO:<w1aw@n7lem>", "DATA"] {
                rcpt(&mut session, line);
            }
            session.process_line(&[b"Subject: ", written].concat());
            session.process_line("");
            session.process_line("Hello");
            let actions = session.process_line(".");
            let [Response::StoreMessage { subject, body, .. }] = actions.as_slice() else {
                panic!("{actions:?}")
            };
            assert_eq!(subject.as_bstr(), stored);
            assert_eq!(body, "Hello");
        }
    }

    #[test]
    fn a_command_that_is_not_utf_8_is_a_syntax_error_and_a_login_that_is_not_is_no_base64() {
        let mut session = connected();
        assert_eq!(
            session.process_line(b"RCPT TO:<m\xFCller@n7lem>"),
            reply("501 Syntax error in parameters or arguments")
        );
        assert_eq!(session.process_line("AUTH LOGIN"), reply("334 VXNlcm5hbWU6"));
        assert_eq!(session.process_line(b"\xFC"), reply("501 Invalid base64"));
    }

    #[tokio::test]
    async fn smtp_stores_the_bid_at_the_connection_time() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (stream, _peer) = tokio::io::duplex(4096);
        let mut conn = Connection {
            lines: Lines::new(stream, SILENCE),
            session: Session::new(ts.my_id),
            password_login: PasswordLogin::new(ts.users.auth.clone(), "SMTP"),
            node_id: &ts.my_id,
            messages: &ts.messagesd.messages,
            clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 500_000_000)),
        };
        let flow = conn
            .execute(&[Response::StoreMessage {
                from: urf::station::testing::who("W1AW"),
                to: vec![urf_mail::message::testing::station("N7LEM", "")],
                message_id: None,
                subject: "Clock".into(),
                body: "A message".into(),
                attachments: Vec::new(),
            }])
            .await
            .unwrap();
        assert_eq!(flow, ControlFlow::Continue(()));
        let headers = ts.store.messages.all_headers().unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].bid.as_bstr(), "SMTP4ZJEJ5QJ");
    }

    async fn submit(
        conn: &mut Connection<'_, tokio::io::DuplexStream>,
        second: i64,
        recipient: &str,
        content: &[&str],
    ) {
        conn.clock = urf::time::Clock::fixed(jiff::Timestamp::from_second(second).unwrap());
        let envelope = ["MAIL FROM:<sysop@n7lem>", recipient, "DATA"];
        for line in envelope.iter().chain(content).chain(&["", "A message", "."]) {
            let actions = conn.session.process_line(line);
            assert_eq!(conn.execute(&actions).await.unwrap(), ControlFlow::Continue(()));
        }
    }

    #[tokio::test]
    async fn a_message_sent_again_with_its_message_id_is_accepted_and_stored_once_for_each_recipient()
     {
        use tokio::io::AsyncReadExt;
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (stream, mut client) = tokio::io::duplex(4096);
        let mut conn = Connection {
            lines: Lines::new(stream, SILENCE),
            session: authenticated(),
            password_login: PasswordLogin::new(ts.users.auth.clone(), "SMTP"),
            node_id: &ts.my_id,
            messages: &ts.messagesd.messages,
            clock: urf::time::Clock::system(),
        };
        let content = ["Message-ID: <one@client.example>", "Subject: Again"];
        submit(&mut conn, 1_700_000_000, "RCPT TO:<vk2dot@n7lem>", &content).await;
        submit(&mut conn, 1_700_000_060, "RCPT TO:<vk2dot@n7lem>", &content).await;
        submit(&mut conn, 1_700_000_120, "RCPT TO:<w1aw@n7lem>", &content).await;
        drop(conn);

        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        let accepted = "250 OK\r\n250 OK\r\n354 Start mail input; end with <CRLF>.<CRLF>\r\n250 OK Message accepted\r\n";
        assert_eq!(said, accepted.repeat(3));
        let mut bids: Vec<String> = ts
            .store
            .messages
            .all_headers()
            .unwrap()
            .iter()
            .map(|header| header.bid.to_string())
            .collect();
        bids.sort_unstable();
        assert_eq!(bids, ["SMTP2CC49Q33", "SMTPVN4BVYR0"]);
    }

    #[tokio::test]
    async fn a_message_not_stored_for_every_recipient_is_451_so_that_the_client_sends_it_again() {
        use tokio::io::AsyncReadExt;
        let mut config = urf_config::testing::config_with_bbs();
        let mail = config.services.as_mut().and_then(|services| services.bbs.as_mut()).unwrap();
        mail.filters.reject.to = vec!["VK2DOT".into()];
        let (ts, _cancel) = testkit::messagesd::spawn_station_with_config(config);
        let (stream, mut client) = tokio::io::duplex(4096);
        let mut conn = Connection {
            lines: Lines::new(stream, SILENCE),
            session: authenticated(),
            password_login: PasswordLogin::new(ts.users.auth.clone(), "SMTP"),
            node_id: &ts.my_id,
            messages: &ts.messagesd.messages,
            clock: urf::time::Clock::system(),
        };
        let flow = conn
            .execute(&[Response::StoreMessage {
                from: urf::station::testing::who("N7LEM"),
                to: vec![
                    urf_mail::message::testing::station("W1AW", ""),
                    urf_mail::message::testing::station("VK2DOT", ""),
                ],
                message_id: Some("one@client.example".into()),
                subject: "Hello".into(),
                body: "A message".into(),
                attachments: Vec::new(),
            }])
            .await
            .unwrap();
        assert_eq!(flow, ControlFlow::Continue(()));
        drop(conn);

        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        assert_eq!(said, "451 Requested action aborted: local error in processing\r\n");
        let stored = ts.store.messages.all_headers().unwrap();
        let stored: Vec<_> = stored.into_iter().map(|header| header.dst).collect();
        assert_eq!(stored, [urf_mail::message::testing::station("W1AW", "")]);
    }

    #[tokio::test]
    async fn a_message_that_messagesd_refuses_as_too_large_is_552() {
        use tokio::io::AsyncReadExt;
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (stream, mut client) = tokio::io::duplex(4096);
        let mut conn = Connection {
            lines: Lines::new(stream, SILENCE),
            session: authenticated(),
            password_login: PasswordLogin::new(ts.users.auth.clone(), "SMTP"),
            node_id: &ts.my_id,
            messages: &ts.messagesd.messages,
            clock: urf::time::Clock::system(),
        };
        let flow = conn
            .execute(&[Response::StoreMessage {
                from: urf::station::testing::who("N7LEM"),
                to: vec![urf_mail::message::testing::station("W1AW", "")],
                message_id: None,
                subject: "Large".into(),
                body: "a".repeat(67_108_865).into(),
                attachments: Vec::new(),
            }])
            .await
            .unwrap();
        assert_eq!(flow, ControlFlow::Continue(()));
        drop(conn);

        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        assert_eq!(said, "552 Message exceeds maximum size\r\n");
        assert_eq!(ts.store.messages.all_headers().unwrap().len(), 0);
    }

    #[test]
    fn a_dot_among_blanks_is_text_and_does_not_end_the_message() {
        let mut session = authenticated();
        for line in ["MAIL FROM:<sysop@n7lem>", "RCPT TO:<w1aw@n7lem>", "DATA"] {
            rcpt(&mut session, line);
        }
        for line in ["Subject: Dots", "", "Above", " .", "Below"] {
            assert_eq!(session.process_line(line), Vec::new(), "{line:?}");
        }
        assert_eq!(
            session.process_line("."),
            vec![Response::StoreMessage {
                from: sysop(),
                to: vec![urf_mail::message::testing::station("W1AW", "")],
                message_id: None,
                subject: "Dots".into(),
                body: "Above\n .\nBelow".into(),
                attachments: Vec::new(),
            }]
        );
    }

    #[tokio::test]
    async fn the_same_text_sent_twice_without_a_message_id_is_two_messages() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (stream, _client) = tokio::io::duplex(4096);
        let mut conn = Connection {
            lines: Lines::new(stream, SILENCE),
            session: authenticated(),
            password_login: PasswordLogin::new(ts.users.auth.clone(), "SMTP"),
            node_id: &ts.my_id,
            messages: &ts.messagesd.messages,
            clock: urf::time::Clock::system(),
        };
        let content = ["Subject: Again"];
        submit(&mut conn, 1_700_000_000, "RCPT TO:<vk2dot@n7lem>", &content).await;
        submit(&mut conn, 1_700_000_060, "RCPT TO:<vk2dot@n7lem>", &content).await;
        assert_eq!(ts.store.messages.all_headers().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_recipient_named_twice_gets_one_copy() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (stream, _client) = tokio::io::duplex(4096);
        let mut conn = Connection {
            lines: Lines::new(stream, SILENCE),
            session: authenticated(),
            password_login: PasswordLogin::new(ts.users.auth.clone(), "SMTP"),
            node_id: &ts.my_id,
            messages: &ts.messagesd.messages,
            clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
        };
        for line in ["MAIL FROM:<sysop@n7lem>", "RCPT TO:<w1aw@n7lem>", "RCPT TO:<W1AW@n7lem>"] {
            assert_eq!(rcpt(&mut conn.session, line), reply("250 OK"), "{line}");
        }
        for line in ["DATA", "Subject: Once", "", "A message", "."] {
            let actions = conn.session.process_line(line);
            assert_eq!(conn.execute(&actions).await.unwrap(), ControlFlow::Continue(()));
        }
        assert_eq!(ts.store.messages.all_headers().unwrap().len(), 1);
    }

    fn b64(input: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(input)
    }

    fn reply(text: &str) -> Vec<Response> {
        vec![Response::Reply(text.to_owned())]
    }

    fn sysop() -> station::Callsign {
        "SYSOP".parse().unwrap()
    }

    fn connected() -> Session {
        let mut session = Session::new("N7LEM".parse::<station::Id>().unwrap());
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
        assert_eq!(session.confirm_auth(Some(&sysop())), "235 Authentication successful");
        session
    }

    fn rcpt(session: &mut Session, line: &str) -> Vec<Response> {
        let said = session.process_line(line);
        let [Response::AskRecipient(dst)] = said.as_slice() else { return said };
        reply(&session.answer_recipient(dst.clone(), Ok(())))
    }

    #[test]
    fn the_greeting_names_the_node() {
        let mut session = Session::new("N7LEM".parse::<station::Id>().unwrap());
        assert_eq!(session.on_connect(), "220 N7LEM ubb SMTP Service Ready");
    }

    #[test]
    fn ehlo_gives_the_largest_size_and_offers_auth_login_in_any_case() {
        for hello in ["EHLO client.local", "ehlo client.local", "HELO client.local"] {
            let mut session = Session::new("N7LEM".parse::<station::Id>().unwrap());
            session.on_connect();
            assert_eq!(
                session.process_line(hello),
                vec![
                    Response::Reply("250-N7LEM Hello".into()),
                    Response::Reply("250-SIZE 67108864".into()),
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
        assert_eq!(session.confirm_auth(Some(&sysop())), "235 Authentication successful");
        assert_eq!(session.authenticated_call(), Some("SYSOP"));
        assert_eq!(*session.state(), State::Ready);
    }

    #[test]
    fn a_name_sent_with_auth_login_is_taken_and_the_password_asked_for() {
        let mut session = connected();
        assert_eq!(
            session.process_line(&format!("AUTH LOGIN {}", b64(b"sysop"))),
            reply("334 UGFzc3dvcmQ6")
        );
        assert_eq!(
            session.process_line(&b64(b"secret")),
            vec![Response::VerifyAuth { operator: sysop(), password: "secret".into() }]
        );
    }

    #[test]
    fn an_invalid_callsign_fails_before_credentials_are_verified() {
        for name in ["", "TOOLONG", "N7LEM-1", "N7 LEM", "é", "a@b"] {
            let mut session = connected();
            assert_eq!(session.process_line("AUTH LOGIN"), reply("334 VXNlcm5hbWU6"));
            assert_eq!(session.process_line(&b64(name.as_bytes())), reply("334 UGFzc3dvcmQ6"));
            assert_eq!(session.process_line(&b64(b"secret")), vec![Response::RefuseAuth]);
            assert_eq!(*session.state(), State::Ready);
            assert_eq!(session.authenticated_call(), None);
        }
    }

    #[test]
    fn an_empty_name_or_password_fails_before_anything_is_verified() {
        let mut session = connected();
        session.process_line("AUTH LOGIN");
        assert_eq!(session.process_line(&b64(b"")), reply("334 UGFzc3dvcmQ6"));
        assert_eq!(session.process_line(&b64(b"")), vec![Response::RefuseAuth]);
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
        assert_eq!(session.confirm_auth(None), "535 Authentication failed");
        assert_eq!(session.authenticated_call(), None);
    }

    #[test]
    fn mail_from_needs_a_login() {
        let mut session = connected();
        assert_eq!(
            session.process_line("MAIL FROM:<sysop@n7lem>"),
            reply("530 Authentication required")
        );
    }

    #[test]
    fn the_sender_is_the_login_and_no_one_else() {
        let mut session = authenticated();
        assert_eq!(
            session.process_line("MAIL FROM:<n7lem@n7lem>"),
            reply("553 N7LEM is not your callsign")
        );
        assert_eq!(session.process_line("MAIL FROM:<Sysop@n7lem>"), reply("250 OK"));
        rcpt(&mut session, "RCPT TO:<vk2dot@n7lem>");
        session.process_line("DATA");
        session.process_line("Subject: Test");
        session.process_line("");
        session.process_line("Body text");
        assert_eq!(
            session.process_line("."),
            vec![Response::StoreMessage {
                from: urf::station::testing::who("SYSOP"),
                to: vec![urf_mail::message::testing::station("VK2DOT", "")],
                message_id: None,
                subject: "Test".into(),
                body: "Body text".into(),
                attachments: Vec::new(),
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
        assert_eq!(session.process_line("MAIL FROM:<sysop@n7lem>"), reply("250 OK"));
        assert_eq!(rcpt(&mut session, "RCPT TO:<vk2dot@n7lem>"), reply("250 OK"));
        assert_eq!(rcpt(&mut session, "RCPT TO:<w1aw@n7lem>"), reply("250 OK"));
        assert_eq!(
            session.state,
            State::RcptTo {
                from: urf::station::testing::who("SYSOP"),
                to: vec![
                    urf_mail::message::testing::station("VK2DOT", ""),
                    urf_mail::message::testing::station("W1AW", "")
                ]
            }
        );
    }

    #[test]
    fn the_101st_recipient_is_452_and_the_message_goes_to_the_100_before_it() {
        let mut session = authenticated();
        session.process_line("MAIL FROM:<sysop@n7lem>");
        for number in 0..100 {
            let recipient = format!("RCPT TO:<k{number}@n7lem>");
            assert_eq!(rcpt(&mut session, &recipient), reply("250 OK"), "{recipient}");
        }
        assert_eq!(rcpt(&mut session, "RCPT TO:<w1aw@n7lem>"), reply("452 Too many recipients"));
        session.process_line("DATA");
        let stored = session.process_line(".");
        let [Response::StoreMessage { to, .. }] = stored.as_slice() else { panic!("{stored:?}") };
        assert_eq!(to.len(), 100);
        assert_eq!(to[99], urf_mail::message::testing::station("K99", ""));
    }

    #[test]
    fn a_message_one_octet_over_the_largest_size_is_552_and_the_next_is_accepted() {
        let mut session = authenticated();
        for line in ["MAIL FROM:<sysop@n7lem>", "RCPT TO:<w1aw@n7lem>", "DATA"] {
            rcpt(&mut session, line);
        }
        assert_eq!(session.process_line(&vec![b'a'; 67_108_863]), Vec::new());
        assert_eq!(session.process_line("more"), Vec::new());
        assert_eq!(session.process_line("."), reply("552 Message exceeds maximum size"));
        for line in ["MAIL FROM:<sysop@n7lem>", "RCPT TO:<w1aw@n7lem>", "DATA", "", "Short"] {
            rcpt(&mut session, line);
        }
        assert_eq!(
            session.process_line("."),
            vec![Response::StoreMessage {
                from: sysop(),
                to: vec![urf_mail::message::testing::station("W1AW", "")],
                message_id: None,
                subject: "".into(),
                body: "\nShort".into(),
                attachments: Vec::new(),
            }]
        );
    }

    #[test]
    fn mail_from_with_a_size_over_the_largest_is_552() {
        let mut session = authenticated();
        assert_eq!(
            session.process_line("MAIL FROM:<sysop@n7lem> SIZE=67108865"),
            reply("552 Message exceeds maximum size")
        );
        assert_eq!(*session.state(), State::Ready);
        assert_eq!(session.process_line("MAIL FROM:<sysop@n7lem> SIZE=67108864"), reply("250 OK"));
    }

    #[test]
    fn a_recipient_is_read_as_linbpq_reads_it() {
        let node = "N7LEM".parse::<station::Id>().unwrap();
        let email = |text: &str| message::Destination::Email(text.parse().unwrap());
        let station = urf_mail::message::testing::station;
        assert_eq!(recipient("vk2dot@n7lem", &node), Ok(station("VK2DOT", "")));
        assert_eq!(recipient("vk2dot@n7lem.ampr.org", &node), Ok(station("VK2DOT", "")));
        assert_eq!(recipient("w1aw@w1aw.noam", &node), Ok(station("W1AW", "W1AW.NOAM")));
        assert_eq!(
            recipient("smtp/John.Doe@Example.com", &node),
            Ok(email("John.Doe@Example.com"))
        );
        assert_eq!(
            recipient("smtp/nobody", &node),
            Err("553 \"nobody\" is not an email address".to_owned())
        );
    }

    #[test]
    fn a_recipient_with_octets_in_hex_is_the_word_of_those_octets() {
        let node = "N7LEM".parse::<station::Id>().unwrap();
        let station = urf_mail::message::testing::station;
        assert_eq!(recipient("m%DCller@n7lem", &node), Ok(station(b"M\xDCLLER".as_slice(), "")));
        assert_eq!(
            recipient("m%c3%bcller@w1aw.noam", &node),
            Ok(station("MüLLER".as_bytes(), "W1AW.NOAM"))
        );
        assert_eq!(
            recipient("m%zz@n7lem", &node),
            Err(r#"553 "m%zz@n7lem" is not an addressee"#.to_owned())
        );
    }

    #[test]
    fn a_recipient_that_is_not_one_word_is_553() {
        let node = "N7LEM".parse::<station::Id>().unwrap();
        assert_eq!(
            recipient("all\rk 1@n7lem", &node),
            Err(r#"553 "all\rk 1@n7lem" is not an addressee"#.to_owned())
        );
        assert_eq!(recipient("", &node), Err(r#"553 "" is not an addressee"#.to_owned()));
        assert_eq!(
            recipient("k1abc@w1\u{1b}aw", &node),
            Err(r#"553 "k1abc@w1\x1baw" is not an addressee"#.to_owned())
        );
    }

    #[test]
    fn a_bbs_named_by_this_stations_callsign_is_this_one_whatever_the_ssid() {
        let node = "N7LEM-1".parse::<station::Id>().unwrap();
        let station = urf_mail::message::testing::station;
        assert_eq!(recipient("vk2dot@n7lem", &node), Ok(station("VK2DOT", "")));
        assert_eq!(recipient("vk2dot@n7lem-1", &node), Ok(station("VK2DOT", "")));
        assert_eq!(recipient("vk2dot@n7lem.ampr.org", &node), Ok(station("VK2DOT", "")));
        assert_eq!(recipient("w1aw@w1aw-1", &node), Ok(station("W1AW", "W1AW-1")));
    }

    #[tokio::test]
    async fn a_recipient_that_messagesd_refuses_is_refused_with_its_reason() {
        use tokio::io::AsyncReadExt;
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (stream, mut client) = tokio::io::duplex(4096);
        let mut conn = Connection {
            lines: Lines::new(stream, SILENCE),
            session: authenticated(),
            password_login: PasswordLogin::new(ts.users.auth.clone(), "SMTP"),
            node_id: &ts.my_id,
            messages: &ts.messagesd.messages,
            clock: urf::time::Clock::system(),
        };
        for line in [
            "MAIL FROM:<sysop@n7lem>",
            "RCPT TO:<k1abc-7@n7lem>",
            "RCPT TO:<k1abc-7@w1aw>",
            "RCPT TO:<sent@n7lem>",
            "RCPT TO:<w1aw/4@n7lem>",
            "RCPT TO:<smtp/John.Doe@Example.com>",
            "DATA",
        ] {
            let actions = conn.session.process_line(line);
            assert_eq!(conn.execute(&actions).await.unwrap(), ControlFlow::Continue(()));
        }
        drop(conn);

        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        assert_eq!(
            said,
            "250 OK\r\n\
             553 Mail goes to a callsign, and \"K1ABC-7\" has an SSID\r\n\
             553 Mail goes to a callsign, and \"K1ABC-7\" has an SSID\r\n\
             553 Mail cannot go to \"SENT\", because no area can have that name\r\n\
             553 Mail cannot go to \"W1AW/4\", because no area can have that name\r\n\
             550 Internet mail is not configured on this BBS\r\n\
             503 Bad sequence of commands\r\n"
        );
    }

    #[test]
    fn rcpt_and_data_out_of_order_are_503() {
        let mut session = authenticated();
        assert_eq!(
            rcpt(&mut session, "RCPT TO:<vk2dot@n7lem>"),
            reply("503 Bad sequence of commands")
        );
        assert_eq!(session.process_line("DATA"), reply("503 Bad sequence of commands"));
    }

    #[test]
    fn the_body_is_collected_silently_and_stored_at_the_dot() {
        let mut session = authenticated();
        session.process_line("MAIL FROM:<sysop@n7lem>");
        rcpt(&mut session, "RCPT TO:<vk2dot@n7lem>");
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
                from: urf::station::testing::who("SYSOP"),
                to: vec![urf_mail::message::testing::station("VK2DOT", "")],
                message_id: None,
                subject: "Hello World".into(),
                body: "This is the body\nSecond line".into(),
                attachments: Vec::new(),
            }]
        );
        assert_eq!(*session.state(), State::Ready);
    }

    #[test]
    fn a_mime_message_stores_its_text_part() {
        let mut session = authenticated();
        session.process_line("MAIL FROM:<sysop@n7lem>");
        rcpt(&mut session, "RCPT TO:<vk2dot@n7lem>");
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
                from: urf::station::testing::who("SYSOP"),
                to: vec![urf_mail::message::testing::station("VK2DOT", "")],
                message_id: None,
                subject: "Report".into(),
                body: "See the file.".into(),
                attachments: vec![urf_mail::Attachment::new(
                    "wx.txt".into(),
                    "text/plain".into(),
                    b"Sunny".to_vec(),
                )],
            }]
        );
    }

    #[test]
    fn rset_forgets_the_envelope() {
        let mut session = authenticated();
        session.process_line("MAIL FROM:<sysop@n7lem>");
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
        session.process_line("MAIL FROM:<sysop@n7lem>");
        rcpt(&mut session, "RCPT TO:<dst@n7lem>");
        session.process_line("DATA");
        session.process_line("Subject: Dots");
        session.process_line("");
        session.process_line("..leading dot");
        session.process_line("normal line");
        assert_eq!(
            session.process_line("."),
            vec![Response::StoreMessage {
                from: urf::station::testing::who("SYSOP"),
                to: vec![urf_mail::message::testing::station("DST", "")],
                message_id: None,
                subject: "Dots".into(),
                body: ".leading dot\nnormal line".into(),
                attachments: Vec::new(),
            }]
        );
    }
}
