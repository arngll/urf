// SPDX-License-Identifier: ISC

//! POP3 server state machine — pure logic, no I/O.
//!
//! Implements a minimal POP3 server (RFC 1939) for retrieving personal
//! messages. Messages are identified by their BBS message ID.
//!
//! ## Supported commands
//!
//! USER, PASS, STAT, LIST, RETR, TOP, DELE, QUIT, NOOP, RSET, UIDL.

#[cfg(feature = "fuzz")]
pub mod fuzz;

use urf_mail::message;

/// POP3 session states.
#[derive(Debug, PartialEq)]
pub(crate) enum State {
    /// Waiting for USER command.
    Authorization,
    /// USER given, waiting for PASS.
    UserGiven(station::Callsign),
    /// Authenticated, in transaction mode.
    Transaction { call: station::Callsign },
}

/// A mailbox entry: (sequence number, message ID, size in bytes).
#[derive(Debug, Clone)]
pub(crate) struct MailboxEntry {
    pub seq: usize,
    pub msg_id: message::Id,
    pub size: usize,
}

/// Actions produced by the POP3 session for the caller to handle.
#[derive(Debug, PartialEq)]
pub(crate) enum Response {
    /// Send a reply line to the client.
    Reply(String),
    RefuseLogin(String),
    /// Send multiple lines (multi-line response ending with ".").
    MultiLine(Vec<String>),
    /// Request the caller to verify credentials and populate the mailbox.
    FetchMailbox {
        call: station::Callsign,
        password: String,
    },
    /// Request the caller to retrieve a message body.
    RetrieveMessage(message::Id),
    /// Request the caller to retrieve a message's headers and the
    /// first `lines` lines of its body (RFC 1939 section 7, TOP).
    RetrieveTop {
        id: message::Id,
        lines: usize,
    },
    Update,
    /// Close the connection.
    Close,
}

/// A POP3 session state machine.
pub(crate) struct Session {
    state: State,
    /// Node callsign (for greeting).
    node_id: station::Id,
    /// Mailbox entries (populated by caller after FetchMailbox).
    mailbox: Vec<MailboxEntry>,
    /// Messages marked for deletion (committed on QUIT).
    deleted: Vec<message::Id>,
}

impl Session {
    pub(crate) fn new(node_id: station::Id) -> Self {
        Self { state: State::Authorization, node_id, mailbox: Vec::new(), deleted: Vec::new() }
    }

    /// Get the current state.
    #[cfg(test)]
    pub(crate) fn state(&self) -> &State {
        &self.state
    }

    /// Get deleted message IDs (for commit on QUIT).
    pub(crate) fn deleted(&self) -> &[message::Id] {
        &self.deleted
    }

    /// Called when a client connects. Returns the greeting.
    pub(crate) fn on_connect(&self) -> String {
        format!("+OK {} ubb POP3 server ready", self.node_id)
    }

    /// Process one line of input from the client.
    pub(crate) fn process_line(&mut self, line: &(impl AsRef<[u8]> + ?Sized)) -> Vec<Response> {
        let Ok(line) = str::from_utf8(line.as_ref()) else {
            return vec![Response::Reply("-ERR A command is ASCII".into())];
        };
        let (cmd, arg) = internet_utils::serve::command_and_args(line);

        match &self.state {
            State::Authorization => match cmd.as_str() {
                "USER" => {
                    if arg.is_empty() {
                        return vec![Response::Reply("-ERR Missing username".into())];
                    }
                    let Ok(call) = arg.parse::<station::Callsign>() else {
                        return vec![Response::RefuseLogin(format!(
                            "-ERR {arg} is not a callsign"
                        ))];
                    };
                    self.state = State::UserGiven(call);
                    vec![Response::Reply(format!("+OK User {arg} accepted"))]
                }
                "QUIT" => vec![Response::Reply("+OK Goodbye".into()), Response::Close],
                _ => vec![Response::Reply("-ERR Unknown command".into())],
            },

            State::UserGiven(call) => match cmd.as_str() {
                "PASS" => {
                    if arg.is_empty() {
                        return vec![Response::Reply("-ERR Missing password".into())];
                    }
                    // Return FetchMailbox with credentials for the server wiring to verify.
                    // The caller must call confirm_auth() with the result.
                    vec![Response::FetchMailbox { call: *call, password: arg.to_string() }]
                }
                "QUIT" => {
                    self.state = State::Authorization;
                    vec![Response::Reply("+OK Goodbye".into()), Response::Close]
                }
                _ => vec![Response::Reply("-ERR Unknown command".into())],
            },

            State::Transaction { .. } => match cmd.as_str() {
                "STAT" => self.handle_stat(),
                "LIST" => self.handle_list(arg),
                "RETR" => self.handle_retr(arg),
                "TOP" => self.handle_top(arg),
                "DELE" => self.handle_dele(arg),
                "NOOP" => vec![Response::Reply("+OK".into())],
                "RSET" => self.handle_rset(),
                "UIDL" => self.handle_uidl(arg),
                "QUIT" => Self::handle_quit(),
                _ => vec![Response::Reply("-ERR Unknown command".into())],
            },
        }
    }

