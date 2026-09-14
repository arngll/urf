// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Async POP3 client state machine for inbound email retrieval.
//!
//! Pure state machine: no I/O. The caller feeds response lines from the server
//! and executes the returned [`Action`] values (send commands, process
//! received emails, close socket).

use super::mime;

/// POP3 client states.
#[derive(Debug, PartialEq)]
pub enum State {
    WaitGreeting,
    WaitStls,
    WaitUser,
    WaitPass,
    WaitStat,
    WaitRetr,
    CollectingBody,
    WaitDele,
    Done,
    Error(String),
}

/// Actions produced by the POP3 client for the caller to execute.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Send(String),
    StartTls,
    MessageReceived(ReceivedEmail),
    Close,
}

/// A received email parsed from POP3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedEmail {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub date: String,
    pub body: String,
    pub attachments: Vec<(String, Vec<u8>)>,
}

/// POP3 client state machine.
pub struct Client {
    state: State,
    username: String,
    password: String,
    starttls: bool,
    msg_count: usize,
    current_msg: usize,
    body_lines: Vec<String>,
    delete_after: bool,
}

impl Client {
    pub fn new(username: &str, password: &str, starttls: bool) -> Self {
        Self {
            state: State::WaitGreeting,
            username: username.to_string(),
            password: password.to_string(),
            starttls,
            msg_count: 0,
            current_msg: 0,
            body_lines: Vec::new(),
            delete_after: true,
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// Set whether messages are deleted after retrieval (default: true).
    pub fn set_delete_after(&mut self, delete: bool) {
        self.delete_after = delete;
    }

    /// Process a response line from the server.
    ///
    /// Returns actions for the caller to execute.
    pub fn process_line(&mut self, line: &str) -> Vec<Action> {
        if self.state == State::CollectingBody {
            return self.collect_body_line(line);
        }

        let is_ok = line.starts_with("+OK");
        let _is_err = line.starts_with("-ERR");

        match &self.state {
            State::WaitGreeting => {
                if is_ok && self.starttls {
                    self.state = State::WaitStls;
                    vec![Action::Send("STLS\r\n".into())]
                } else if is_ok {
                    self.state = State::WaitUser;
                    vec![self.user()]
                } else {
                    self.state = State::Error(format!("Greeting error: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitStls => {
                if is_ok {
                    self.state = State::WaitUser;
                    vec![Action::StartTls, self.user()]
                } else {
                    self.state = State::Error(format!("STLS refused: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitUser => {
                if is_ok {
                    self.state = State::WaitPass;
                    vec![Action::Send(format!("PASS {}\r\n", self.password))]
                } else {
                    self.state = State::Error(format!("USER rejected: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitPass => {
                if is_ok {
                    self.state = State::WaitStat;
                    vec![Action::Send("STAT\r\n".into())]
                } else {
                    self.state = State::Error(format!("PASS rejected: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitStat => {
                if is_ok {
                    // Parse "+OK n m" where n is message count
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    self.msg_count = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);

                    if self.msg_count == 0 {
                        self.state = State::Done;
                        return vec![Action::Send("QUIT\r\n".into()), Action::Close];
                    }

                    self.current_msg = 1;
                    self.state = State::WaitRetr;
                    vec![Action::Send(format!("RETR {}\r\n", self.current_msg))]
                } else {
                    self.state = State::Error(format!("STAT failed: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitRetr => {
                if is_ok {
                    self.state = State::CollectingBody;
                    self.body_lines.clear();
                    Vec::new()
                } else {
                    // Skip this message, try next
                    let mut actions = Vec::new();
                    self.advance_to_next_message(&mut actions);
                    actions
                }
            }

            State::WaitDele => {
                // DELE response received (success or error), advance to next
                let mut actions = Vec::new();
                self.advance_to_next_message(&mut actions);
                actions
            }

            // Terminal states produce no actions
            State::CollectingBody => unreachable!("handled above"),
            State::Done | State::Error(_) => Vec::new(),
        }
    }

    fn user(&self) -> Action {
        Action::Send(format!("USER {}\r\n", self.username))
    }

    /// Handle a line while collecting a message body.
    fn collect_body_line(&mut self, line: &str) -> Vec<Action> {
        if line == "." {
            // End of message
            let email = self.parse_collected_body();
            let mut actions = vec![Action::MessageReceived(email)];

            if self.delete_after {
                self.state = State::WaitDele;
                actions.push(Action::Send(format!("DELE {}\r\n", self.current_msg)));
            } else {
                self.advance_to_next_message(&mut actions);
            }
            return actions;
        }

        // Dot-unstuffing: ".." at start of line becomes "."
        let stored = if let Some(rest) = line.strip_prefix("..") {
            format!(".{rest}")
        } else {
            line.to_string()
        };
        self.body_lines.push(stored);
        Vec::new()
    }

    /// Advance to the next message or finish the session.
    fn advance_to_next_message(&mut self, actions: &mut Vec<Action>) {
        self.current_msg += 1;
        if self.current_msg <= self.msg_count {
            self.state = State::WaitRetr;
            actions.push(Action::Send(format!("RETR {}\r\n", self.current_msg)));
        } else {
            self.state = State::Done;
            actions.push(Action::Send("QUIT\r\n".into()));
            actions.push(Action::Close);
        }
    }

    /// Parse the collected body lines into a `ReceivedEmail`.
    fn parse_collected_body(&self) -> ReceivedEmail {
        let mut from = String::new();
        let mut to = String::new();
        let mut subject = String::new();
        let mut date = String::new();
        let mut content_type = String::new();
        let mut boundary = String::new();
        let mut in_headers = true;
        let mut body_lines = Vec::new();

        for line in &self.body_lines {
            if in_headers {
                if line.is_empty() {
                    in_headers = false;
                    continue;
                }
                let lower = line.to_ascii_lowercase();
                if lower.starts_with("from:") {
                    from = line[5..].trim().to_string();
                } else if lower.starts_with("to:") {
                    to = line[3..].trim().to_string();
                } else if lower.starts_with("subject:") {
                    subject = line[8..].trim().to_string();
                } else if lower.starts_with("date:") {
                    date = line[5..].trim().to_string();
                } else if lower.starts_with("content-type:") {
                    content_type = line[13..].trim().to_string();
                    if let Some(bp) = lower.find("boundary=") {
                        let rest = &line[bp + 9..];
                        boundary = rest
                            .trim_matches('"')
                            .trim_matches('\'')
                            .split(';')
                            .next()
                            .unwrap_or("")
                            .trim_matches('"')
                            .to_string();
                    }
                }
            } else {
                body_lines.push(line.as_str());
            }
        }

        let body_text = body_lines.join("\n");

        let mut attachments = Vec::new();
        let body = if !boundary.is_empty() && content_type.contains("multipart") {
            let parts = mime::decode_multipart(&body_text, &boundary);
            let mut text_body = String::new();
            for part in parts {
                if part.content_type.starts_with("text/") && part.filename.is_none() {
                    text_body = String::from_utf8_lossy(&part.data).to_string();
                } else if let Some(filename) = part.filename {
                    attachments.push((filename, part.data));
                }
            }
            text_body
        } else {
            body_text
        };

        ReceivedEmail { from, to, subject, date, body, attachments }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_client() -> Client {
        Client::new("user@example.com", "secret", false)
    }

    #[test]
    fn with_starttls_the_greeting_is_answered_with_stls_and_user_follows_the_upgrade() {
        let mut c = Client::new("user@example.com", "secret", true);
        assert_eq!(c.process_line("+OK POP3 server ready"), vec![Action::Send("STLS\r\n".into())]);
        assert_eq!(
            c.process_line("+OK Begin TLS negotiation"),
            vec![Action::StartTls, Action::Send("USER user@example.com\r\n".into())]
        );
        assert_eq!(c.process_line("+OK"), vec![Action::Send("PASS secret\r\n".into())]);
    }

    #[test]
    fn a_refused_stls_ends_the_session_in_the_clear() {
        let mut c = Client::new("user@example.com", "secret", true);
        c.process_line("+OK ready");
        assert_eq!(c.process_line("-ERR TLS not available"), vec![Action::Close]);
        assert_eq!(*c.state(), State::Error("STLS refused: -ERR TLS not available".into()));
    }

    #[test]
    fn greeting_sends_user() {
        let mut c = make_client();
        let actions = c.process_line("+OK POP3 server ready");
        assert_eq!(actions.len(), 1);
        let Action::Send(s) = &actions[0] else { panic!("expected Send, got {:?}", actions[0]) };
        assert!(s.starts_with("USER"));
    }

    #[test]
    fn auth_flow() {
        let mut c = make_client();
        c.process_line("+OK ready");
        c.process_line("+OK user ok");
        let actions = c.process_line("+OK pass ok");
        let Action::Send(s) = &actions[0] else { panic!("expected Send, got {:?}", actions[0]) };
        assert!(s.starts_with("STAT"));
    }

    #[test]
    fn empty_mailbox() {
        let mut c = make_client();
        c.process_line("+OK ready");
        c.process_line("+OK user ok");
        c.process_line("+OK pass ok");
        let actions = c.process_line("+OK 0 0");
        assert!(!actions.is_empty());
        assert!(matches!(c.state(), State::Done));
    }

    #[test]
    fn retrieve_single_message() {
        let mut c = make_client();
        c.process_line("+OK ready");
        c.process_line("+OK");
        c.process_line("+OK");
        c.process_line("+OK 1 1000");
        c.process_line("+OK message follows");
        c.process_line("From: sender@example.com");
        c.process_line("To: bbs@local");
        c.process_line("Subject: Test Message");
        c.process_line("");
        c.process_line("Hello world");
        let actions = c.process_line(".");
        let mut found_msg = false;
        for action in &actions {
            if let Action::MessageReceived(email) = action {
                assert_eq!(email.from, "sender@example.com");
                assert_eq!(email.subject, "Test Message");
                assert!(email.body.contains("Hello world"));
                found_msg = true;
            }
        }
        assert!(found_msg);
    }

    #[test]
    fn multiple_messages() {
        let mut c = make_client();
        c.process_line("+OK ready");
        c.process_line("+OK");
        c.process_line("+OK");
        c.process_line("+OK 2 2000");
        // First message
        c.process_line("+OK msg1");
        c.process_line("From: a@b.com");
        c.process_line("Subject: First");
        c.process_line("");
        c.process_line("Body 1");
        let actions = c.process_line(".");
        assert!(!actions.is_empty());

        // DELE response
        let actions = c.process_line("+OK deleted");
        assert!(!actions.is_empty());

        // Second message
        c.process_line("+OK msg2");
        c.process_line("From: c@d.com");
        c.process_line("Subject: Second");
        c.process_line("");
        c.process_line("Body 2");
        let actions = c.process_line(".");
        let mut found = false;
        for a in &actions {
            if let Action::MessageReceived(e) = a {
                assert_eq!(e.subject, "Second");
                found = true;
            }
        }
        assert!(found);
    }

    #[test]
    fn dot_unstuffing() {
        let mut c = make_client();
        c.process_line("+OK ready");
        c.process_line("+OK");
        c.process_line("+OK");
        c.process_line("+OK 1 100");
        c.process_line("+OK");
        c.process_line("From: a@b.com");
        c.process_line("Subject: dots");
        c.process_line("");
        c.process_line("..leading dot");
        c.process_line("normal");
        let actions = c.process_line(".");
        for a in &actions {
            if let Action::MessageReceived(e) = a {
                assert!(e.body.contains(".leading dot"));
            }
        }
    }

    #[test]
    fn bad_greeting() {
        let mut c = make_client();
        let _actions = c.process_line("-ERR go away");
        assert!(matches!(c.state(), State::Error(_)));
    }

    #[test]
    fn bad_pass() {
        let mut c = make_client();
        c.process_line("+OK ready");
        c.process_line("+OK user ok");
        let _actions = c.process_line("-ERR bad password");
        assert!(matches!(c.state(), State::Error(_)));
    }

    #[test]
    fn mime_multipart_message() {
        let mut c = make_client();
        c.process_line("+OK ready");
        c.process_line("+OK");
        c.process_line("+OK");
        c.process_line("+OK 1 1000");
        c.process_line("+OK");
        c.process_line("From: a@b.com");
        c.process_line("Subject: MIME test");
        c.process_line("Content-Type: multipart/mixed; boundary=\"BOUND\"");
        c.process_line("");
        c.process_line("--BOUND");
        c.process_line("Content-Type: text/plain");
        c.process_line("");
        c.process_line("text body");
        c.process_line("--BOUND");
        c.process_line("Content-Type: application/octet-stream; name=\"file.bin\"");
        c.process_line("Content-Transfer-Encoding: base64");
        c.process_line("");
        c.process_line("AQID");
        c.process_line("--BOUND--");
        let actions = c.process_line(".");
        for a in &actions {
            if let Action::MessageReceived(e) = a {
                assert_eq!(e.body.trim(), "text body");
                assert_eq!(e.attachments.len(), 1);
                assert_eq!(e.attachments[0].0, "file.bin");
                assert_eq!(e.attachments[0].1, vec![1, 2, 3]);
            }
        }
    }

    #[test]
    fn no_delete_mode() {
        let mut c = make_client();
        c.set_delete_after(false);
        c.process_line("+OK ready");
        c.process_line("+OK");
        c.process_line("+OK");
        c.process_line("+OK 1 100");
        c.process_line("+OK");
        c.process_line("From: a@b.com");
        c.process_line("Subject: keep");
        c.process_line("");
        c.process_line("body");
        let actions = c.process_line(".");
        // Should NOT have a DELE, should go straight to QUIT
        let has_dele = actions
            .iter()
            .any(|a| if let Action::Send(s) = a { s.starts_with("DELE") } else { false });
        assert!(!has_dele);
        assert!(matches!(c.state(), State::Done));
    }

    #[test]
    fn error_on_bad_user() {
        let mut c = make_client();
        c.process_line("+OK ready");
        let _actions = c.process_line("-ERR unknown user");
        assert!(matches!(c.state(), State::Error(_)));
    }
}
