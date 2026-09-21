// SPDX-License-Identifier: MIT

//! POP3 server state machine — pure logic, no I/O.
//!
//! Implements a minimal POP3 server (RFC 1939) for retrieving personal
//! messages. Messages are identified by their BBS message ID.
//!
//! ## Supported commands
//!
//! USER, PASS, STAT, LIST, RETR, TOP, DELE, QUIT, NOOP, RSET, UIDL.

use crate::types::message;

/// POP3 session states.
#[derive(Debug, PartialEq)]
pub enum State {
    /// Waiting for USER command.
    Authorization,
    /// USER given, waiting for PASS.
    UserGiven(String),
    /// Authenticated, in transaction mode.
    Transaction { call: String },
}

/// A mailbox entry: (sequence number, message ID, size in bytes).
#[derive(Debug, Clone)]
pub struct MailboxEntry {
    pub seq: usize,
    pub msg_id: message::Id,
    pub size: usize,
}

/// Actions produced by the POP3 session for the caller to handle.
#[derive(Debug, PartialEq)]
pub enum Response {
    /// Send a reply line to the client.
    Reply(String),
    /// Send multiple lines (multi-line response ending with ".").
    MultiLine(Vec<String>),
    /// Request the caller to verify credentials and populate the mailbox.
    FetchMailbox { call: String, password: String },
    /// Request the caller to retrieve a message body.
    RetrieveMessage(message::Id),
    /// Request the caller to retrieve a message's headers and the
    /// first `lines` lines of its body (RFC 1939 section 7, TOP).
    RetrieveTop { id: message::Id, lines: usize },
    /// Mark a message for deletion.
    DeleteMessage(message::Id),
    /// Close the connection.
    Close,
}

/// A POP3 session state machine.
pub struct Session {
    state: State,
    /// Node callsign (for greeting).
    node_id: String,
    /// Mailbox entries (populated by caller after FetchMailbox).
    mailbox: Vec<MailboxEntry>,
    /// Messages marked for deletion (committed on QUIT).
    deleted: Vec<message::Id>,
}

impl Session {
    pub fn new(node_id: &str) -> Self {
        Self {
            state: State::Authorization,
            node_id: node_id.to_string(),
            mailbox: Vec::new(),
            deleted: Vec::new(),
        }
    }

    /// Get the current state.
    pub fn state(&self) -> &State {
        &self.state
    }

    /// Get deleted message IDs (for commit on QUIT).
    pub fn deleted(&self) -> &[message::Id] {
        &self.deleted
    }

    /// Called when a client connects. Returns the greeting.
    pub fn on_connect(&mut self) -> Vec<Response> {
        vec![Response::Reply(format!("+OK {} noded POP3 server ready", self.node_id,))]
    }