    /// Confirm or reject authentication after FetchMailbox.  `maildrop`
    /// is the operator and their messages, or `None` if authentication
    /// failed.
    pub(crate) fn confirm_auth(
        &mut self,
        maildrop: Option<(station::Callsign, Vec<MailboxEntry>)>,
    ) -> String {
        if let Some((call, entries)) = maildrop {
            self.state = State::Transaction { call };
            self.mailbox = entries;
            let count = self.active_count();
            let size = self.active_size();
            format!("+OK Maildrop has {count} messages ({size} octets)")
        } else {
            self.state = State::Authorization;
            "-ERR Authentication failed".into()
        }
    }

    fn active_entries(&self) -> impl Iterator<Item = &MailboxEntry> {
        self.mailbox.iter().filter(|e| !self.deleted.contains(&e.msg_id))
    }

    fn active_count(&self) -> usize {
        self.active_entries().count()
    }

    fn active_size(&self) -> usize {
        self.active_entries().map(|e| e.size).sum()
    }

    fn find_entry(&self, seq: usize) -> Option<&MailboxEntry> {
        self.mailbox.iter().find(|e| e.seq == seq)
    }

    fn handle_stat(&self) -> Vec<Response> {
        vec![Response::Reply(format!("+OK {} {}", self.active_count(), self.active_size()))]
    }

    fn handle_list(&self, arg: &str) -> Vec<Response> {
        if arg.is_empty() {
            let mut lines = vec![format!(
                "+OK {} messages ({} octets)",
                self.active_count(),
                self.active_size(),
            )];
            for entry in self.active_entries() {
                lines.push(format!("{} {}", entry.seq, entry.size));
            }
            lines.push(".".into());
            vec![Response::MultiLine(lines)]
        } else {
            if let Ok(seq) = arg.parse::<usize>()
                && let Some(entry) = self.find_entry(seq)
            {
                if self.deleted.contains(&entry.msg_id) {
                    return vec![Response::Reply("-ERR Message deleted".into())];
                }
                return vec![Response::Reply(format!("+OK {} {}", entry.seq, entry.size))];
            }
            vec![Response::Reply("-ERR No such message".into())]
        }
    }

    fn handle_retr(&self, arg: &str) -> Vec<Response> {
        if let Ok(seq) = arg.parse::<usize>()
            && let Some(entry) = self.find_entry(seq)
        {
            if self.deleted.contains(&entry.msg_id) {
                return vec![Response::Reply("-ERR Message deleted".into())];
            }
            return vec![Response::RetrieveMessage(entry.msg_id)];
        }
        vec![Response::Reply("-ERR No such message".into())]
    }

    fn handle_top(&self, arg: &str) -> Vec<Response> {
        let mut parts = arg.split_whitespace();
        let (Some(seq), Some(lines), None) = (
            parts.next().and_then(|s| s.parse::<usize>().ok()),
            parts.next().and_then(|n| n.parse::<usize>().ok()),
            parts.next(),
        ) else {
            return vec![Response::Reply("-ERR Syntax: TOP msg n".into())];
        };
        let Some(entry) = self.find_entry(seq) else {
            return vec![Response::Reply("-ERR No such message".into())];
        };
        if self.deleted.contains(&entry.msg_id) {
            return vec![Response::Reply("-ERR Message deleted".into())];
        }
        vec![Response::RetrieveTop { id: entry.msg_id, lines }]
    }

    fn handle_dele(&mut self, arg: &str) -> Vec<Response> {
        if let Ok(seq) = arg.parse::<usize>()
            && let Some(entry) = self.find_entry(seq)
        {
            let msg_id = entry.msg_id;
            if self.deleted.contains(&msg_id) {
                return vec![Response::Reply("-ERR Message already deleted".into())];
            }
            self.deleted.push(msg_id);
            return vec![Response::Reply(format!("+OK Message {seq} deleted"))];
        }
        vec![Response::Reply("-ERR No such message".into())]
    }

    fn handle_rset(&mut self) -> Vec<Response> {
        let count = self.deleted.len();
        self.deleted.clear();
        vec![Response::Reply(format!("+OK {count} messages undeleted"))]
    }

    fn handle_uidl(&self, arg: &str) -> Vec<Response> {
        if arg.is_empty() {
            let mut lines = vec!["+OK".into()];
            for entry in self.active_entries() {
                lines.push(format!("{} {}", entry.seq, entry.msg_id));
            }
            lines.push(".".into());
            vec![Response::MultiLine(lines)]
        } else {
            if let Ok(seq) = arg.parse::<usize>()
                && let Some(entry) = self.find_entry(seq)
            {
                if self.deleted.contains(&entry.msg_id) {
                    return vec![Response::Reply("-ERR Message deleted".into())];
                }
                return vec![Response::Reply(format!("+OK {} {}", entry.seq, entry.msg_id))];
            }
            vec![Response::Reply("-ERR No such message".into())]
        }
    }

    fn handle_quit() -> Vec<Response> {
        // On QUIT, deletions are committed by the caller
        vec![Response::Update, Response::Close]
    }
}

// --- Server wiring ---

use std::ops::ControlFlow;
use std::time::Duration;

use bstr::{BString, ByteSlice as _};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use urf::station;

use internet_utils::rfc822;
use internet_utils::serve::Error;
use internet_utils::serve::Lines;
use messagesd_client::Refusal;
use messagesd_client::message::Requester;
use userd_client::{Checked, PasswordLogin, auth};

