// SPDX-License-Identifier: MIT

//! Async SMTP client state machine for outbound email relay.
//!
//! Pure state machine: no I/O. The caller feeds response lines from the server
//! and executes the returned [`Action`] values (send data, close socket).

use jiff::Timestamp;
use mail_builder::MessageBuilder;
use winnow::ascii::dec_uint;
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::take;

use crate::types::config::{Credentials, Security, SmtpAccount};

/// SMTP client states.
#[derive(Debug, PartialEq)]
pub(crate) enum State {
    WaitGreeting,
    WaitEhlo,
    WaitStartTls,
    WaitAuthUser,
    WaitAuthPass,
    WaitMailFrom,
    WaitRcptTo,
    WaitData,
    WaitBodyAck,
    Done,
    Error(String),
}

/// Actions produced by the SMTP client for the caller to execute.
#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    Send(String),
    StartTls,
    Close,
}

/// An outbound email to send.
#[derive(Debug, Clone)]
pub(crate) struct OutboundEmail {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<(String, Vec<u8>)>,
    pub message_id: String,
    pub date: Timestamp,
}

/// SMTP client state machine.
pub(crate) struct Client {
    state: State,
    smtp: SmtpAccount,
    account: Credentials,
    email: OutboundEmail,
    secured: bool,
}

impl Client {
    pub(crate) fn new(smtp: SmtpAccount, account: Credentials, email: OutboundEmail) -> Self {
        Self { state: State::WaitGreeting, smtp, account, email, secured: false }
    }

    pub(crate) fn state(&self) -> &State {
        &self.state
    }