    /// Process one line of input from the client.
    pub fn process_line(&mut self, line: &str) -> Vec<Response> {
        let line = line.trim();
        let parts: Vec<&str> = line.splitn(2, ' ').collect();
        let cmd = parts[0].to_ascii_uppercase();
        let arg = if parts.len() > 1 { parts[1].trim() } else { "" };

        match &self.state {
            State::Authorization => match cmd.as_str() {
                "USER" => {
                    if arg.is_empty() {
                        return vec![Response::Reply("-ERR Missing username".into())];
                    }
                    self.state = State::UserGiven(arg.to_ascii_uppercase());
                    vec![Response::Reply(format!("+OK User {arg} accepted"))]
                }
                "QUIT" => vec![Response::Reply("+OK Goodbye".into()), Response::Close],
                _ => vec![Response::Reply("-ERR Unknown command".into())],
            },

            State::UserGiven(_) => match cmd.as_str() {
                "PASS" => {
                    if arg.is_empty() {
                        return vec![Response::Reply("-ERR Missing password".into())];
                    }
                    let State::UserGiven(call) = &self.state else {
                        return vec![Response::Reply("-ERR Bad sequence of commands".into())];
                    };
                    // Return FetchMailbox with credentials for the server wiring to verify.
                    // The caller must call confirm_auth() with the result.
                    vec![Response::FetchMailbox { call: call.clone(), password: arg.to_string() }]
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
                "QUIT" => self.handle_quit(),
                _ => vec![Response::Reply("-ERR Unknown command".into())],
            },
        }
    }

    /// Confirm or reject authentication after FetchMailbox: the
    /// operator's maildrop, or nothing.
    pub fn confirm_auth(&mut self, mailbox: Option<Vec<MailboxEntry>>) -> Vec<Response> {
        let State::UserGiven(call) = &self.state else {
            return Vec::new();
        };
        match mailbox {
            Some(entries) => {
                self.state = State::Transaction { call: call.clone() };
                self.mailbox = entries;
                let count = self.active_count();
                let size = self.active_size();
                vec![Response::Reply(format!("+OK Maildrop has {count} messages ({size} octets)"))]
            }
            None => {
                self.state = State::Authorization;
                vec![Response::Reply("-ERR Authentication failed".into())]
            }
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
        vec![Response::Reply(format!("+OK {} {}", self.active_count(), self.active_size(),))]
    }

    fn handle_list(&self, arg: &str) -> Vec<Response> {
        if arg.is_empty() {
            // List all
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
            // List specific
            if let Ok(seq) = arg.parse::<usize>()
                && let Some(entry) = self.find_entry(seq)
            {
                if self.deleted.contains(&entry.msg_id) {
                    return vec![Response::Reply("-ERR Message deleted".into())];
                }
                return vec![Response::Reply(format!("+OK {} {}", entry.seq, entry.size,))];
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
            return vec![
                Response::Reply(format!("+OK Message {seq} deleted")),
                Response::DeleteMessage(msg_id),
            ];
        }
        vec![Response::Reply("-ERR No such message".into())]
    }

    fn handle_rset(&mut self) -> Vec<Response> {
        let count = self.deleted.len();
        self.deleted.clear();
        vec![Response::Reply(format!("+OK {count} messages undeleted",))]
    }

    fn handle_uidl(&self, arg: &str) -> Vec<Response> {
        if arg.is_empty() {
            // List all UIDs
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
                return vec![Response::Reply(format!("+OK {} {}", entry.seq, entry.msg_id,))];
            }
            vec![Response::Reply("-ERR No such message".into())]
        }
    }

    fn handle_quit(&mut self) -> Vec<Response> {
        // On QUIT, deletions are committed by the caller
        vec![Response::Reply("+OK Goodbye".into()), Response::Close]
    }
}

// --- Server wiring ---

use futures_util::StreamExt;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::codec::{Framed, LinesCodec};
use tokio_util::sync::CancellationToken;

use crate::store::StoreError;
use crate::types::station;

use crate::apps::auth;
use crate::apps::tls::TlsState;
use crate::apps::util;

/// Start the POP3 server as a background tokio task.
pub async fn start_pop3_server(
    addr: std::net::SocketAddr,
    auth: auth::AuthService,
    node_id: station::Id,
    messages: crate::store::message::Handle,
    cancel: CancellationToken,
    tls: Option<TlsState>,
) -> Result<JoinHandle<()>, std::io::Error> {
    let listener = TcpListener::bind(addr).await?;
    let scheme = if tls.is_some() { "POP3S" } else { "POP3" };
    log::info!("{scheme} server listening on {}", listener.local_addr().unwrap_or(addr));

    let join = if let Some(tls) = tls {
        util::tls_accept_loop(listener, "POP3S", cancel, tls, move |stream, addr, permit| {
            let auth = auth.clone();
            let node_id = node_id.clone();
            let messages = messages.clone();
            async move {
                log::info!("POP3S: connection from {addr}");
                if let Err(e) = handle_pop3_connection(stream, &auth, &node_id, &messages).await {
                    log::debug!("POP3S {addr}: {e}");
                }
                log::info!("POP3S: {addr} disconnected");
                drop(permit);
            }
        })
    } else {
        util::tcp_accept_loop(listener, "POP3", cancel, move |stream, addr, permit| {
            let auth = auth.clone();
            let node_id = node_id.clone();
            let messages = messages.clone();
            async move {
                log::info!("POP3: connection from {addr}");
                if let Err(e) = handle_pop3_connection(stream, &auth, &node_id, &messages).await {
                    log::debug!("POP3 {addr}: {e}");
                }
                log::info!("POP3: {addr} disconnected");
                drop(permit);
            }
        })
    };

    Ok(join)
}

async fn handle_pop3_connection<S>(
    stream: S,
    auth: &auth::AuthService,
    node_id: &station::Id,
    messages: &crate::store::message::Handle,
) -> Result<(), Box<dyn std::error::Error>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut session = Session::new(&node_id.to_string());

    // Send greeting
    let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(4096));
    let actions = session.on_connect();
    send_pop3_replies(framed.get_mut(), &actions).await?;

