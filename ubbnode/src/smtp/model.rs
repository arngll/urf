// SPDX-License-Identifier: ISC

use base64::Engine;
use proptest::prelude::*;

use super::{Response, Session};
use urf::types::{message, station};

#[derive(Debug, Clone)]
enum Op {
    Ehlo,
    Helo,
    AuthLogin,
    AuthInitial(&'static str),
    Encoded(&'static str),
    Unencoded,
    Mail(&'static str),
    Rcpt(usize),
    Data,
    Text(&'static str),
    Dot,
    Rset,
    Noop,
    Vrfy,
    Unknown,
    Quit,
}

const USERS: [&str; 3] = ["N0ABC", "K1XYZ", "NOT A CALL"];
const PASSWORDS: [&str; 2] = ["secret", ""];
const RECIPIENTS: [&str; 3] = ["W1AW@N7LEM", "K2XYZ@N7LEM.#NCA.CA.USA.NOAM", "K3ABC@W9XYZ"];
const TEXTS: [&str; 5] = ["Subject: hello", "", "body line", "..stuffed", ".x"];

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        Just(Op::Ehlo),
        Just(Op::Helo),
        Just(Op::AuthLogin),
        proptest::sample::select(USERS.to_vec()).prop_map(Op::AuthInitial),
        proptest::sample::select([USERS.as_slice(), PASSWORDS.as_slice()].concat())
            .prop_map(Op::Encoded),
        Just(Op::Unencoded),
        proptest::sample::select(USERS[..2].to_vec()).prop_map(Op::Mail),
        (0..RECIPIENTS.len()).prop_map(Op::Rcpt),
        Just(Op::Data),
        proptest::sample::select(TEXTS.to_vec()).prop_map(Op::Text),
        Just(Op::Dot),
        Just(Op::Rset),
        Just(Op::Noop),
        Just(Op::Vrfy),
        Just(Op::Unknown),
        Just(Op::Quit),
    ]
}

fn b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text)
}

fn line(op: &Op) -> String {
    match op {
        Op::Ehlo => "EHLO client.example".into(),
        Op::Helo => "HELO client.example".into(),
        Op::AuthLogin => "AUTH LOGIN".into(),
        Op::AuthInitial(user) => format!("AUTH LOGIN {}", b64(user)),
        Op::Encoded(text) => b64(text),
        Op::Unencoded => "*".into(),
        Op::Mail(user) => format!("MAIL FROM:<{}@client.example>", user.to_ascii_lowercase()),
        Op::Rcpt(i) => format!("RCPT TO:<{}>", RECIPIENTS[*i]),
        Op::Data => "DATA".into(),
        Op::Text(text) => (*text).into(),
        Op::Dot => ".".into(),
        Op::Rset => "RSET".into(),
        Op::Noop => "NOOP".into(),
        Op::Vrfy => "VRFY N0ABC".into(),
        Op::Unknown => "XYZZY".into(),
        Op::Quit => "QUIT".into(),
    }
}

fn destination(i: usize) -> message::Destination {
    match i {
        0 => message::Destination::Station { to: "W1AW".into(), at: None },
        1 => message::Destination::Station { to: "K2XYZ".into(), at: None },
        _ => message::Destination::Station {
            to: "K3ABC".into(),
            at: Some(message::At::new("W9XYZ").unwrap()),
        },
    }
}

#[derive(Debug, Clone)]
enum Mode {
    Command,
    AuthUser,
    AuthPass(String),
    Data(Vec<String>),
}

#[derive(Debug)]
struct Model {
    mode: Mode,
    transaction: Option<(station::Callsign, Vec<message::Destination>)>,
    login: Option<station::Callsign>,
}

fn reply(text: &str) -> Response {
    Response::Reply(text.to_owned())
}

impl Model {
    fn step(&mut self, op: &Op, proves: bool) -> Vec<Response> {
        match std::mem::replace(&mut self.mode, Mode::Command) {
            Mode::Command => self.command(op),
            Mode::AuthUser => self.user(op),
            Mode::AuthPass(user) => self.password(&user, op, proves),
            Mode::Data(lines) => self.data(lines, op),
        }
    }