    /// Process a response line from the server.
    ///
    /// Returns actions for the caller to execute (send data or close).
    pub(crate) fn process_line(&mut self, line: &str) -> Vec<Action> {
        let code_num = parse_reply_code(line);

        match &self.state {
            State::WaitGreeting => {
                if code_num == 220 {
                    self.state = State::WaitEhlo;
                    vec![self.ehlo()]
                } else {
                    self.state = State::Error(format!("Bad greeting: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitStartTls => {
                if code_num == 220 {
                    self.secured = true;
                    self.state = State::WaitEhlo;
                    vec![Action::StartTls, self.ehlo()]
                } else {
                    self.state = State::Error(format!("STARTTLS refused: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitEhlo => {
                if code_num == 250 {
                    // Multi-line responses have '-' after the code; wait for final line
                    if line.len() > 3 && line.as_bytes()[3] == b'-' {
                        return Vec::new();
                    }
                    if self.smtp.security == Security::StartTls && !self.secured {
                        self.state = State::WaitStartTls;
                        return vec![Action::Send("STARTTLS\r\n".into())];
                    }
                    if self.smtp.auth_needed {
                        self.state = State::WaitAuthUser;
                        vec![Action::Send("AUTH LOGIN\r\n".into())]
                    } else {
                        self.send_mail_from()
                    }
                } else {
                    self.state = State::Error(format!("EHLO rejected: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitAuthUser => {
                if code_num == 334 {
                    use base64::Engine;
                    let user_b64 = base64::engine::general_purpose::STANDARD
                        .encode(self.account.name.as_bytes());
                    self.state = State::WaitAuthPass;
                    vec![Action::Send(format!("{user_b64}\r\n"))]
                } else {
                    self.state = State::Error(format!("AUTH rejected: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitAuthPass => {
                if code_num == 334 {
                    use base64::Engine;
                    let pass_b64 = base64::engine::general_purpose::STANDARD
                        .encode(self.account.password.as_bytes());
                    self.state = State::WaitMailFrom;
                    vec![Action::Send(format!("{pass_b64}\r\n"))]
                } else if code_num == 235 {
                    // Auth succeeded directly after username
                    self.send_mail_from()
                } else {
                    self.state = State::Error(format!("AUTH PASS rejected: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitMailFrom => {
                if code_num == 235 {
                    // Auth succeeded, now send MAIL FROM
                    self.send_mail_from()
                } else if code_num == 250 {
                    // MAIL FROM accepted, send RCPT TO
                    let to = &self.email.to;
                    self.state = State::WaitRcptTo;
                    vec![Action::Send(format!("RCPT TO:<{to}>\r\n"))]
                } else {
                    self.state = State::Error(format!("MAIL FROM rejected: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitRcptTo => {
                if code_num == 250 {
                    self.state = State::WaitData;
                    vec![Action::Send("DATA\r\n".into())]
                } else {
                    self.state = State::Error(format!("RCPT TO rejected: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitData => {
                if code_num == 354 {
                    let stuffed = self.build_message_body();
                    self.state = State::WaitBodyAck;
                    vec![Action::Send(stuffed)]
                } else {
                    self.state = State::Error(format!("DATA rejected: {line}"));
                    vec![Action::Close]
                }
            }

            State::WaitBodyAck => {
                if code_num == 250 {
                    self.state = State::Done;
                    vec![Action::Send("QUIT\r\n".into()), Action::Close]
                } else {
                    self.state = State::Error(format!("Message rejected: {line}"));
                    vec![Action::Close]
                }
            }

            State::Done | State::Error(_) => Vec::new(),
        }
    }

    fn ehlo(&self) -> Action {
        let ehlo_name = self.smtp.ehlo_name.as_deref().unwrap_or("noded");
        Action::Send(format!("EHLO {ehlo_name}\r\n"))
    }

    /// Build a MAIL FROM command and transition to WaitMailFrom.
    fn send_mail_from(&mut self) -> Vec<Action> {
        let from = &self.email.from;
        self.state = State::WaitMailFrom;
        vec![Action::Send(format!("MAIL FROM:<{from}>\r\n"))]
    }

    /// Build the full RFC 822 message body with dot-stuffing and final dot.
    fn build_message_body(&self) -> String {
        let email = &self.email;
        let mut message = MessageBuilder::new()
            .message_id(email.message_id.as_str())
            .date(email.date.as_second())
            .from(email.from.as_str())
            .to(email.to.as_str())
            .subject(email.subject.as_str())
            .text_body(email.body.as_str());
        for (name, data) in &email.attachments {
            let content_type = mime_guess::from_path(name).first_or_octet_stream().to_string();
            message = message.attachment(content_type, name.as_str(), data.as_slice());
        }
        let body = message.write_to_string().expect("mail-builder writes UTF-8");
        crate::mail::wire::dot_stuffed(&body)
    }
}

/// Parse the 3-digit reply code from an SMTP response line.
fn parse_reply_code(line: &str) -> u16 {
    let mut input = line;
    take(3usize).and_then(dec_uint::<_, u16, ContextError>).parse_next(&mut input).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_smtp() -> SmtpAccount {
        SmtpAccount {
            host: "mail.example.com".into(),
            port: 587,
            security: Security::None,
            auth_needed: true,
            ehlo_name: Some("noded.local".into()),
        }
    }

    fn make_account() -> Credentials {
        Credentials { name: "user@example.com".into(), password: "secret".into() }
    }

    fn make_email() -> OutboundEmail {
        email("Test", "Hello", Vec::new())
    }

    fn email(subject: &str, body: &str, attachments: Vec<(String, Vec<u8>)>) -> OutboundEmail {
        OutboundEmail {
            from: "bbs@example.com".into(),
            to: "user@example.com".into(),
            subject: subject.into(),
            body: body.into(),
            attachments,
            message_id: "42.1700000000@noded.local".into(),
            date: Timestamp::constant(1_700_000_000, 0),
        }
    }

    fn data_sent(c: &mut Client) -> String {
        c.process_line("220 OK");
        c.process_line("250 OK");
        c.process_line("334 user");
        c.process_line("334 pass");
        c.process_line("235 OK");
        c.process_line("250 OK");
        c.process_line("250 OK");
        let actions = c.process_line("354 Go");
        let Action::Send(s) = &actions[0] else { panic!("expected Send, got {:?}", actions[0]) };
        s.clone()
    }

    #[test]
    fn a_plain_message_is_sent_with_its_id_date_addresses_subject_and_body() {
        let mut c = Client::new(make_smtp(), make_account(), make_email());
        assert_eq!(
            data_sent(&mut c),
            "Message-ID: <42.1700000000@noded.local>\r\nDate: Tue, 14 Nov 2023 22:13:20 +0000\r\nFrom: <bbs@example.com>\r\nTo: <user@example.com>\r\nSubject: Test\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"utf-8\"\r\nContent-Transfer-Encoding: 7bit\r\n\r\nHello\r\n.\r\n"
        );
    }

    fn make_client() -> Client {
        Client::new(make_smtp(), make_account(), make_email())
    }

    #[test]
    fn with_starttls_the_ehlo_is_followed_by_starttls_and_a_second_ehlo() {
        let mut smtp = make_smtp();
        smtp.security = Security::StartTls;
        let mut c = Client::new(smtp, make_account(), make_email());
        c.process_line("220 mail.example.com ESMTP");
        assert_eq!(c.process_line("250-mail.example.com"), vec![]);
        assert_eq!(c.process_line("250 STARTTLS"), vec![Action::Send("STARTTLS\r\n".into())]);
        assert_eq!(
            c.process_line("220 Ready to start TLS"),
            vec![Action::StartTls, Action::Send("EHLO noded.local\r\n".into())]
        );
        assert_eq!(
            c.process_line("250 mail.example.com"),
            vec![Action::Send("AUTH LOGIN\r\n".into())]
        );
    }

    #[test]
    fn a_refused_starttls_ends_the_session_in_the_clear() {
        let mut smtp = make_smtp();
        smtp.security = Security::StartTls;
        let mut c = Client::new(smtp, make_account(), make_email());
        c.process_line("220 mail.example.com ESMTP");
        c.process_line("250 mail.example.com");
        assert_eq!(c.process_line("454 TLS not available"), vec![Action::Close]);
        assert_eq!(*c.state(), State::Error("STARTTLS refused: 454 TLS not available".into()));
    }

    #[test]
    fn greeting_sends_ehlo() {
        let mut c = make_client();
        let actions = c.process_line("220 mail.example.com ESMTP");
        assert_eq!(actions.len(), 1);
        let Action::Send(s) = &actions[0] else { panic!("expected Send, got {:?}", actions[0]) };
        assert!(s.starts_with("EHLO"));
    }

    #[test]
    fn ehlo_multi_line() {
        let mut c = make_client();
        c.process_line("220 mail.example.com ESMTP");
        let actions = c.process_line("250-mail.example.com");
        assert!(actions.is_empty());
        let actions = c.process_line("250 SIZE 52428800");
        assert!(!actions.is_empty());
        let Action::Send(s) = &actions[0] else { panic!("expected Send, got {:?}", actions[0]) };
        assert!(s.starts_with("AUTH"));
    }

    #[test]
    fn auth_flow() {
        let mut c = make_client();
        c.process_line("220 OK");
        c.process_line("250 OK");
        let actions = c.process_line("334 VXNlcm5hbWU6");
        assert_eq!(actions.len(), 1);
        let actions = c.process_line("334 UGFzc3dvcmQ6");
        assert_eq!(actions.len(), 1);
        let actions = c.process_line("235 Authentication successful");
        assert_eq!(actions.len(), 1);
        let Action::Send(s) = &actions[0] else { panic!("expected Send, got {:?}", actions[0]) };
        assert!(s.starts_with("MAIL FROM"));
    }

    #[test]
    fn no_auth_flow() {
        let mut smtp = make_smtp();
        smtp.auth_needed = false;
        let mut c = Client::new(smtp, make_account(), make_email());
        c.process_line("220 OK");
        let actions = c.process_line("250 OK");
        assert_eq!(actions.len(), 1);
        let Action::Send(s) = &actions[0] else { panic!("expected Send, got {:?}", actions[0]) };
        assert!(s.starts_with("MAIL FROM"));
    }

    #[test]
    fn data_phase() {
        let mut c = make_client();
        c.process_line("220 OK");
        c.process_line("250 OK");
        c.process_line("334 VXNlcm5hbWU6");
        c.process_line("334 UGFzc3dvcmQ6");
        c.process_line("235 OK");
        c.process_line("250 OK");
        c.process_line("250 OK");
        let actions = c.process_line("354 Start mail input");
        assert_eq!(actions.len(), 1);
        let Action::Send(s) = &actions[0] else { panic!("expected Send, got {:?}", actions[0]) };
        assert!(s.contains("Subject: Test"));
        assert!(s.contains("Hello"));
        assert!(s.ends_with(".\r\n"));
    }

    #[test]
    fn message_accepted() {
        let mut c = make_client();
        c.process_line("220 OK");
        c.process_line("250 OK");
        c.process_line("334 VXNlcm5hbWU6");
        c.process_line("334 UGFzc3dvcmQ6");
        c.process_line("235 OK");
        c.process_line("250 OK");
        c.process_line("250 OK");
        c.process_line("354 Go");
        let actions = c.process_line("250 Message accepted");
        assert!(actions.contains(&Action::Close));
        assert!(matches!(c.state(), State::Done));
    }

    #[test]
    fn bad_greeting() {
        let mut c = make_client();
        let actions = c.process_line("550 Go away");
        assert!(actions.contains(&Action::Close));
        assert!(matches!(c.state(), State::Error(_)));
    }

    #[test]
    fn dot_stuffing() {
        let mut c = Client::new(
            make_smtp(),
            make_account(),
            email("dots", ".leading dot\nnormal line", Vec::new()),
        );
        c.process_line("220 OK");
        c.process_line("250 OK");
        c.process_line("334 user");
        c.process_line("334 pass");
        c.process_line("235 OK");
        c.process_line("250 OK");
        c.process_line("250 OK");
        let actions = c.process_line("354 Go");
        let Action::Send(s) = &actions[0] else { panic!("expected Send, got {:?}", actions[0]) };
        assert!(s.contains("..leading dot"));
    }

    #[test]
    fn an_attachment_is_sent_as_a_named_mime_part_the_receiver_can_decode() {
        let mut c = Client::new(
            make_smtp(),
            make_account(),
            email("att", "see attached", vec![("file.bin".into(), vec![1, 2, 3])]),
        );
        let sent = data_sent(&mut c);
        let raw = sent.strip_suffix("\r\n.\r\n").unwrap_or(&sent);
        let message = mail_parser::MessageParser::default().parse(raw).unwrap();
        use mail_parser::MimeHeaders;
        assert_eq!(message.subject(), Some("att"));
        assert_eq!(message.body_text(0).as_deref(), Some("see attached"));
        let attachments: Vec<(String, String, Vec<u8>)> = message
            .attachments()
            .map(|part| {
                let content_type = part.content_type().unwrap();
                (
                    part.attachment_name().unwrap().to_string(),
                    format!("{}/{}", content_type.ctype(), content_type.subtype().unwrap_or("")),
                    part.contents().to_vec(),
                )
            })
            .collect();
        assert_eq!(
            attachments,
            [("file.bin".to_string(), "application/octet-stream".to_string(), vec![1, 2, 3])]
        );
    }

    #[test]
    fn default_ehlo_name() {
        let mut smtp = make_smtp();
        smtp.ehlo_name = None;
        let mut c = Client::new(smtp, make_account(), make_email());
        let actions = c.process_line("220 OK");
        let Action::Send(s) = &actions[0] else { panic!("expected Send, got {:?}", actions[0]) };
        assert!(s.contains("noded"));
    }

    #[test]
    fn error_state_ignores_input() {
        let mut c = make_client();
        c.process_line("550 Go away");
        assert!(matches!(c.state(), State::Error(_)));
        let actions = c.process_line("220 OK");
        assert!(actions.is_empty());
    }
}
