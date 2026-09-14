// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Async SMTP client state machine for outbound email relay.
//!
//! Pure state machine: no I/O. The caller feeds response lines from the server
//! and executes the returned [`Action`] values (send data, close socket).

use super::config::IspConfig;
use super::mime;
use crate::types::config::Security;

/// SMTP client states.
#[derive(Debug, PartialEq)]
pub enum State {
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
pub enum Action {
    Send(String),
    StartTls,
    Close,
}

/// An outbound email to send.
#[derive(Debug, Clone)]
pub struct OutboundEmail {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<(String, Vec<u8>)>,
}

/// SMTP client state machine.
pub struct Client {
    state: State,
    config: IspConfig,
    email: OutboundEmail,
    secured: bool,
}

impl Client {
    pub fn new(config: IspConfig, email: OutboundEmail) -> Self {
        Self { state: State::WaitGreeting, config, email, secured: false }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// Process a response line from the server.
    ///
    /// Returns actions for the caller to execute (send data or close).
    pub fn process_line(&mut self, line: &str) -> Vec<Action> {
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
                    if self.config.smtp_security == Security::StartTls && !self.secured {
                        self.state = State::WaitStartTls;
                        return vec![Action::Send("STARTTLS\r\n".into())];
                    }
                    if self.config.auth_needed {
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
                        .encode(self.config.account_name.as_bytes());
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
                        .encode(self.config.account_pass.as_bytes());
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
        let ehlo_name =
            if self.config.ehlo_name.is_empty() { "ubpq-rs" } else { &self.config.ehlo_name };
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
        let mut body = String::new();

        body.push_str(&format!("From: {}\r\n", email.from));
        body.push_str(&format!("To: {}\r\n", email.to));
        body.push_str(&format!("Subject: {}\r\n", email.subject));

        if email.attachments.is_empty() {
            body.push_str("Content-Type: text/plain; charset=UTF-8\r\n\r\n");
            body.push_str(&email.body);
        } else {
            let (boundary, mime_body) = mime::encode_multipart(&email.body, &email.attachments);
            body.push_str(&format!(
                "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n"
            ));
            body.push_str(&mime_body);
        }

        // Dot-stuff lines starting with '.'
        let mut stuffed = String::new();
        for line in body.lines() {
            if line.starts_with('.') {
                stuffed.push('.');
            }
            stuffed.push_str(line);
            stuffed.push_str("\r\n");
        }
        stuffed.push_str(".\r\n");
        stuffed
    }
}

/// Parse the 3-digit reply code from an SMTP response line.
fn parse_reply_code(line: &str) -> u16 {
    if line.len() >= 3 { line[..3].parse().unwrap_or(0) } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_config() -> IspConfig {
        IspConfig {
            smtp_host: "mail.example.com".into(),
            smtp_port: 587,
            smtp_security: Security::None,
            account_name: "user@example.com".into(),
            account_pass: "secret".into(),
            auth_needed: true,
            ehlo_name: "ubpq.local".into(),
            ..Default::default()
        }
    }

    fn make_email() -> OutboundEmail {
        OutboundEmail {
            from: "bbs@example.com".into(),
            to: "user@example.com".into(),
            subject: "Test".into(),
            body: "Hello".into(),
            attachments: Vec::new(),
        }
    }

    fn make_client() -> Client {
        Client::new(make_config(), make_email())
    }

    #[test]
    fn with_starttls_the_ehlo_is_followed_by_starttls_and_a_second_ehlo() {
        let mut config = make_config();
        config.smtp_security = Security::StartTls;
        let mut c = Client::new(config, make_email());
        c.process_line("220 mail.example.com ESMTP");
        assert_eq!(c.process_line("250-mail.example.com"), vec![]);
        assert_eq!(c.process_line("250 STARTTLS"), vec![Action::Send("STARTTLS\r\n".into())]);
        assert_eq!(
            c.process_line("220 Ready to start TLS"),
            vec![Action::StartTls, Action::Send("EHLO ubpq.local\r\n".into())]
        );
        assert_eq!(
            c.process_line("250 mail.example.com"),
            vec![Action::Send("AUTH LOGIN\r\n".into())]
        );
    }

    #[test]
    fn a_refused_starttls_ends_the_session_in_the_clear() {
        let mut config = make_config();
        config.smtp_security = Security::StartTls;
        let mut c = Client::new(config, make_email());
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
        let mut config = make_config();
        config.auth_needed = false;
        let mut c = Client::new(config, make_email());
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
            make_config(),
            OutboundEmail {
                from: "a@b.com".into(),
                to: "c@d.com".into(),
                subject: "dots".into(),
                body: ".leading dot\nnormal line".into(),
                attachments: Vec::new(),
            },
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
    fn with_attachment() {
        let mut c = Client::new(
            make_config(),
            OutboundEmail {
                from: "a@b.com".into(),
                to: "c@d.com".into(),
                subject: "att".into(),
                body: "see attached".into(),
                attachments: vec![("file.bin".into(), vec![1, 2, 3])],
            },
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
        assert!(s.contains("multipart/mixed"));
        assert!(s.contains("file.bin"));
        assert!(s.contains("base64"));
    }

    #[test]
    fn default_ehlo_name() {
        let mut config = make_config();
        config.ehlo_name = String::new();
        let mut c = Client::new(
            config,
            OutboundEmail {
                from: "a@b.com".into(),
                to: "c@d.com".into(),
                subject: "t".into(),
                body: "b".into(),
                attachments: Vec::new(),
            },
        );
        let actions = c.process_line("220 OK");
        let Action::Send(s) = &actions[0] else { panic!("expected Send, got {:?}", actions[0]) };
        assert!(s.contains("ubpq-rs"));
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