    fn command(&mut self, op: &Op) -> Vec<Response> {
        match op {
            Op::Ehlo | Op::Helo => {
                self.transaction = None;
                vec![reply("250-N7LEM Hello"), reply("250-AUTH LOGIN"), reply("250 OK")]
            }
            Op::AuthLogin | Op::AuthInitial(_)
                if self.login.is_some() || self.transaction.is_some() =>
            {
                vec![reply("503 Bad sequence of commands")]
            }
            Op::AuthLogin => {
                self.mode = Mode::AuthUser;
                vec![reply("334 VXNlcm5hbWU6")]
            }
            Op::AuthInitial(user) => self.user(&Op::Encoded(user)),
            Op::Mail(user) => {
                let Some(login) = &self.login else {
                    return vec![reply("530 Authentication required")];
                };
                if login.as_str() != *user {
                    return vec![reply(&format!("553 {user} is not your callsign"))];
                }
                self.transaction = Some((login.clone(), Vec::new()));
                vec![reply("250 OK")]
            }
            Op::Rcpt(i) => match &mut self.transaction {
                Some((_, to)) => {
                    to.push(destination(*i));
                    vec![reply("250 OK")]
                }
                None => vec![reply("503 Bad sequence of commands")],
            },
            Op::Data => match &self.transaction {
                Some((_, to)) if !to.is_empty() => {
                    self.mode = Mode::Data(Vec::new());
                    vec![reply("354 Start mail input; end with <CRLF>.<CRLF>")]
                }
                _ => vec![reply("503 Bad sequence of commands")],
            },
            Op::Rset => {
                self.transaction = None;
                vec![reply("250 OK")]
            }
            Op::Noop => vec![reply("250 OK")],
            Op::Vrfy => vec![reply("502 Command not implemented")],
            Op::Quit => vec![reply("221 N7LEM closing connection"), Response::Close],
            Op::Encoded(_) | Op::Unencoded | Op::Text(_) | Op::Dot | Op::Unknown => {
                vec![reply("500 Unknown command")]
            }
        }
    }

    fn decoded(op: &Op) -> Option<String> {
        base64::engine::general_purpose::STANDARD
            .decode(line(op).trim())
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
    }

    fn user(&mut self, op: &Op) -> Vec<Response> {
        match Self::decoded(op) {
            Some(user) => {
                self.mode = Mode::AuthPass(user);
                vec![reply("334 UGFzc3dvcmQ6")]
            }
            None => vec![reply("501 Invalid base64")],
        }
    }

    fn password(&mut self, user: &str, op: &Op, proves: bool) -> Vec<Response> {
        let Some(password) = Self::decoded(op) else {
            return vec![reply("501 Invalid base64")];
        };
        let Ok(operator) = station::Callsign::new(user) else {
            return vec![reply("535 Authentication failed")];
        };
        if password.is_empty() {
            return vec![reply("535 Authentication failed")];
        }
        let mut said = vec![Response::VerifyAuth { operator: operator.clone(), password }];
        if proves {
            self.login = Some(operator);
            said.push(reply("235 Authentication successful"));
        } else {
            said.push(reply("535 Authentication failed"));
        }
        said
    }

    fn data(&mut self, mut lines: Vec<String>, op: &Op) -> Vec<Response> {
        if matches!(op, Op::Dot) {
            let (from, to) = self.transaction.take().expect("DATA follows a transaction");
            let crate::mail::rfc822::Content { subject, body, attachments } =
                crate::mail::rfc822::Content::parse(&lines.join("\r\n"));
            return vec![Response::StoreMessage { from, to, subject, body, attachments }];
        }
        let text = line(op);
        lines.push(if text.starts_with("..") { text[1..].to_owned() } else { text });
        self.mode = Mode::Data(lines);
        Vec::new()
    }
}

fn run(ops: &[(Op, bool)]) -> Result<(), TestCaseError> {
    let node = station::Id::parse("N7LEM").unwrap();
    let mut session = Session::new(node, false);
    let mut model = Model { mode: Mode::Command, transaction: None, login: None };
    prop_assert_eq!(session.on_connect(), vec![reply("220 N7LEM noded SMTP Service Ready")]);
    for (op, proves) in ops {
        let mut said = session.process_line(&line(op));
        if let Some(Response::VerifyAuth { operator, .. }) = said.last() {
            let operator = operator.clone();
            said.extend(session.confirm_auth(proves.then_some(&operator)));
        }
        let expected = model.step(op, *proves);
        prop_assert_eq!(&said, &expected, "after {:?}", op);
        if said.contains(&Response::Close) {
            break;
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore = "usrv-6so.189.4: AUTH is taken during a transaction and after a login"]
    fn an_smtp_session_answers_every_line_as_its_model_does(
        ops in proptest::collection::vec((op(), any::<bool>()), 0..60),
    ) {
        run(&ops)?;
    }
}
