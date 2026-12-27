// SPDX-License-Identifier: ISC

//! SMTP client state machine for outbound email relay.
//!
//! It does no I/O.  The caller feeds it response lines from the server and
//! executes the [`Action`] values it returns: send data, start TLS, or
//! close the socket.

use bstr::{BString, ByteSlice};
use bytes::Bytes;
use encodify::base64::MIME;
use jiff::Timestamp;
use mail_builder::MessageBuilder;
use mail_builder::headers::content_type::ContentType;
use mail_builder::mime::MimePart;

use internet_utils::rfc822::{self, FileName};
use urf_config::Security;
use urf_config::SmtpAccount;
use urf_mail::Attachment;
use urf_mail::charset::Charset;
use urf_mail::message;

const LONGEST_LINE: usize = 998;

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
    Send(BString),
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
    pub charset: Charset,
}

impl OutboundEmail {
    fn needs_8bit(&self) -> bool {
        !self.body.is_utf8()
            && self.body.lines().all(|line| {
                line.len() <= LONGEST_LINE && !line.contains(&b'\r') && !line.contains(&b'\0')
            })
    }
}

/// SMTP client state machine.
pub(crate) struct Client {
    state: State,
    smtp: SmtpAccount,
    email: OutboundEmail,
    secured: bool,
    takes_8bit: bool,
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
            takes_8bit: false,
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
        let reply = match self.reply.parse(&mut wire.as_bytes().iter()) {
            Ok(reply) => {
                self.reply = smtp_proto::response::parser::ResponseReceiver::default();
                Some(reply)
            }
            Err(smtp_proto::Error::NeedsMoreData { .. }) => return Vec::new(),
            Err(_) => {
                self.reply = smtp_proto::response::parser::ResponseReceiver::default();
                None
            }
        };
        if wait == Wait::Ehlo {
            self.takes_8bit = reply.as_ref().is_some_and(|reply| offers_8bitmime(&reply.message));
        }
        let code = reply.map(|reply| reply.code);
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
                    vec![Action::Send(format!("{user}\r\n").into())],
                )
            }
            (Wait::AuthPass, Some(334), Some(login)) => {
                let pass = base64(&login.password);
                self.advance(
                    State::Waiting(Wait::MailFrom),
                    vec![Action::Send(format!("{pass}\r\n").into())],
                )
            }
            (Wait::AuthPass | Wait::MailFrom, Some(235), _) => self.send_mail_from(),
            (Wait::MailFrom, Some(250), _) => {
                let to = &self.email.to;
                let rcpt = format!("RCPT TO:<{to}>\r\n");
                self.advance(State::Waiting(Wait::RcptTo), vec![Action::Send(rcpt.into())])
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
        Action::Send(format!("EHLO {}\r\n", self.smtp.ehlo_name).into())
    }

    /// Build a MAIL FROM command and transition to Wait::MailFrom.
    fn send_mail_from(&mut self) -> Vec<Action> {
        let from = &self.email.from;
        let body = if self.sends_8bit() { " BODY=8BITMIME" } else { "" };
        self.state = State::Waiting(Wait::MailFrom);
        vec![Action::Send(format!("MAIL FROM:<{from}>{body}\r\n").into())]
    }

    fn sends_8bit(&self) -> bool {
        self.takes_8bit && self.email.needs_8bit()
    }

    /// Build the full RFC 822 message body with dot-stuffing and final dot.
    fn build_message_body(&self) -> BString {
        let email = &self.email;
        let headers = MessageBuilder::new()
            .message_id(email.message_id.as_str())
            .date(email.date.as_second())
            .from(email.from.as_str())
            .to(email.to.as_str())
            .header("Subject", rfc822::subject_value(&email.subject, &email.charset));
        let names: Vec<FileName> = email
            .attachments
            .iter()
            .map(|file| FileName::new(&file.name, &email.charset))
            .collect();
        let text = self.with_8bit(text_part(&email.body, &email.charset));
        let body = if email.attachments.is_empty() {
            text
        } else {
            let files =
                email.attachments.iter().zip(&names).map(|(file, name)| file_part(file, name));
            let parts: Vec<MimePart<'_>> = std::iter::once(text).chain(files).collect();
            self.with_8bit(MimePart::new("multipart/mixed", parts))
        };
        let message = headers.body(body).write_to_vec().expect("a Vec takes every write");
        internet_utils::wire::dot_stuffed(&message).into()
    }

    fn with_8bit<'a>(&self, part: MimePart<'a>) -> MimePart<'a> {
        if self.sends_8bit() { part.transfer_encoding("8bit") } else { part }
    }
}