const SILENCE: Duration = Duration::from_secs(600);

pub const UNAVAILABLE: &str = "-ERR [SYS/TEMP] Service not available";

pub async fn serve<S>(
    stream: S,
    auth: &auth::AuthService,
    home: &rfc822::Station,
    messages: &messagesd_client::message::Handle,
) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut conn = Connection {
        lines: Lines::new(stream, SILENCE),
        session: Session::new(home.id),
        password_login: PasswordLogin::new(auth.clone(), "POP3"),
        home,
        messages,
        requester: Requester::Anonymous,
    };
    let greeting = conn.session.on_connect();
    conn.line(&greeting).await?;

    conn.converse().await
}

struct Connection<'a, S> {
    lines: Lines<S>,
    session: Session,
    password_login: PasswordLogin,
    home: &'a rfc822::Station,
    messages: &'a messagesd_client::message::Handle,
    requester: Requester,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<'_, S> {
    async fn line(&mut self, text: &str) -> Result<(), std::io::Error> {
        self.lines.line(text).await
    }

    async fn converse(&mut self) -> Result<(), Error> {
        while let Some(result) = self.lines.next().await {
            let line = result?;
            for action in self.session.process_line(&line) {
                if self.respond(action).await?.is_break() {
                    return Ok(self.lines.flush().await?);
                }
            }
        }
        Ok(())
    }

    async fn respond(&mut self, response: Response) -> Result<ControlFlow<()>, Error> {
        match response {
            Response::Reply(text) => self.line(&text).await?,
            Response::RefuseLogin(text) => {
                let next = self.password_login.refuse().await;
                self.line(&text).await?;
                return Ok(next);
            }
            Response::MultiLine(lines) => {
                for line in &lines {
                    self.line(line).await?;
                }
            }
            Response::FetchMailbox { call, password } => return self.login(call, &password).await,
            Response::RetrieveMessage(id) => self.retrieve(id, None).await?,
            Response::RetrieveTop { id, lines } => self.retrieve(id, Some(lines)).await?,
            Response::Update => {
                let answer = self.update().await;
                self.line(answer).await?;
            }
            Response::Close => return Ok(ControlFlow::Break(())),
        }
        Ok(ControlFlow::Continue(()))
    }

    async fn login(
        &mut self,
        operator: station::Callsign,
        password: &str,
    ) -> Result<ControlFlow<()>, Error> {
        match self.password_login.check(&operator, password).await {
            Checked::LoggedIn(login) => {
                self.requester = Requester::logged_in(operator, login.roles);
            }
            Checked::Refused(next) => {
                let refused = self.session.confirm_auth(None);
                self.line(&refused).await?;
                return Ok(next);
            }
            Checked::Unanswered => {
                self.line(UNAVAILABLE).await?;
                return Ok(ControlFlow::Break(()));
            }
        }
        let answer = match self.entries(&operator).await {
            Ok(entries) => self.session.confirm_auth(Some((operator, entries))),
            Err(e) => {
                log::error!("POP3 store error: {e}");
                "-ERR [SYS/TEMP] Server error".to_owned()
            }
        };
        self.line(&answer).await?;
        Ok(ControlFlow::Continue(()))
    }

    async fn entries(
        &self,
        operator: &station::Callsign,
    ) -> Result<Vec<MailboxEntry>, messagesd_client::Error> {
        let limit = messagesd_client::message::LIST_LIMIT;
        let listed = self.messages.list_for_user(operator, message::Id(0), limit).await?;
        let mut entries = Vec::with_capacity(listed.len());
        for (message::Entry { header, .. }, seq) in listed.iter().zip(1..) {
            let body = self.messages.read_body(header.id, self.requester).await;
            let text = match body {
                Ok(body) => with_crlf(&body),
                Err(e) => {
                    log::error!("POP3 store error for message #{}: {e}", header.id);
                    Vec::new()
                }
            };
            let size = rfc822::size(header, &text, self.home);
            entries.push(MailboxEntry { seq, msg_id: header.id, size });
        }
        Ok(entries)
    }

    async fn found(
        &self,
        id: message::Id,
    ) -> Result<(message::Header, Vec<u8>, Vec<Vec<u8>>), messagesd_client::Error> {
        let header = self.messages.get_header(id, self.requester).await?;
        let body = self.messages.read_body(id, self.requester).await?;
        let files = self.messages.read_attachments(&header, self.requester).await?;
        Ok((header, with_crlf(&body), files))
    }

    /// Write a message as RFC 822 text: all of it, or its headers and the
    /// first `top` lines of its body.
    async fn retrieve(
        &mut self,
        id: message::Id,
        top: Option<usize>,
    ) -> Result<(), std::io::Error> {
        let found = self.found(id).await;
        let stream = self.lines.stream();
        let (header, body, files) = match found {
            Ok(found) => found,
            Err(messagesd_client::Error::Refused(Refusal::NotFound(_) | Refusal::NotYours(_))) => {
                return stream.write_all(b"-ERR Message not found\r\n").await;
            }
            Err(e) => {
                log::error!("POP3 store error: {e}");
                return stream.write_all(b"-ERR [SYS/TEMP] Server error\r\n").await;
            }
        };
        let text: BString = match top {
            None => {
                let full = rfc822::render(&header, &body, &files, self.home);
                stream.write_all(format!("+OK {} octets\r\n", full.len()).as_bytes()).await?;
                full
            }
            Some(lines) => {
                stream.write_all(b"+OK\r\n").await?;
                let headers = rfc822::headers(&header, &body, self.home);
                let text = rfc822::text(&header, &body, &files, self.home);
                let top = bstr::join("\r\n", text.lines().take(lines));
                [headers.as_bytes(), b"\r\n", &top].concat().into()
            }
        };
        internet_utils::wire::write_dot_stuffed(stream, &text).await
    }

    async fn update(&self) -> &'static str {
        let deleted = self.session.deleted();
        if deleted.is_empty() {
            return "+OK Goodbye";
        }
        let Some(operator) = self.requester.callsign() else {
            return "+OK Goodbye";
        };
        let maildrop = message::Area::of_user(operator);
        match self.messages.discard(&maildrop, deleted, self.requester).await {
            Ok(()) => "+OK Goodbye",
            Err(e) => {
                log::error!("POP3 deletions: {e}");
                "-ERR Some deleted messages not removed"
            }
        }
    }
}