    while let Some(result) = framed.next().await {
        let line = result?;

        let actions = session.process_line(&line);

        for action in &actions {
            match action {
                Response::Reply(text) => {
                    framed.get_mut().write_all(format!("{text}\r\n").as_bytes()).await?;
                }
                Response::MultiLine(lines) => {
                    for ml in lines {
                        framed.get_mut().write_all(format!("{ml}\r\n").as_bytes()).await?;
                    }
                }
                Response::FetchMailbox { call, password } => {
                    let operator = crate::types::station::Callsign::new(call).ok();
                    let authenticated = match &operator {
                        None => false,
                        Some(operator) => matches!(
                            auth.verify_password(operator, password).await,
                            crate::identity::Verified::Authenticated { .. }
                        ),
                    };

                    let Some(operator) = operator.filter(|_| authenticated) else {
                        log::info!("POP3: auth failed for {call}");
                        let fail_actions = session.confirm_auth(None);
                        send_pop3_replies(framed.get_mut(), &fail_actions).await?;
                        continue;
                    };

                    log::info!("POP3: auth success for {call}");
                    // Fetch mailbox: query for user's messages
                    let mailbox_data = match (|| -> Result<String, StoreError> {
                        let headers = messages.list_for_user(&operator, message::Id(0), 1000)?;
                        let mut out = String::new();
                        for h in &headers {
                            // Format: id,body_length
                            out.push_str(&format!("{},{}\n", h.id, h.body_length));
                        }
                        Ok(out)
                    })() {
                        Ok(s) => s,
                        Err(e) => {
                            log::error!("POP3 store error: {e}");
                            framed.get_mut().write_all(b"-ERR [SYS/TEMP] Server error\r\n").await?;
                            continue;
                        }
                    };

                    // Parse mailbox data into MailboxEntry
                    let mut entries = Vec::new();
                    let mut seq = 1;
                    for line in mailbox_data.lines() {
                        if line.is_empty() {
                            continue;
                        }
                        let parts: Vec<&str> = line.split(',').collect();
                        if parts.len() >= 2
                            && let (Ok(msg_id), Ok(size)) =
                                (parts[0].parse::<message::Id>(), parts[1].parse::<usize>())
                        {
                            entries.push(MailboxEntry { seq, msg_id, size });
                            seq += 1;
                        }
                    }

                    let auth_actions = session.confirm_auth(Some(entries));
                    send_pop3_replies(framed.get_mut(), &auth_actions).await?;
                }
                Response::RetrieveMessage(msg_id) => {
                    log::debug!("POP3: RETR message {msg_id}");
                    retrieve(framed.get_mut(), messages, node_id, *msg_id, None).await?;
                }
                Response::RetrieveTop { id, lines } => {
                    log::debug!("POP3: TOP message {id} {lines}");
                    retrieve(framed.get_mut(), messages, node_id, *id, Some(*lines)).await?;
                }
                Response::DeleteMessage(msg_id) => {
                    log::debug!("POP3: DELE message {msg_id}");
                    // Deletion is tracked internally by the session;
                    // actual kill happens on QUIT via MailKillMessages.
                }
                Response::Close => {
                    // Commit deletions
                    if !session.deleted().is_empty()
                        && let Err(e) = messages.kill_by_ids(session.deleted())
                    {
                        log::error!("POP3 kill_by_ids: {e}");
                    }
                    return Ok(());
                }
            }
        }
    }

    // Client disconnected — commit deletions
    if !session.deleted().is_empty()
        && let Err(e) = messages.kill_by_ids(session.deleted())
    {
        log::error!("POP3 kill_by_ids: {e}");
    }
    Ok(())
}

