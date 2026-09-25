// SPDX-License-Identifier: MIT

//! Async POP3 client state machine for inbound email retrieval.
//!
//! Pure state machine: no I/O. The caller feeds response lines from the server
//! and executes the returned [`Action`] values (send commands, process
//! received emails, close socket).

use mail_parser::{Address, MessageParser, MimeHeaders};

/// POP3 client states.
#[derive(Debug, PartialEq)]
pub(crate) enum State {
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
pub(crate) enum Action {
    Send(String),
    StartTls,
    MessageReceived(ReceivedEmail),
    Close,
}

/// A received email parsed from POP3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReceivedEmail {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<crate::mail::Attachment>,
}

impl ReceivedEmail {
    fn parse(raw: &str) -> Self {
        let Some(message) = MessageParser::default().parse(raw) else {
            return Self {
                from: String::new(),
                to: String::new(),
                subject: String::new(),
                body: raw.replace("\r\n", "\n"),
                attachments: Vec::new(),
            };
        };
        let address = |address: Option<&Address>| {
            address
                .and_then(Address::first)
                .and_then(|addr| addr.address())
                .unwrap_or_default()
                .to_string()
        };
        Self {
            from: address(message.from()),
            to: address(message.to()),
            subject: message.subject().unwrap_or_default().to_string(),
            body: message.body_text(0).map(|text| text.replace("\r\n", "\n")).unwrap_or_default(),
            attachments: message
                .attachments()
                .filter_map(|part| {
                    let name = part.attachment_name()?.to_string();
                    let content_type = match part
                        .content_type()
                        .and_then(|ct| Some((ct.ctype(), ct.subtype()?)))
                    {
                        Some((kind, sub)) => format!("{kind}/{sub}"),
                        None => mime_guess::from_path(&name).first_or_octet_stream().to_string(),
                    };
                    Some(crate::mail::Attachment::new(name, content_type, part.contents().to_vec()))
                })
                .collect(),
        }
    }
}

/// POP3 client state machine.
pub(crate) struct Client {
    state: State,
    username: String,
    password: String,
    starttls: bool,
    msg_count: usize,
    current_msg: usize,
    body_lines: Vec<String>,
}

impl Client {
    pub(crate) fn new(username: &str, password: &str, starttls: bool) -> Self {
        Self {
            state: State::WaitGreeting,
            username: username.to_string(),
            password: password.to_string(),
            starttls,
            msg_count: 0,
            current_msg: 0,
            body_lines: Vec::new(),
        }
    }

    pub(crate) fn state(&self) -> &State {
        &self.state
    }

    /// Process a response line from the server.
    ///
    /// Returns actions for the caller to execute.
    pub(crate) fn process_line(&mut self, line: &str) -> Vec<Action> {
        let is_ok = line.starts_with("+OK");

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

            State::CollectingBody => self.collect_body_line(line),

            // Terminal states produce no actions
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
            let email = ReceivedEmail::parse(&self.body_lines.join("\r\n"));
            let mut actions = vec![Action::MessageReceived(email)];

            self.state = State::WaitDele;
            actions.push(Action::Send(format!("DELE {}\r\n", self.current_msg)));
            return actions;
        }

        self.body_lines.push(crate::mail::wire::unstuffed(line).to_owned());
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
        assert_eq!(
            c.process_line("+OK POP3 server ready"),
            vec![Action::Send("USER user@example.com\r\n".into())]
        );
    }

    #[test]
    fn auth_flow() {
        let mut c = make_client();
        c.process_line("+OK ready");
        c.process_line("+OK user ok");
        assert_eq!(c.process_line("+OK pass ok"), vec![Action::Send("STAT\r\n".into())]);
    }

    #[test]
    fn empty_mailbox() {
        let mut c = make_client();
        c.process_line("+OK ready");
        c.process_line("+OK user ok");
        c.process_line("+OK pass ok");
        assert_eq!(c.process_line("+OK 0 0"), vec![Action::Send("QUIT\r\n".into()), Action::Close]);
        assert_eq!(*c.state(), State::Done);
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
        assert_eq!(
            c.process_line("."),
            vec![
                Action::MessageReceived(ReceivedEmail {
                    from: "sender@example.com".into(),
                    to: "bbs@local".into(),
                    subject: "Test Message".into(),
                    body: "Hello world".into(),
                    attachments: vec![],
                }),
                Action::Send("DELE 1\r\n".into())
            ]
        );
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
        assert_eq!(
            c.process_line("."),
            vec![
                Action::MessageReceived(ReceivedEmail {
                    from: "a@b.com".into(),
                    to: String::new(),
                    subject: "First".into(),
                    body: "Body 1".into(),
                    attachments: vec![],
                }),
                Action::Send("DELE 1\r\n".into())
            ]
        );

        // DELE response
        assert_eq!(c.process_line("+OK deleted"), vec![Action::Send("RETR 2\r\n".into())]);

        // Second message
        c.process_line("+OK msg2");
        c.process_line("From: c@d.com");
        c.process_line("Subject: Second");
        c.process_line("");
        c.process_line("Body 2");
        assert_eq!(
            c.process_line("."),
            vec![
                Action::MessageReceived(ReceivedEmail {
                    from: "c@d.com".into(),
                    to: String::new(),
                    subject: "Second".into(),
                    body: "Body 2".into(),
                    attachments: vec![],
                }),
                Action::Send("DELE 2\r\n".into())
            ]
        );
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
        assert_eq!(
            c.process_line("."),
            vec![
                Action::MessageReceived(ReceivedEmail {
                    from: "a@b.com".into(),
                    to: String::new(),
                    subject: "dots".into(),
                    body: ".leading dot\nnormal".into(),
                    attachments: vec![],
                }),
                Action::Send("DELE 1\r\n".into())
            ]
        );
    }

    #[test]
    fn bad_greeting() {
        let mut c = make_client();
        assert_eq!(c.process_line("-ERR go away"), vec![Action::Close]);
        assert_eq!(*c.state(), State::Error("Greeting error: -ERR go away".into()));
    }

    #[test]
    fn bad_pass() {
        let mut c = make_client();
        c.process_line("+OK ready");
        c.process_line("+OK user ok");
        assert_eq!(c.process_line("-ERR bad password"), vec![Action::Close]);
        assert_eq!(*c.state(), State::Error("PASS rejected: -ERR bad password".into()));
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
        assert_eq!(
            c.process_line("."),
            vec![
                Action::MessageReceived(ReceivedEmail {
                    from: "a@b.com".into(),
                    to: String::new(),
                    subject: "MIME test".into(),
                    body: "text body".into(),
                    attachments: vec![crate::mail::Attachment::octet_stream(
                        "file.bin".into(),
                        vec![1, 2, 3]
                    )],
                }),
                Action::Send("DELE 1\r\n".into())
            ]
        );
    }

    #[test]
    fn error_on_bad_user() {
        let mut c = make_client();
        c.process_line("+OK ready");
        assert_eq!(c.process_line("-ERR unknown user"), vec![Action::Close]);
        assert_eq!(*c.state(), State::Error("USER rejected: -ERR unknown user".into()));
    }
}
