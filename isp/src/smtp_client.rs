// SPDX-License-Identifier: ISC

//! SMTP client state machine for outbound email relay.
//!
//! It does no I/O.  The caller feeds it response lines from the server and
//! executes the [`Action`] values it returns: send data, start TLS, or
//! close the socket.

use bytes::Bytes;
use jiff::Timestamp;
use mail_builder::MessageBuilder;
use mail_builder::headers::content_type::ContentType;
use mail_builder::mime::MimePart;

use urf_config::Security;
use urf_config::SmtpAccount;
use urf_mail::Attachment;
use urf_mail::{message, octets};

/// SMTP client states.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum State {
    Waiting(Wait),
    Done,
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    Greeting,
    Ehlo,
    StartTls,
    AuthUser,
    AuthPass,
    MailFrom,
    RcptTo,
    Data,
    BodyAck,
}

impl Wait {
    fn refused(self) -> &'static str {
        match self {
            Self::Greeting => "Bad greeting",
            Self::StartTls => "STARTTLS refused",
            Self::Ehlo => "EHLO rejected",
            Self::AuthUser => "AUTH rejected",
            Self::AuthPass => "AUTH PASS rejected",
            Self::MailFrom => "MAIL FROM rejected",
            Self::RcptTo => "RCPT TO rejected",
            Self::Data => "DATA rejected",
            Self::BodyAck => "Message rejected",
        }
    }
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
    pub subject: message::Subject,
    pub body: Bytes,
    pub attachments: Vec<Attachment>,
    pub message_id: String,
    pub date: Timestamp,
}

/// SMTP client state machine.
pub(crate) struct Client {
    state: State,
    smtp: SmtpAccount,
    email: OutboundEmail,
    secured: bool,
    /// The reply being read, which may have several lines.
    reply: smtp_proto::response::parser::ResponseReceiver,
}

impl Client {
    pub(crate) fn new(smtp: SmtpAccount, email: OutboundEmail) -> Self {
        Self {
            state: State::Waiting(Wait::Greeting),
            smtp,
            email,
            secured: false,
            reply: smtp_proto::response::parser::ResponseReceiver::default(),
        }
    }

    pub(crate) fn state(&self) -> &State {
        &self.state
    }

    /// Process a response line from the server, and return the actions for
    /// the caller to execute.
    pub(crate) fn process_line(&mut self, line: &str) -> Vec<Action> {
        let State::Waiting(wait) = self.state else {
            return Vec::new();
        };
        let wire = format!("{line}\r\n");
        let code = match self.reply.parse(&mut wire.as_bytes().iter()) {
            Ok(reply) => {
                self.reply = smtp_proto::response::parser::ResponseReceiver::default();
                Some(reply.code)
            }
            Err(smtp_proto::Error::NeedsMoreData { .. }) => return Vec::new(),
            Err(_) => {
                self.reply = smtp_proto::response::parser::ResponseReceiver::default();
                None
            }
        };
        let starttls_next = self.smtp.security == Security::StartTls && !self.secured;
        match (wait, code, self.smtp.login.clone()) {
            (Wait::Greeting, Some(220), _) => {
                self.advance(State::Waiting(Wait::Ehlo), vec![self.ehlo()])
            }
            (Wait::StartTls, Some(220), _) => {
                self.secured = true;
                self.advance(State::Waiting(Wait::Ehlo), vec![Action::StartTls, self.ehlo()])
            }
            (Wait::Ehlo, Some(250), _) if starttls_next => self
                .advance(State::Waiting(Wait::StartTls), vec![Action::Send("STARTTLS\r\n".into())]),
            (Wait::Ehlo, Some(250), Some(_)) => self.advance(
                State::Waiting(Wait::AuthUser),
                vec![Action::Send("AUTH LOGIN\r\n".into())],
            ),
            (Wait::Ehlo, Some(250), None) => self.send_mail_from(),
            (Wait::AuthUser, Some(334), Some(login)) => {
                let user = base64(&login.name);
                self.advance(
                    State::Waiting(Wait::AuthPass),
                    vec![Action::Send(format!("{user}\r\n"))],
                )
            }
            (Wait::AuthPass, Some(334), Some(login)) => {
                let pass = base64(&login.password);
                self.advance(
                    State::Waiting(Wait::MailFrom),
                    vec![Action::Send(format!("{pass}\r\n"))],
                )
            }
            (Wait::AuthPass | Wait::MailFrom, Some(235), _) => self.send_mail_from(),
            (Wait::MailFrom, Some(250), _) => {
                let to = &self.email.to;
                let rcpt = format!("RCPT TO:<{to}>\r\n");
                self.advance(State::Waiting(Wait::RcptTo), vec![Action::Send(rcpt)])
            }
            (Wait::RcptTo, Some(250 | 251), _) => {
                self.advance(State::Waiting(Wait::Data), vec![Action::Send("DATA\r\n".into())])
            }
            (Wait::Data, Some(354), _) => {
                let stuffed = self.build_message_body();
                self.advance(State::Waiting(Wait::BodyAck), vec![Action::Send(stuffed)])
            }
            (Wait::BodyAck, Some(250), _) => {
                self.advance(State::Done, vec![Action::Send("QUIT\r\n".into()), Action::Close])
            }
            (wait, _, _) => self
                .advance(State::Error(format!("{}: {line}", wait.refused())), vec![Action::Close]),
        }
    }