async fn send_pop3_replies<S>(stream: &mut S, actions: &[Response]) -> Result<(), std::io::Error>
where
    S: AsyncWrite + Unpin,
{
    for action in actions {
        match action {
            Response::Reply(text) => {
                stream.write_all(format!("{text}\r\n").as_bytes()).await?;
            }
            Response::MultiLine(lines) => {
                for line in lines {
                    stream.write_all(format!("{line}\r\n").as_bytes()).await?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Write a message as RFC 822 text: all of it, or its headers and the
/// first `top` lines of its body.
async fn retrieve<S>(
    stream: &mut S,
    messages: &crate::store::message::Handle,
    node_id: &station::Id,
    id: message::Id,
    top: Option<usize>,
) -> Result<(), std::io::Error>
where
    S: AsyncWrite + Unpin,
{
    let found = messages.get_header(id).and_then(|header| match header {
        Some(header) => Ok(Some((header, messages.read_body(id)?))),
        None => Ok(None),
    });
    let (header, body) = match found {
        Ok(Some(found)) => found,
        Ok(None) => return stream.write_all(b"-ERR Message not found\r\n").await,
        Err(e) => {
            log::error!("POP3 store error: {e}");
            return stream.write_all(b"-ERR [SYS/TEMP] Server error\r\n").await;
        }
    };
    let node = node_id.to_string();
    let headers = format!(
        "From: {}@{}\r\nTo: {}@{}\r\nSubject: {}\r\nDate: {}\r\nMessage-ID: {}\r\n",
        header.from.to_ascii_lowercase(),
        node.to_ascii_lowercase(),
        header.to.to_ascii_lowercase(),
        node.to_ascii_lowercase(),
        header.subject,
        crate::apps::nntp::article::format_date(header.created),
        crate::apps::nntp::article::format_message_id(id, &node),
    );
    let full = format!("{headers}\r\n{body}");
    let text: String = match top {
        None => {
            stream.write_all(format!("+OK {} octets\r\n", full.len()).as_bytes()).await?;
            full
        }
        Some(lines) => {
            stream.write_all(b"+OK\r\n").await?;
            let body: Vec<&str> = body.lines().take(lines).collect();
            format!("{headers}\r\n{}", body.join("\r\n"))
        }
    };
    crate::mail::wire::write_dot_stuffed(stream, &text).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_mailbox() -> Vec<MailboxEntry> {
        vec![
            MailboxEntry { seq: 1, msg_id: message::Id(100), size: 500 },
            MailboxEntry { seq: 2, msg_id: message::Id(200), size: 300 },
            MailboxEntry { seq: 3, msg_id: message::Id(300), size: 150 },
        ]
    }

    fn auth_session() -> Session {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("USER N7LEM");
        let actions = session.process_line("PASS secret");
        assert!(actions.iter().any(|a| matches!(a, Response::FetchMailbox { .. })));
        session.confirm_auth(Some(make_mailbox()));
        session
    }

    #[test]
    fn greeting() {
        let mut session = Session::new("N7LEM");
        let actions = session.on_connect();
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("+OK")),
            _ => panic!("expected +OK"),
        }
    }

    #[test]
    fn user_pass_flow() {
        let mut session = Session::new("N7LEM");
        session.on_connect();

        let actions = session.process_line("USER n7lem");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("+OK")),
            _ => panic!("expected +OK"),
        }

        let actions = session.process_line("PASS mypassword");
        assert_eq!(
            actions,
            vec![Response::FetchMailbox { call: "N7LEM".into(), password: "mypassword".into() }]
        );
        assert_eq!(*session.state(), State::UserGiven("N7LEM".into()), "not proved yet");

        assert_eq!(
            session.confirm_auth(None),
            vec![Response::Reply("-ERR Authentication failed".into())]
        );
        assert_eq!(*session.state(), State::Authorization);

        session.process_line("USER n7lem");
        session.process_line("PASS mypassword");
        assert_eq!(
            session.confirm_auth(Some(Vec::new())),
            vec![Response::Reply("+OK Maildrop has 0 messages (0 octets)".into())]
        );
        assert_eq!(*session.state(), State::Transaction { call: "N7LEM".into() });
    }

    #[test]
    fn missing_password() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("USER test");
        let actions = session.process_line("PASS");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("-ERR")),
            _ => panic!("expected -ERR"),
        }
    }

    #[test]
    fn stat() {
        let mut session = auth_session();
        let actions = session.process_line("STAT");
        match &actions[0] {
            Response::Reply(s) => {
                assert!(s.starts_with("+OK"));
                assert!(s.contains("3")); // 3 messages
                assert!(s.contains("950")); // 500+300+150
            }
            _ => panic!("expected +OK"),
        }
    }

    #[test]
    fn list_all() {
        let mut session = auth_session();
        let actions = session.process_line("LIST");
        match &actions[0] {
            Response::MultiLine(lines) => {
                assert!(lines[0].starts_with("+OK"));
                assert_eq!(lines[1], "1 500");
                assert_eq!(lines[2], "2 300");
                assert_eq!(lines[3], "3 150");
                assert_eq!(lines[4], ".");
            }
            _ => panic!("expected MultiLine"),
        }
    }

    #[test]
    fn list_specific() {
        let mut session = auth_session();
        let actions = session.process_line("LIST 2");
        match &actions[0] {
            Response::Reply(s) => {
                assert!(s.starts_with("+OK"));
                assert!(s.contains("300"));
            }
            _ => panic!("expected +OK"),
        }
    }

    #[test]
    fn retr() {
        let mut session = auth_session();
        let actions = session.process_line("RETR 1");
        match &actions[0] {
            Response::RetrieveMessage(id) => assert_eq!(*id, message::Id(100)),
            _ => panic!("expected RetrieveMessage"),
        }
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
            vec![Response::Reply("-ERR Syntax: TOP msg n".into())],
            "the line count is not optional (RFC 1939 section 7)"
        );
        assert_eq!(
            session.process_line("TOP 9 0"),
            vec![Response::Reply("-ERR No such message".into())]
        );
    }

    #[test]
    fn dele() {
        let mut session = auth_session();
        let actions = session.process_line("DELE 2");
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Response::DeleteMessage(id) if *id == message::Id(200)))
        );
        assert!(session.deleted.contains(&message::Id(200)));

        // STAT should reflect deletion
        let actions = session.process_line("STAT");
        match &actions[0] {
            Response::Reply(s) => {
                assert!(s.contains("2")); // 2 remaining
                assert!(s.contains("650")); // 500+150
            }
            _ => panic!("expected +OK"),
        }
    }

    #[test]
    fn dele_already_deleted() {
        let mut session = auth_session();
        session.process_line("DELE 1");
        let actions = session.process_line("DELE 1");
        match &actions[0] {
            Response::Reply(s) => assert!(s.contains("-ERR")),
            _ => panic!("expected -ERR"),
        }
    }

    #[test]
    fn quit_commits_deletes() {
        let mut session = auth_session();
        session.process_line("DELE 1");
        session.process_line("DELE 3");
        let actions = session.process_line("QUIT");
        assert!(actions.iter().any(|a| matches!(a, Response::Close)));
        assert_eq!(session.deleted(), &[message::Id(100), message::Id(300)]);
    }

    #[test]
    fn rset_unmarks() {
        let mut session = auth_session();
        session.process_line("DELE 1");
        session.process_line("DELE 2");
        assert_eq!(session.deleted.len(), 2);

        let actions = session.process_line("RSET");
        match &actions[0] {
            Response::Reply(s) => assert!(s.contains("2 messages undeleted")),
            _ => panic!("expected +OK"),
        }
        assert!(session.deleted.is_empty());
    }

    #[test]
    fn uidl_all() {
        let mut session = auth_session();
        let actions = session.process_line("UIDL");
        match &actions[0] {
            Response::MultiLine(lines) => {
                assert_eq!(lines[0], "+OK");
                assert_eq!(lines[1], "1 100");
                assert_eq!(lines[2], "2 200");
                assert_eq!(lines[3], "3 300");
                assert_eq!(lines[4], ".");
            }
            _ => panic!("expected MultiLine"),
        }
    }

    #[test]
    fn uidl_specific() {
        let mut session = auth_session();
        let actions = session.process_line("UIDL 2");
        match &actions[0] {
            Response::Reply(s) => {
                assert!(s.starts_with("+OK"));
                assert!(s.contains("200"));
            }
            _ => panic!("expected +OK"),
        }
    }

    #[test]
    fn noop() {
        let mut session = auth_session();
        let actions = session.process_line("NOOP");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("+OK")),
            _ => panic!("expected +OK"),
        }
    }

    #[test]
    fn quit_before_auth() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        let actions = session.process_line("QUIT");
        assert!(actions.iter().any(|a| matches!(a, Response::Close)));
    }

    #[test]
    fn auth_failed_resets() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        session.process_line("USER N7LEM");
        let actions = session.process_line("PASS wrongpass");
        match &actions[0] {
            Response::FetchMailbox { call, password } => {
                assert_eq!(call, "N7LEM");
                assert_eq!(password, "wrongpass");
            }
            _ => panic!("expected FetchMailbox"),
        }
        // Server rejects
        let actions = session.confirm_auth(None);
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("-ERR")),
            _ => panic!("expected -ERR"),
        }
        assert_eq!(*session.state(), State::Authorization);
    }

    #[test]
    fn unknown_command_in_auth() {
        let mut session = Session::new("N7LEM");
        session.on_connect();
        let actions = session.process_line("STAT");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("-ERR")),
            _ => panic!("expected -ERR"),
        }
    }

    #[test]
    fn retr_deleted_message() {
        let mut session = auth_session();
        session.process_line("DELE 1");
        let actions = session.process_line("RETR 1");
        match &actions[0] {
            Response::Reply(s) => assert!(s.contains("-ERR")),
            _ => panic!("expected -ERR"),
        }
    }

    #[test]
    fn list_deleted_message() {
        let mut session = auth_session();
        session.process_line("DELE 2");
        let actions = session.process_line("LIST 2");
        match &actions[0] {
            Response::Reply(s) => assert!(s.contains("-ERR")),
            _ => panic!("expected -ERR"),
        }
    }
}