fn with_crlf(body: &[u8]) -> Vec<u8> {
    bstr::concat(body.lines().flat_map(|line| [line, b"\r\n"]))
}

#[cfg(test)]
mod model;

#[cfg(test)]
mod tests {
    use super::*;
    use urf::station::testing::who;
    use urf_mail::message::testing::{area, name};

    fn reply(text: &str) -> Vec<Response> {
        vec![Response::Reply(text.to_owned())]
    }

    fn make_mailbox() -> Vec<MailboxEntry> {
        vec![
            MailboxEntry { seq: 1, msg_id: message::Id(100), size: 500 },
            MailboxEntry { seq: 2, msg_id: message::Id(200), size: 300 },
            MailboxEntry { seq: 3, msg_id: message::Id(300), size: 150 },
        ]
    }

    fn connected() -> Session {
        let session = Session::new("N7LEM".parse::<station::Id>().unwrap());
        session.on_connect();
        session
    }

    fn auth_session() -> Session {
        let mut session = connected();
        assert_eq!(session.process_line("USER N7LEM"), reply("+OK User N7LEM accepted"));
        assert_eq!(
            session.process_line("PASS secret"),
            vec![Response::FetchMailbox { call: who("N7LEM"), password: "secret".into() }]
        );
        assert_eq!(
            session.confirm_auth(Some((urf::station::testing::who("N7LEM"), make_mailbox()))),
            "+OK Maildrop has 3 messages (950 octets)"
        );
        session
    }

    #[test]
    fn the_greeting_names_the_node() {
        let session = Session::new("N7LEM".parse::<station::Id>().unwrap());
        assert_eq!(session.on_connect(), "+OK N7LEM ubb POP3 server ready");
    }

    #[test]
    fn user_then_pass_has_the_mailbox_fetched_and_the_login_is_proved_by_its_answer() {
        let mut session = connected();
        assert_eq!(session.process_line("USER n7lem"), reply("+OK User n7lem accepted"));
        assert_eq!(
            session.process_line("PASS mypassword"),
            vec![Response::FetchMailbox { call: who("N7LEM"), password: "mypassword".into() }]
        );
        assert_eq!(*session.state(), State::UserGiven(who("N7LEM")), "not proved yet");

        assert_eq!(session.confirm_auth(None), "-ERR Authentication failed");
        assert_eq!(*session.state(), State::Authorization);

        session.process_line("USER n7lem");
        session.process_line("PASS mypassword");
        assert_eq!(
            session.confirm_auth(Some((urf::station::testing::who("N7LEM"), Vec::new()))),
            "+OK Maildrop has 0 messages (0 octets)"
        );
        assert_eq!(*session.state(), State::Transaction { call: who("N7LEM") });
    }

    #[test]
    fn a_missing_name_or_password_is_refused_and_pass_needs_user_first() {
        let mut session = connected();
        assert_eq!(session.process_line("USER"), reply("-ERR Missing username"));
        assert_eq!(session.process_line("PASS x"), reply("-ERR Unknown command"));
        session.process_line("USER test");
        assert_eq!(session.process_line("PASS"), reply("-ERR Missing password"));
    }

    #[test]
    fn stat_counts_what_is_not_deleted() {
        let mut session = auth_session();
        assert_eq!(session.process_line("STAT"), reply("+OK 3 950"));
        session.process_line("DELE 2");
        assert_eq!(session.process_line("STAT"), reply("+OK 2 650"));
    }

    #[test]
    fn list_answers_every_message_or_the_one_asked_for() {
        let mut session = auth_session();
        assert_eq!(
            session.process_line("LIST"),
            vec![Response::MultiLine(vec![
                "+OK 3 messages (950 octets)".into(),
                "1 500".into(),
                "2 300".into(),
                "3 150".into(),
                ".".into(),
            ])]
        );
        assert_eq!(session.process_line("LIST 2"), reply("+OK 2 300"));
        assert_eq!(session.process_line("LIST 9"), reply("-ERR No such message"));
        session.process_line("DELE 2");
        assert_eq!(session.process_line("LIST 2"), reply("-ERR Message deleted"));
    }