    fn advance(&mut self, next: State, actions: Vec<Action>) -> Vec<Action> {
        self.state = next;
        actions
    }

    fn ehlo(&self) -> Action {
        Action::Send(format!("EHLO {}\r\n", self.smtp.ehlo_name))
    }

    /// Build a MAIL FROM command and transition to Wait::MailFrom.
    fn send_mail_from(&mut self) -> Vec<Action> {
        let from = &self.email.from;
        self.state = State::Waiting(Wait::MailFrom);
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
            .subject(octets::lossy(&email.subject));
        message.text_body = Some(text_part(&email.body));
        for att in &email.attachments {
            message = message.attachment(
                att.content_type.as_str(),
                octets::lossy(&att.name),
                att.data.as_ref(),
            );
        }
        let body = message.write_to_string().expect("mail-builder writes UTF-8");
        let stuffed = internet_utils::wire::dot_stuffed(body.as_bytes());
        String::from_utf8(stuffed).expect("the dots are ASCII")
    }
}

fn text_part(body: &[u8]) -> MimePart<'_> {
    if let Ok(text) = std::str::from_utf8(body) {
        MimePart::new("text/plain", text)
    } else {
        let unknown = ContentType::new("text/plain").attribute("charset", "unknown-8bit");
        MimePart::new(unknown, body)
    }
}

