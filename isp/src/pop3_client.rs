// SPDX-License-Identifier: ISC

//! POP3 client state machine for inbound email retrieval.
//!
//! It does no I/O.  The caller feeds it response lines from the server and
//! executes the [`Action`] values it returns: send a command, start TLS,
//! process a received email, or close the socket.

use mail_parser::{AddressList, MessageParser};
use urf_mail::message;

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
    WaitDelivery,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServerCopy {
    Delete,
    Keep,
}

/// A received email parsed from POP3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReceivedEmail {
    pub message_id: Option<String>,
    pub date: Option<String>,
    pub from: String,
    pub recipients: Vec<String>,
    pub subject: message::Subject,
    pub body: bstr::BString,
    pub attachments: Vec<urf_mail::Attachment>,
}

fn first_address(addresses: Option<AddressList<'_>>) -> String {
    addresses.and_then(|addresses| addresses.first()?.address()).unwrap_or_default().to_string()
}

impl ReceivedEmail {
    fn parse(raw: &[u8]) -> Self {
        let Some(message) = MessageParser::default().parse(raw) else {
            let internet_utils::rfc822::Content { subject, body, attachments, .. } =
                internet_utils::rfc822::Content::unparsed(raw);
            return Self {
                message_id: None,
                date: None,
                from: String::new(),
                recipients: Vec::new(),
                subject,
                body,
                attachments,
            };
        };
        let internet_utils::rfc822::Content { message_id, subject, body, attachments } =
            internet_utils::rfc822::Content::of(&message);
        Self {
            message_id,
            date: message.date().map(|date| date.to_rfc3339()),
            from: first_address(message.from()),
            recipients: message
                .all_to()
                .chain(message.all_cc())
                .flat_map(|addresses| addresses.mailboxes())
                .filter_map(|mailbox| mailbox.address().map(str::to_owned))
                .collect(),
            subject,
            body,
            attachments,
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
    body_lines: Vec<Vec<u8>>,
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
    pub(crate) fn process_line(&mut self, line: &(impl AsRef<[u8]> + ?Sized)) -> Vec<Action> {
        let bytes = line.as_ref();
        let line = String::from_utf8_lossy(bytes);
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

            State::CollectingBody => self.collect_body_line(bytes),

            // These states produce no actions
            State::WaitDelivery | State::Done | State::Error(_) => Vec::new(),
        }
    }

    pub(crate) fn settle(&mut self, copy: ServerCopy) -> Vec<Action> {
        match copy {
            ServerCopy::Delete => {
                self.state = State::WaitDele;
                vec![Action::Send(format!("DELE {}\r\n", self.current_msg))]
            }
            ServerCopy::Keep => {
                let mut actions = Vec::new();
                self.advance_to_next_message(&mut actions);
                actions
            }
        }
    }

    fn user(&self) -> Action {
        Action::Send(format!("USER {}\r\n", self.username))
    }

    /// Handle a line while collecting a message body.
    fn collect_body_line(&mut self, line: &[u8]) -> Vec<Action> {
        if line == b"." {
            // End of message
            let email = ReceivedEmail::parse(&self.body_lines.join(b"\r\n".as_slice()));
            self.state = State::WaitDelivery;
            return vec![Action::MessageReceived(email)];
        }

        self.body_lines.push(line.strip_prefix(b".").unwrap_or(line).to_vec());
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
        c.process_line("Date: Tue, 14 Nov 2023 22:13:20 +0000");
        c.process_line("Message-ID: <one@example.com>");
        c.process_line("Subject: Test Message");
        c.process_line("");
        c.process_line("Hello world");
        assert_eq!(
            c.process_line("."),
            vec![Action::MessageReceived(ReceivedEmail {
                message_id: Some("one@example.com".into()),
                date: Some("2023-11-14T22:13:20Z".into()),
                from: "sender@example.com".into(),
                recipients: vec!["bbs@local".into()],
                subject: "Test Message".into(),
                body: "Hello world".into(),
                attachments: vec![],
            })]
        );
        assert_eq!(c.settle(ServerCopy::Delete), vec![Action::Send("DELE 1\r\n".into())]);
    }

    #[test]
    fn the_recipients_are_every_address_of_to_and_cc_and_of_the_groups_in_them() {
        let recipients = |headers: &str| {
            ReceivedEmail::parse(format!("From: a@b.com\r\n{headers}\r\n\r\nhi").as_bytes())
                .recipients
        };
        assert_eq!(
            recipients(
                "To: Ann <k1abc@example.org>, net: n7lem@example.org, w1aw@example.org;\r\n\
                 Cc: Bob@Example.com"
            ),
            ["k1abc@example.org", "n7lem@example.org", "w1aw@example.org", "Bob@Example.com"]
        );
        assert_eq!(recipients("To: undisclosed-recipients:;"), [""; 0]);
        assert_eq!(recipients("Subject: no To"), [""; 0]);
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
            vec![Action::MessageReceived(ReceivedEmail {
                message_id: None,
                date: None,
                from: "a@b.com".into(),
                recipients: Vec::new(),
                subject: "First".into(),
                body: "Body 1".into(),
                attachments: vec![],
            })]
        );
        assert_eq!(c.settle(ServerCopy::Delete), vec![Action::Send("DELE 1\r\n".into())]);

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
            vec![Action::MessageReceived(ReceivedEmail {
                message_id: None,
                date: None,
                from: "c@d.com".into(),
                recipients: Vec::new(),
                subject: "Second".into(),
                body: "Body 2".into(),
                attachments: vec![],
            })]
        );
        assert_eq!(c.settle(ServerCopy::Delete), vec![Action::Send("DELE 2\r\n".into())]);
    }

    #[test]
    fn a_message_kept_on_the_server_is_passed_over_without_dele() {
        let mut c = make_client();
        c.process_line("+OK ready");
        c.process_line("+OK");
        c.process_line("+OK");
        c.process_line("+OK 2 2000");
        c.process_line("+OK msg1");
        c.process_line("Subject: First");
        c.process_line("");
        c.process_line(".");
        assert_eq!(c.settle(ServerCopy::Keep), vec![Action::Send("RETR 2\r\n".into())]);
        c.process_line("+OK msg2");
        c.process_line("Subject: Second");
        c.process_line("");
        c.process_line(".");
        assert_eq!(
            c.settle(ServerCopy::Keep),
            vec![Action::Send("QUIT\r\n".into()), Action::Close]
        );
        assert_eq!(*c.state(), State::Done);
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
            vec![Action::MessageReceived(ReceivedEmail {
                message_id: None,
                date: None,
                from: "a@b.com".into(),
                recipients: Vec::new(),
                subject: "dots".into(),
                body: ".leading dot\nnormal".into(),
                attachments: vec![],
            })]
        );
        assert_eq!(c.settle(ServerCopy::Delete), vec![Action::Send("DELE 1\r\n".into())]);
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
            vec![Action::MessageReceived(ReceivedEmail {
                message_id: None,
                date: None,
                from: "a@b.com".into(),
                recipients: Vec::new(),
                subject: "MIME test".into(),
                body: "text body".into(),
                attachments: vec![urf_mail::Attachment::octet_stream(
                    "file.bin".into(),
                    vec![1, 2, 3]
                )],
            })]
        );
        assert_eq!(c.settle(ServerCopy::Delete), vec![Action::Send("DELE 1\r\n".into())]);
    }

    #[test]
    fn error_on_bad_user() {
        let mut c = make_client();
        c.process_line("+OK ready");
        assert_eq!(c.process_line("-ERR unknown user"), vec![Action::Close]);
        assert_eq!(*c.state(), State::Error("USER rejected: -ERR unknown user".into()));
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn any_text_is_a_received_email(
                text in any::<String>(),
                headers in "([A-Za-z-]{1,12}: [^\r\n]{0,40}\r\n){0,5}",
                body in any::<String>(),
            ) {
                let _ = ReceivedEmail::parse(text.as_bytes());
                let _ = ReceivedEmail::parse(format!("{headers}\r\n{body}").as_bytes());
            }
        }
    }
}