    #[test]
    fn retr_names_the_message_to_send() {
        let mut session = auth_session();
        assert_eq!(
            session.process_line("RETR 1"),
            vec![Response::RetrieveMessage(message::Id(100))]
        );
        assert_eq!(session.process_line("RETR 9"), reply("-ERR No such message"));
        session.process_line("DELE 1");
        assert_eq!(session.process_line("RETR 1"), reply("-ERR Message deleted"));
    }

    #[test]
    fn top() {
        let mut session = auth_session();
        assert_eq!(
            session.process_line("TOP 2 5"),
            vec![Response::RetrieveTop { id: message::Id(200), lines: 5 }]
        );
        assert_eq!(
            session.process_line("TOP 2"),
            reply("-ERR Syntax: TOP msg n"),
            "the line count is not optional (RFC 1939 section 7)"
        );
        assert_eq!(session.process_line("TOP 9 0"), reply("-ERR No such message"));
    }

    #[test]
    fn dele_marks_once_and_quit_commits() {
        let mut session = auth_session();
        assert_eq!(session.process_line("DELE 2"), reply("+OK Message 2 deleted"));
        assert_eq!(session.process_line("DELE 2"), reply("-ERR Message already deleted"));
        assert_eq!(session.process_line("DELE 9"), reply("-ERR No such message"));
        session.process_line("DELE 3");
        assert_eq!(session.process_line("QUIT"), vec![Response::Update, Response::Close]);
        assert_eq!(session.deleted(), &[message::Id(200), message::Id(300)]);
    }

    #[test]
    fn rset_unmarks() {
        let mut session = auth_session();
        session.process_line("DELE 1");
        session.process_line("DELE 2");
        assert_eq!(session.process_line("RSET"), reply("+OK 2 messages undeleted"));
        assert_eq!(session.deleted(), &[]);
    }

    #[test]
    fn uidl_answers_every_message_or_the_one_asked_for() {
        let mut session = auth_session();
        assert_eq!(
            session.process_line("UIDL"),
            vec![Response::MultiLine(vec![
                "+OK".into(),
                "1 100".into(),
                "2 200".into(),
                "3 300".into(),
                ".".into(),
            ])]
        );
        assert_eq!(session.process_line("UIDL 2"), reply("+OK 2 200"));
        assert_eq!(session.process_line("UIDL 9"), reply("-ERR No such message"));
    }

    #[test]
    fn noop_is_ok_and_quit_before_a_login_closes_with_nothing_to_delete() {
        let mut session = auth_session();
        assert_eq!(session.process_line("NOOP"), reply("+OK"));
        let mut session = connected();
        assert_eq!(
            session.process_line("QUIT"),
            vec![Response::Reply("+OK Goodbye".into()), Response::Close]
        );
    }