fn offers_8bitmime(ehlo: &str) -> bool {
    ehlo.lines().skip(1).any(|keyword| keyword.trim().eq_ignore_ascii_case("8BITMIME"))
}

fn text_part<'a>(body: &'a [u8], charset: &'a Charset) -> MimePart<'a> {
    let content_type = ContentType::new("text/plain").attribute("charset", charset.label(body));
    MimePart::new(content_type, body)
}

fn file_part<'a>(file: &'a Attachment, name: &'a FileName) -> MimePart<'a> {
    MimePart::new(file.content_type.as_str(), MIME.encode(&file.data).into_bytes())
        .header("Content-Disposition", name.disposition())
        .transfer_encoding("base64")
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
            charset: Charset::default(),
        }
    }

    fn data_sent(c: &mut Client) -> BString {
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
            "Message-ID: <42.1700000000@ubbnode.local>\r\nDate: Tue, 14 Nov 2023 22:13:20 +0000\r\nFrom: <bbs@example.com>\r\nTo: <user@example.com>\r\nSubject: Test\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"us-ascii\"\r\nContent-Transfer-Encoding: 7bit\r\n\r\nHello\r\n.\r\n"
        );
    }

    fn in_octets(subject: &[u8], body: &[u8], charset: &str) -> OutboundEmail {
        OutboundEmail {
            subject: subject.into(),
            body: Bytes::copy_from_slice(body),
            charset: charset.parse().unwrap(),
            ..make_email()
        }
    }

    fn sent_to(ehlo: &[&str], email: OutboundEmail) -> (Action, BString) {
        let smtp = SmtpAccount { login: None, ..make_smtp() };
        let mut c = Client::new(smtp, email);
        c.process_line("220 OK");
        let (last, first) = ehlo.split_last().unwrap();
        for line in first {
            assert_eq!(c.process_line(line), []);
        }
        let mail_from = c.process_line(last).remove(0);
        c.process_line("250 OK");
        c.process_line("250 OK");
        let Action::Send(message) = c.process_line("354 Go").remove(0) else {
            panic!("the message is not sent")
        };
        (mail_from, message)
    }

    const EIGHT_BIT: [&str; 3] = ["250-mail.example.com", "250-SIZE 52428800", "250 8BITMIME"];

    const FIELDS: &str = "Message-ID: <42.1700000000@ubbnode.local>\r\n\
         Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
         From: <bbs@example.com>\r\n\
         To: <user@example.com>\r\n";

    #[test]
    fn text_that_is_not_utf_8_is_sent_as_its_octets_to_a_server_that_takes_8_bits() {
        let email = in_octets(b"Tr\xE8s bien", b"caf\xE9\n.\nbar", "iso-8859-1");
        let (mail_from, message) = sent_to(&EIGHT_BIT, email);
        assert_eq!(mail_from, Action::Send("MAIL FROM:<bbs@example.com> BODY=8BITMIME\r\n".into()));
        let expected = [
            FIELDS.as_bytes(),
            b"Subject: =?iso-8859-1?Q?Tr=E8s_bien?=\r\n\
              MIME-Version: 1.0\r\n\
              Content-Type: text/plain; charset=\"iso-8859-1\"\r\n\
              Content-Transfer-Encoding: 8bit\r\n\
              \r\n\
              caf\xE9\r\n..\r\nbar\r\n.\r\n",
        ];
        assert_eq!(message, expected.concat());
    }

    #[test]
    fn text_that_is_not_utf_8_is_quoted_printable_to_a_server_that_does_not_take_8_bits() {
        let email = in_octets(b"\xF0\xD2", b"caf\xC1", "koi8-r");
        let (mail_from, message) = sent_to(&["250 mail.example.com"], email);
        assert_eq!(mail_from, Action::Send("MAIL FROM:<bbs@example.com>\r\n".into()));
        let expected = "Subject: =?koi8-r?Q?=F0=D2?=\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=\"koi8-r\"\r\n\
             Content-Transfer-Encoding: quoted-printable\r\n\
             \r\n\
             caf=C1\r\n.\r\n";
        assert_eq!(message, format!("{FIELDS}{expected}"));
    }

    #[test]
    fn text_that_8bit_does_not_allow_is_sent_in_ascii_to_every_server() {
        let longest = [vec![b'a'; 997], b"\xE9".to_vec()].concat();
        let too_long = [vec![b'a'; 998], b"\xE9".to_vec()].concat();
        for (body, mail_from) in [
            (longest.as_slice(), "MAIL FROM:<bbs@example.com> BODY=8BITMIME\r\n"),
            (&too_long, "MAIL FROM:<bbs@example.com>\r\n"),
            (b"a\rb\xE9", "MAIL FROM:<bbs@example.com>\r\n"),
            (b"a\0b\xE9", "MAIL FROM:<bbs@example.com>\r\n"),
        ] {
            let (sent, message) = sent_to(&EIGHT_BIT, in_octets(b"x", body, "iso-8859-1"));
            assert_eq!(sent, Action::Send(mail_from.into()));
            let is_8_bit = mail_from.ends_with(" BODY=8BITMIME\r\n");
            assert_eq!(message.contains_str("Content-Transfer-Encoding: 8bit\r\n"), is_8_bit);
            assert_eq!(message.is_ascii(), !is_8_bit);
        }
    }

    #[test]
    fn text_in_utf_8_is_labeled_utf_8_whatever_the_configured_character_set() {
        let email = in_octets(b"\xC3\xA9", b"caf\xC3\xA9", "koi8-r");
        let (mail_from, message) = sent_to(&EIGHT_BIT, email);
        assert_eq!(mail_from, Action::Send("MAIL FROM:<bbs@example.com>\r\n".into()));
        let expected = "Subject: =?utf-8?B?w6k=?=\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=\"utf-8\"\r\n\
             Content-Transfer-Encoding: quoted-printable\r\n\
             \r\n\
             caf=C3=A9\r\n.\r\n";
        assert_eq!(message, format!("{FIELDS}{expected}"));
    }

    #[test]
    fn a_file_whose_name_is_not_utf_8_is_named_in_the_configured_character_set() {
        let file = Attachment::octet_stream(b"\xE9t\xE9.bin".into(), vec![1, 2, 3]);
        let email =
            OutboundEmail { attachments: vec![file], ..in_octets(b"x", b"caf\xE9", "iso-8859-1") };
        let (_, message) = sent_to(&EIGHT_BIT, email);
        let (_, after) = message.split_once_str("boundary=\"").unwrap();
        let (boundary, _) = after.split_once_str("\"").unwrap();
        let expected = [
            FIELDS.as_bytes(),
            b"Subject: x\r\n\
              MIME-Version: 1.0\r\n\
              Content-Type: multipart/mixed;\r\n boundary=\"B\"\r\n\
              Content-Transfer-Encoding: 8bit\r\n\
              \r\n\
              --B\r\n\
              Content-Type: text/plain; charset=\"iso-8859-1\"\r\n\
              Content-Transfer-Encoding: 8bit\r\n\
              \r\n\
              caf\xE9\r\n\
              --B\r\n\
              Content-Type: application/octet-stream\r\n\
              Content-Disposition: attachment; filename*=iso-8859-1''%E9t%E9.bin\r\n\
              Content-Transfer-Encoding: base64\r\n\
              \r\n\
              AQID\r\n\
              \r\n\
              --B--\r\n\
              .\r\n",
        ];
        assert_eq!(message.replace(boundary, "B").as_bstr(), expected.concat().as_bstr());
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
                "Message-ID: <42.1700000000@ubbnode.local>\r\nDate: Tue, 14 Nov 2023 22:13:20 +0000\r\nFrom: <bbs@example.com>\r\nTo: <user@example.com>\r\nSubject: Test\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"us-ascii\"\r\nContent-Transfer-Encoding: 7bit\r\n\r\nHello\r\n.\r\n".into()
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
                "Message-ID: <42.1700000000@ubbnode.local>\r\nDate: Tue, 14 Nov 2023 22:13:20 +0000\r\nFrom: <bbs@example.com>\r\nTo: <user@example.com>\r\nSubject: dots\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"us-ascii\"\r\nContent-Transfer-Encoding: 7bit\r\n\r\n..leading dot\r\nnormal line\r\n.\r\n".into()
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
        let raw = sent.strip_suffix(b"\r\n.\r\n").unwrap_or(&sent);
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