fn base64(text: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf_config::Credentials;

    fn make_smtp() -> SmtpAccount {
        SmtpAccount {
            host: "mail.example.com".into(),
            port: 587,
            security: Security::None,
            login: Some(Credentials { name: "user@example.com".into(), password: "secret".into() }),
            ehlo_name: "ubbnode.local".into(),
        }
    }

    fn make_email() -> OutboundEmail {
        email("Test", "Hello", Vec::new())
    }

    fn email(subject: &str, body: &str, attachments: Vec<Attachment>) -> OutboundEmail {
        OutboundEmail {
            from: "bbs@example.com".into(),
            to: "user@example.com".into(),
            subject: subject.into(),
            body: body.to_owned().into(),
            attachments,
            message_id: "42.1700000000@ubbnode.local".into(),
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
        let mut c = Client::new(make_smtp(), make_email());
        assert_eq!(
            data_sent(&mut c),
            "Message-ID: <42.1700000000@ubbnode.local>\r\nDate: Tue, 14 Nov 2023 22:13:20 +0000\r\nFrom: <bbs@example.com>\r\nTo: <user@example.com>\r\nSubject: Test\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"utf-8\"\r\nContent-Transfer-Encoding: 7bit\r\n\r\nHello\r\n.\r\n"
        );
    }

    #[test]
    fn a_body_that_is_not_utf_8_is_sent_as_its_bytes_in_no_named_charset() {
        let latin_1 = bytes::Bytes::from_static(b"caf\xe9");
        let mut c = Client::new(make_smtp(), OutboundEmail { body: latin_1, ..make_email() });
        assert_eq!(
            data_sent(&mut c),
            "Message-ID: <42.1700000000@ubbnode.local>\r\nDate: Tue, 14 Nov 2023 22:13:20 +0000\r\nFrom: <bbs@example.com>\r\nTo: <user@example.com>\r\nSubject: Test\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"unknown-8bit\"\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\ncaf=E9\r\n.\r\n"
        );
    }

    fn make_client() -> Client {
        Client::new(make_smtp(), make_email())
    }

    #[test]
    fn with_starttls_the_ehlo_is_followed_by_starttls_and_a_second_ehlo() {
        let mut smtp = make_smtp();
        smtp.security = Security::StartTls;
        let mut c = Client::new(smtp, make_email());
        c.process_line("220 mail.example.com ESMTP");
        assert_eq!(c.process_line("250-mail.example.com"), vec![]);
        assert_eq!(c.process_line("250 STARTTLS"), vec![Action::Send("STARTTLS\r\n".into())]);
        assert_eq!(
            c.process_line("220 Ready to start TLS"),
            vec![Action::StartTls, Action::Send("EHLO ubbnode.local\r\n".into())]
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
        let mut c = Client::new(smtp, make_email());
        c.process_line("220 mail.example.com ESMTP");
        c.process_line("250 mail.example.com");
        assert_eq!(c.process_line("454 TLS not available"), vec![Action::Close]);
        assert_eq!(*c.state(), State::Error("STARTTLS refused: 454 TLS not available".into()));
    }

    #[test]
    fn greeting_sends_ehlo() {
        let mut c = make_client();
        assert_eq!(
            c.process_line("220 mail.example.com ESMTP"),
            vec![Action::Send("EHLO ubbnode.local\r\n".into())]
        );
    }

    #[test]
    fn ehlo_multi_line() {
        let mut c = make_client();
        c.process_line("220 mail.example.com ESMTP");
        assert_eq!(c.process_line("250-mail.example.com"), vec![]);
        assert_eq!(
            c.process_line("250 SIZE 52428800"),
            vec![Action::Send("AUTH LOGIN\r\n".into())]
        );
    }

    #[test]
    fn auth_flow() {
        let mut c = make_client();
        c.process_line("220 OK");
        c.process_line("250 OK");
        assert_eq!(
            c.process_line("334 VXNlcm5hbWU6"),
            vec![Action::Send("dXNlckBleGFtcGxlLmNvbQ==\r\n".into())]
        );
        assert_eq!(c.process_line("334 UGFzc3dvcmQ6"), vec![Action::Send("c2VjcmV0\r\n".into())]);
        assert_eq!(
            c.process_line("235 Authentication successful"),
            vec![Action::Send("MAIL FROM:<bbs@example.com>\r\n".into())]
        );
    }

    #[test]
    fn no_auth_flow() {
        let mut smtp = make_smtp();
        smtp.login = None;
        let mut c = Client::new(smtp, make_email());
        c.process_line("220 OK");
        assert_eq!(
            c.process_line("250 OK"),
            vec![Action::Send("MAIL FROM:<bbs@example.com>\r\n".into())]
        );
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
        assert_eq!(
            c.process_line("354 Start mail input"),
            vec![Action::Send(
                "Message-ID: <42.1700000000@ubbnode.local>\r\nDate: Tue, 14 Nov 2023 22:13:20 +0000\r\nFrom: <bbs@example.com>\r\nTo: <user@example.com>\r\nSubject: Test\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"utf-8\"\r\nContent-Transfer-Encoding: 7bit\r\n\r\nHello\r\n.\r\n".into()
            )]
        );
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
        assert_eq!(
            c.process_line("250 Message accepted"),
            vec![Action::Send("QUIT\r\n".into()), Action::Close]
        );
        assert!(matches!(c.state(), State::Done));
    }

    #[test]
    fn a_recipient_the_server_will_forward_to_is_accepted() {
        let mut smtp = make_smtp();
        smtp.login = None;
        let mut c = Client::new(smtp, make_email());
        c.process_line("220 OK");
        c.process_line("250 OK");
        c.process_line("250 OK");
        assert_eq!(
            c.process_line("251 User not local; will forward to <user@example.net>"),
            vec![Action::Send("DATA\r\n".into())]
        );
    }

    #[test]
    fn bad_greeting() {
        let mut c = make_client();
        assert_eq!(c.process_line("550 Go away"), vec![Action::Close]);
        assert_eq!(*c.state(), State::Error("Bad greeting: 550 Go away".into()));
    }

    #[test]
    fn dot_stuffing() {
        let mut c =
            Client::new(make_smtp(), email("dots", ".leading dot\nnormal line", Vec::new()));
        c.process_line("220 OK");
        c.process_line("250 OK");
        c.process_line("334 user");
        c.process_line("334 pass");
        c.process_line("235 OK");
        c.process_line("250 OK");
        c.process_line("250 OK");
        assert_eq!(
            c.process_line("354 Go"),
            vec![Action::Send(
                "Message-ID: <42.1700000000@ubbnode.local>\r\nDate: Tue, 14 Nov 2023 22:13:20 +0000\r\nFrom: <bbs@example.com>\r\nTo: <user@example.com>\r\nSubject: dots\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"utf-8\"\r\nContent-Transfer-Encoding: 7bit\r\n\r\n..leading dot\r\nnormal line\r\n.\r\n".into()
            )]
        );
    }

    #[test]
    fn an_attachment_is_sent_as_a_named_mime_part_the_receiver_can_decode() {
        let mut c = Client::new(
            make_smtp(),
            email(
                "att",
                "see attached",
                vec![Attachment::octet_stream("file.bin".into(), vec![1, 2, 3])],
            ),
        );
        let sent = data_sent(&mut c);
        let raw = sent.strip_suffix("\r\n.\r\n").unwrap_or(&sent);
        let message = mail_parser::MessageParser::default().parse(raw).unwrap();
        assert_eq!(message.subject(), Some("att"));
        assert_eq!(message.body_text(0).as_deref(), Some("see attached"));
        let attachments: Vec<Attachment> = message
            .attachments()
            .map(|part| {
                let content_type = part.content_type().unwrap();
                Attachment::new(
                    part.attachment_name().unwrap().into(),
                    format!("{}/{}", content_type.ctype(), content_type.subtype().unwrap_or("")),
                    part.decoded().into_owned(),
                )
            })
            .collect();
        assert_eq!(attachments, [Attachment::octet_stream("file.bin".into(), vec![1, 2, 3])]);
    }

    #[test]
    fn a_line_that_is_no_reply_ends_the_session_and_a_multi_line_reply_is_read_whole() {
        let mut c = make_client();
        assert_eq!(c.process_line("ok 250"), vec![Action::Close]);
        assert_eq!(*c.state(), State::Error("Bad greeting: ok 250".into()));

        let mut c = make_client();
        c.process_line("220 mail.example.com ESMTP");
        assert_eq!(c.process_line("250-mail.example.com"), vec![]);
        assert_eq!(c.process_line("250-SIZE 52428800"), vec![]);
        assert_eq!(c.process_line("250 8BITMIME"), vec![Action::Send("AUTH LOGIN\r\n".into())]);
    }

    #[test]
    fn error_state_ignores_input() {
        let mut c = make_client();
        c.process_line("550 Go away");
        assert!(matches!(c.state(), State::Error(_)));
        assert_eq!(c.process_line("220 OK"), vec![]);
    }
}