    #[test]
    fn a_transaction_command_before_a_login_is_unknown() {
        let mut session = connected();
        assert_eq!(session.process_line("STAT"), reply("-ERR Unknown command"));
    }
    fn a_station_with_one_message_for_k1abc() -> (testkit::messagesd::TestStation, message::Id) {
        let (station, _cancel) = testkit::messagesd::spawn_station();
        let header = urf_mail::message::testing::new_message(
            message::Type::Personal,
            "N7LEM",
            "K1ABC",
            "Test",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        let id = station.store.messages.create_message(header, "hello").unwrap();
        (station, id)
    }

    #[tokio::test]
    async fn the_transcript_of_a_login_a_deletion_and_a_quit_and_the_message_is_killed() {
        let (station, id) = a_station_with_one_message_for_k1abc();
        station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let (near, mut far) = tokio::io::duplex(4096);
        let server = serve(near, &station.users.auth, &station.home, &station.messagesd.messages);
        let client = async move {
            far.write_all(b"USER K1ABC\r\nPASS hunter2\r\nDELE 1\r\nQUIT\r\n").await.unwrap();
            let mut heard = Vec::new();
            tokio::io::AsyncReadExt::read_to_end(&mut far, &mut heard).await.unwrap();
            String::from_utf8(heard).unwrap()
        };
        let (served, heard) = tokio::join!(server, client);
        served.unwrap();
        assert_eq!(
            heard,
            "+OK N7LEM ubb POP3 server ready\r\n\
             +OK User K1ABC accepted\r\n\
             +OK Maildrop has 1 messages (126 octets)\r\n\
             +OK Message 1 deleted\r\n\
             +OK Goodbye\r\n"
        );
        assert!(
            station.messagesd.messages.get_header(id, Requester::Station).await.unwrap().killed
        );
    }

    #[tokio::test]
    async fn a_deleted_message_that_the_user_filed_in_an_area_stays_there() {
        let (station, id) = a_station_with_one_message_for_k1abc();
        station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let messages = &station.messagesd.messages;
        let k1abc = Requester::User(who("K1ABC"));
        let saved = area("K1ABC/SAVED");
        messages.make_area(&saved, k1abc).await.unwrap();
        messages.file(&[name("K1ABC/1")], &saved, k1abc).await.unwrap();

        let (near, mut far) = tokio::io::duplex(4096);
        far.write_all(b"USER K1ABC\r\nPASS hunter2\r\nDELE 1\r\nQUIT\r\n").await.unwrap();
        serve(near, &station.users.auth, &station.home, messages).await.unwrap();

        assert_eq!(
            messages.places(id).await.unwrap(),
            [name("N7LEM/SENT/1"), name("K1ABC/SAVED/1")]
        );
        assert!(!messages.get_header(id, k1abc).await.unwrap().killed);
    }

    #[tokio::test(start_paused = true)]
    async fn a_login_that_userd_does_not_answer_within_five_seconds_is_a_temporary_error() {
        use urf::telemetry::testing::{keep_warnings, warnings_about};
        let (station, _cancel) = testkit::messagesd::spawn_station();
        keep_warnings();
        let (users, _asked) = userd::test_util::client_withholding(&["LogIn"]);
        let (near, mut client) = tokio::io::duplex(4096);
        client.write_all(b"USER G4KLX\r\nPASS hunter2\r\nQUIT\r\n").await.unwrap();
        let asked = tokio::time::Instant::now();
        serve(near, &users.auth, &station.home, &station.messagesd.messages).await.unwrap();
        assert_eq!(asked.elapsed(), std::time::Duration::from_secs(5));
        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        assert_eq!(
            said,
            "+OK N7LEM ubb POP3 server ready\r\n\
             +OK User G4KLX accepted\r\n\
             -ERR [SYS/TEMP] Service not available\r\n"
        );
        assert_eq!(
            warnings_about("G4KLX"),
            ["G4KLX cannot be checked: userd did not answer within 5s"]
        );
    }

    async fn failed_logins(typed: &str) -> (String, std::time::Duration) {
        let (station, _cancel) = testkit::messagesd::spawn_station();
        station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let (near, mut client) = tokio::io::duplex(4096);
        client.write_all(typed.as_bytes()).await.unwrap();
        let start = tokio::time::Instant::now();
        serve(near, &station.users.auth, &station.home, &station.messagesd.messages).await.unwrap();
        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        (said, start.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn the_fourth_wrong_password_is_answered_after_five_seconds() {
        let (said, took) =
            failed_logins(&("USER K1ABC\r\nPASS wrong\r\n".repeat(4) + "QUIT\r\n")).await;
        let refused = "+OK User K1ABC accepted\r\n-ERR Authentication failed\r\n".repeat(4);
        assert_eq!(said, format!("+OK N7LEM ubb POP3 server ready\r\n{refused}+OK Goodbye\r\n"));
        assert_eq!(took, std::time::Duration::from_secs(5));
    }

    #[tokio::test(start_paused = true)]
    async fn the_tenth_wrong_password_is_answered_and_the_connection_closes() {
        let (said, took) =
            failed_logins(&("USER K1ABC\r\nPASS wrong\r\n".repeat(10) + "QUIT\r\n")).await;
        let refused = "+OK User K1ABC accepted\r\n-ERR Authentication failed\r\n".repeat(10);
        assert_eq!(said, format!("+OK N7LEM ubb POP3 server ready\r\n{refused}"));
        assert_eq!(took, std::time::Duration::from_secs(105));
    }

    #[tokio::test(start_paused = true)]
    async fn a_login_under_a_name_that_is_no_callsign_counts_as_a_failed_one() {
        let (said, took) = failed_logins(&("USER first.last\r\n".repeat(4) + "QUIT\r\n")).await;
        let refused = "-ERR first.last is not a callsign\r\n".repeat(4);
        assert_eq!(said, format!("+OK N7LEM ubb POP3 server ready\r\n{refused}+OK Goodbye\r\n"));
        assert_eq!(took, std::time::Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_login_while_userd_does_not_answer_is_a_temporary_error_and_the_connection_closes() {
        let (station, _cancel) = testkit::messagesd::spawn_station();
        let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
        let away = userd_client::Client::at(&nowhere).auth;
        let (near, mut client) = tokio::io::duplex(4096);
        client.write_all(b"USER K1ABC\r\nPASS hunter2\r\nQUIT\r\n").await.unwrap();
        serve(near, &away, &station.home, &station.messagesd.messages).await.unwrap();
        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        assert_eq!(
            said,
            "+OK N7LEM ubb POP3 server ready\r\n\
             +OK User K1ABC accepted\r\n\
             -ERR [SYS/TEMP] Service not available\r\n"
        );
    }

    #[tokio::test]
    async fn the_goodbye_is_flushed_before_the_connection_closes() {
        let (station, _cancel) = testkit::messagesd::spawn_station();
        let (near, mut far) = tokio::io::duplex(4096);
        far.write_all(b"QUIT\r\n").await.unwrap();
        let near = tokio::io::BufWriter::new(near);
        serve(near, &station.users.auth, &station.home, &station.messagesd.messages).await.unwrap();
        let mut heard = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut far, &mut heard).await.unwrap();
        assert_eq!(heard, "+OK N7LEM ubb POP3 server ready\r\n+OK Goodbye\r\n");
    }

    #[tokio::test]
    async fn the_size_of_a_message_is_the_number_of_octets_sent_for_it() {
        let (station, _id) = a_station_with_one_message_for_k1abc();
        station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let (near, mut far) = tokio::io::duplex(4096);
        let server = serve(near, &station.users.auth, &station.home, &station.messagesd.messages);
        let client = async move {
            far.write_all(b"USER K1ABC\r\nPASS hunter2\r\nLIST 1\r\nRETR 1\r\nQUIT\r\n")
                .await
                .unwrap();
            let mut heard = String::new();
            tokio::io::AsyncReadExt::read_to_string(&mut far, &mut heard).await.unwrap();
            heard
        };
        let (served, heard) = tokio::join!(server, client);
        served.unwrap();
        let message = "From: <n7lem@n7lem>\r\n\
                       To: <k1abc@n7lem>\r\n\
                       Subject: Test\r\n\
                       Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
                       Message-ID: <1@n7lem>\r\n\
                       \r\n\
                       hello\r\n";
        assert_eq!(message.len(), 126);
        assert_eq!(
            heard,
            format!(
                "+OK N7LEM ubb POP3 server ready\r\n\
                 +OK User K1ABC accepted\r\n\
                 +OK Maildrop has 1 messages (126 octets)\r\n\
                 +OK 1 126\r\n\
                 +OK 126 octets\r\n\
                 {message}.\r\n\
                 +OK Goodbye\r\n"
            )
        );
    }

    #[tokio::test]
    async fn a_message_with_an_attachment_is_sent_and_counted_with_it() {
        let (station, _cancel) = testkit::messagesd::spawn_station();
        station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let mut new = urf_mail::message::testing::new_message(
            message::Type::Personal,
            "N7LEM",
            "K1ABC",
            "Test",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        new.attachments = vec![urf_mail::Attachment::octet_stream("map.bin".into(), vec![1, 2])];
        station.store.messages.create_message(new, "hello").unwrap();
        let (near, mut far) = tokio::io::duplex(4096);
        far.write_all(b"USER K1ABC\r\nPASS hunter2\r\nTOP 1 5\r\nRETR 1\r\nQUIT\r\n")
            .await
            .unwrap();
        serve(near, &station.users.auth, &station.home, &station.messagesd.messages).await.unwrap();
        let mut heard = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut far, &mut heard).await.unwrap();
        let top = "From: <n7lem@n7lem>\r\n\
                   To: <k1abc@n7lem>\r\n\
                   Subject: Test\r\n\
                   Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
                   Message-ID: <1@n7lem>\r\n\
                   MIME-Version: 1.0\r\n\
                   Content-Type: multipart/mixed; boundary=\"=_1_n7lem\"\r\n\
                   Content-Transfer-Encoding: 7bit\r\n\
                   \r\n\
                   --=_1_n7lem\r\n\
                   Content-Type: text/plain; charset=us-ascii\r\n\
                   Content-Transfer-Encoding: 7bit\r\n\
                   \r\n\
                   hello\r\n";
        let rest = "\r\n\
                    --=_1_n7lem\r\n\
                    Content-Type: application/octet-stream\r\n\
                    Content-Disposition: attachment; filename=\"map.bin\"\r\n\
                    Content-Transfer-Encoding: base64\r\n\
                    \r\n\
                    AQI=\r\n\
                    \r\n\
                    --=_1_n7lem--\r\n";
        assert_eq!(top.len() + rest.len(), 491);
        assert_eq!(
            heard,
            format!(
                "+OK N7LEM ubb POP3 server ready\r\n\
                 +OK User K1ABC accepted\r\n\
                 +OK Maildrop has 1 messages (491 octets)\r\n\
                 +OK\r\n\
                 {top}.\r\n\
                 +OK 491 octets\r\n\
                 {top}{rest}.\r\n\
                 +OK Goodbye\r\n"
            )
        );
    }

    #[tokio::test]
    async fn a_message_that_is_not_utf_8_is_sent_as_its_octets_in_the_configured_character_set() {
        let (station, _cancel) = testkit::messagesd::spawn_station();
        station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let mut new = urf_mail::message::testing::new_message(
            message::Type::Personal,
            "N7LEM",
            "K1ABC",
            "",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        new.subject = b"Tr\xE8s bien".into();
        station.store.messages.create_message(new, b"\xC7a va ?\nOui").unwrap();
        let (near, mut far) = tokio::io::duplex(4096);
        far.write_all(b"USER K1ABC\r\nPASS hunter2\r\nTOP 1 1\r\nRETR 1\r\nRETR \xB9\r\nQUIT\r\n")
            .await
            .unwrap();
        serve(near, &station.users.auth, &station.home, &station.messagesd.messages).await.unwrap();
        let mut heard = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut far, &mut heard).await.unwrap();
        let top = b"From: <n7lem@n7lem>\r\n\
             To: <k1abc@n7lem>\r\n\
             Subject: =?iso-8859-1?Q?Tr=E8s_bien?=\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <1@n7lem>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=iso-8859-1\r\n\
             Content-Transfer-Encoding: 8bit\r\n\
             \r\n\
             \xC7a va ?\r\n";
        let size = top.len() + "Oui\r\n".len();
        let expected = [
            format!(
                "+OK N7LEM ubb POP3 server ready\r\n\
                 +OK User K1ABC accepted\r\n\
                 +OK Maildrop has 1 messages ({size} octets)\r\n\
                 +OK\r\n"
            )
            .as_bytes(),
            top,
            format!(".\r\n+OK {size} octets\r\n").as_bytes(),
            top,
            b"Oui\r\n.\r\n-ERR A command is ASCII\r\n+OK Goodbye\r\n",
        ]
        .concat();
        assert_eq!(heard.as_bstr(), expected.as_bstr());
    }

    #[tokio::test]
    async fn a_message_of_anothers_is_neither_sent_nor_deleted_and_quit_says_so() {
        let (station, id) = a_station_with_one_message_for_k1abc();
        let (near, mut far) = tokio::io::duplex(4096);
        let mut conn = Connection {
            lines: Lines::new(near, SILENCE),
            session: Session::new(station.my_id),
            password_login: PasswordLogin::new(station.users.auth.clone(), "POP3"),
            home: &station.home,
            messages: &station.messagesd.messages,
            requester: Requester::User(who("W1AW")),
        };
        conn.session.confirm_auth(Some((
            who("W1AW"),
            vec![MailboxEntry { seq: 1, msg_id: id, size: 126 }],
        )));

        far.write_all(b"RETR 1\r\nTOP 1 1\r\nDELE 1\r\nQUIT\r\n").await.unwrap();
        conn.converse().await.unwrap();

        drop(conn);
        let mut heard = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut far, &mut heard).await.unwrap();
        assert_eq!(
            heard,
            "-ERR Message not found\r\n\
             -ERR Message not found\r\n\
             +OK Message 1 deleted\r\n\
             -ERR Some deleted messages not removed\r\n"
        );
        assert!(
            !station.messagesd.messages.get_header(id, Requester::Station).await.unwrap().killed
        );
    }

    #[tokio::test]
    async fn a_quit_is_an_error_when_messagesd_does_not_make_the_deletions() {
        let (station, _cancel) = testkit::messagesd::spawn_station();
        let nowhere = urf::dial::Address::Unix("/nonexistent/messagesd.sock".into());
        let away = messagesd_client::Client::at(&nowhere).messages;
        let (near, mut far) = tokio::io::duplex(4096);
        let mut conn = Connection {
            lines: Lines::new(near, SILENCE),
            session: auth_session(),
            password_login: PasswordLogin::new(station.users.auth.clone(), "POP3"),
            home: &station.home,
            messages: &away,
            requester: Requester::User(who("N7LEM")),
        };
        far.write_all(b"DELE 2\r\nQUIT\r\n").await.unwrap();
        conn.converse().await.unwrap();

        drop(conn);
        let mut heard = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut far, &mut heard).await.unwrap();
        assert_eq!(heard, "+OK Message 2 deleted\r\n-ERR Some deleted messages not removed\r\n");
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_silent_for_ten_minutes_is_hung_up_on_without_a_word() {
        let (station, _cancel) = testkit::messagesd::spawn_station();
        let (near, mut client) = tokio::io::duplex(4096);
        let start = tokio::time::Instant::now();
        let served = serve(near, &station.users.auth, &station.home, &station.messagesd.messages);
        let served = tokio::time::timeout(std::time::Duration::from_secs(3600), served)
            .await
            .expect("the server gives the client up");
        assert_eq!(served.unwrap_err().to_string(), "the client has sent nothing for 10m");
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(600));
        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        assert_eq!(said, "+OK N7LEM ubb POP3 server ready\r\n");
    }

    #[tokio::test]
    async fn a_deletion_is_forgotten_when_the_client_falls_silent_before_a_quit() {
        let (station, id) = a_station_with_one_message_for_k1abc();
        station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let (near, mut far) = tokio::io::duplex(4096);
        let server = serve(near, &station.users.auth, &station.home, &station.messagesd.messages);
        let client = async {
            far.write_all(b"USER K1ABC\r\nPASS hunter2\r\nDELE 1\r\n").await.unwrap();
            let mut heard = Vec::new();
            while !heard.ends_with(b"+OK Message 1 deleted\r\n") {
                tokio::io::AsyncReadExt::read_buf(&mut far, &mut heard).await.unwrap();
            }
            tokio::time::pause();
        };
        let conversation = async { tokio::join!(server, client) };
        let (served, ()) = tokio::time::timeout(std::time::Duration::from_secs(3600), conversation)
            .await
            .expect("the server gives the client up");
        assert_eq!(served.unwrap_err().to_string(), "the client has sent nothing for 10m");
        tokio::time::resume();
        let header = station.messagesd.messages.get_header(id, Requester::Station).await;
        assert!(!header.unwrap().killed);
    }

    #[tokio::test]
    async fn a_deletion_is_forgotten_when_the_client_hangs_up_without_a_quit() {
        let (station, id) = a_station_with_one_message_for_k1abc();
        station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let (near, mut far) = tokio::io::duplex(4096);
        let server = serve(near, &station.users.auth, &station.home, &station.messagesd.messages);
        let client = async move {
            far.write_all(b"USER K1ABC\r\nPASS hunter2\r\nDELE 1\r\n").await.unwrap();
            let mut heard = Vec::new();
            while !heard.ends_with(b"+OK Message 1 deleted\r\n") {
                tokio::io::AsyncReadExt::read_buf(&mut far, &mut heard).await.unwrap();
            }
            drop(far);
        };
        let (served, ()) = tokio::join!(server, client);
        served.unwrap();
        assert!(
            !station.messagesd.messages.get_header(id, Requester::Station).await.unwrap().killed
        );
    }
    #[test]
    fn a_user_that_is_not_a_callsign_is_refused_before_the_password() {
        let mut session = connected();
        assert_eq!(
            session.process_line("USER first.last"),
            vec![Response::RefuseLogin("-ERR first.last is not a callsign".into())]
        );
        assert_eq!(*session.state(), State::Authorization);
    }
}
