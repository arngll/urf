// SPDX-License-Identifier: ISC

use base64::Engine;
use proptest::prelude::*;

use super::{Response, Session};
use urf::station;
use urf_mail::message;
use urf_mail::message::testing::recipient;

#[derive(Debug, Clone)]
enum Op {
    AuthInitial(&'static str),
    Encoded(&'static str),
    Mail(&'static str),
    Rcpt(usize),
    Text(&'static str),
    Fixed(Fixed),
}

#[derive(Debug, Clone, Copy, strum::IntoStaticStr)]
enum Fixed {
    #[strum(serialize = "EHLO client.example")]
    Ehlo,
    #[strum(serialize = "HELO client.example")]
    Helo,
    #[strum(serialize = "AUTH LOGIN")]
    AuthLogin,
    #[strum(serialize = "*")]
    Unencoded,
    #[strum(serialize = "DATA")]
    Data,
    #[strum(serialize = ".")]
    Dot,
    #[strum(serialize = "RSET")]
    Rset,
    #[strum(serialize = "NOOP")]
    Noop,
    #[strum(serialize = "VRFY N0ABC")]
    Vrfy,
    #[strum(serialize = "XYZZY")]
    Unknown,
    #[strum(serialize = "QUIT")]
    Quit,
}

const USERS: [&str; 3] = ["N0ABC", "K1XYZ", "NOT A CALL"];
const PASSWORDS: [&str; 2] = ["secret", ""];
const RECIPIENTS: [&str; 3] = ["W1AW@N7LEM", "K2XYZ@N7LEM.#NCA.CA.USA.NOAM", "K3ABC@W9XYZ"];
const TEXTS: [&str; 5] = ["Subject: hello", "", "body line", "..stuffed", ".x"];

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        Just(Op::Fixed(Fixed::Ehlo)),
        Just(Op::Fixed(Fixed::Helo)),
        Just(Op::Fixed(Fixed::AuthLogin)),
        proptest::sample::select(USERS.to_vec()).prop_map(Op::AuthInitial),
        proptest::sample::select([USERS.as_slice(), PASSWORDS.as_slice()].concat())
            .prop_map(Op::Encoded),
        Just(Op::Fixed(Fixed::Unencoded)),
        proptest::sample::select(USERS[..2].to_vec()).prop_map(Op::Mail),
        (0..RECIPIENTS.len()).prop_map(Op::Rcpt),
        Just(Op::Fixed(Fixed::Data)),
        proptest::sample::select(TEXTS.to_vec()).prop_map(Op::Text),
        Just(Op::Fixed(Fixed::Dot)),
        Just(Op::Fixed(Fixed::Rset)),
        Just(Op::Fixed(Fixed::Noop)),
        Just(Op::Fixed(Fixed::Vrfy)),
        Just(Op::Fixed(Fixed::Unknown)),
        Just(Op::Fixed(Fixed::Quit)),
    ]
}

fn b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text)
}

fn line(op: &Op) -> String {
    match op {
        Op::AuthInitial(user) => format!("AUTH LOGIN {}", b64(user)),
        Op::Encoded(text) => b64(text),
        Op::Mail(user) => format!("MAIL FROM:<{}@client.example>", user.to_ascii_lowercase()),
        Op::Rcpt(i) => format!("RCPT TO:<{}>", RECIPIENTS[*i]),
        Op::Text(text) => (*text).into(),
        Op::Fixed(fixed) => <&str>::from(fixed).into(),
    }
}

fn destination(i: usize) -> message::Destination {
    match i {
        0 => message::Destination::Station { to: recipient("W1AW"), at: None },
        1 => message::Destination::Station { to: recipient("K2XYZ"), at: None },
        _ => message::Destination::Station {
            to: recipient("K3ABC"),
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
            Op::AuthInitial(user) => self.auth(Some(user)),
            Op::Mail(user) => self.mail(user),
            Op::Rcpt(i) => match &mut self.transaction {
                Some((_, to)) => {
                    to.push(destination(*i));
                    vec![Response::AskRecipient(destination(*i)), reply("250 OK")]
                }
                None => vec![reply("503 Bad sequence of commands")],
            },
            Op::Fixed(fixed) => self.fixed(*fixed),
            Op::Encoded(_) | Op::Text(_) => vec![reply("500 Unknown command")],
        }
    }

    fn fixed(&mut self, fixed: Fixed) -> Vec<Response> {
        match fixed {
            Fixed::Ehlo | Fixed::Helo => {
                self.transaction = None;
                vec![
                    reply("250-N7LEM Hello"),
                    reply("250-SIZE 67108864"),
                    reply("250-AUTH LOGIN"),
                    reply("250 OK"),
                ]
            }
            Fixed::AuthLogin => self.auth(None),
            Fixed::Data => match &self.transaction {
                Some((_, to)) if !to.is_empty() => {
                    self.mode = Mode::Data(Vec::new());
                    vec![reply("354 Start mail input; end with <CRLF>.<CRLF>")]
                }
                _ => vec![reply("503 Bad sequence of commands")],
            },
            Fixed::Rset => {
                self.transaction = None;
                vec![reply("250 OK")]
            }
            Fixed::Noop => vec![reply("250 OK")],
            Fixed::Vrfy => vec![reply("502 Command not implemented")],
            Fixed::Quit => vec![reply("221 N7LEM closing connection"), Response::Close],
            Fixed::Unencoded | Fixed::Dot | Fixed::Unknown => vec![reply("500 Unknown command")],
        }
    }

    fn auth(&mut self, initial: Option<&'static str>) -> Vec<Response> {
        if self.login.is_some() || self.transaction.is_some() {
            return vec![reply("503 Bad sequence of commands")];
        }
        let Some(user) = initial else {
            self.mode = Mode::AuthUser;
            return vec![reply("334 VXNlcm5hbWU6")];
        };
        self.user(&Op::Encoded(user))
    }

    fn mail(&mut self, user: &str) -> Vec<Response> {
        let Some(login) = &self.login else {
            return vec![reply("530 Authentication required")];
        };
        if login.as_str() != user {
            return vec![reply(&format!("553 {user} is not your callsign"))];
        }
        self.transaction = Some((*login, Vec::new()));
        vec![reply("250 OK")]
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
        let Ok(operator) = user.parse::<station::Callsign>() else {
            return vec![Response::RefuseAuth];
        };
        if password.is_empty() {
            return vec![Response::RefuseAuth];
        }
        let mut said = vec![Response::VerifyAuth { operator, password }];
        if proves {
            self.login = Some(operator);
            said.push(reply("235 Authentication successful"));
        } else {
            said.push(reply("535 Authentication failed"));
        }
        said
    }

    fn data(&mut self, mut lines: Vec<String>, op: &Op) -> Vec<Response> {
        if matches!(op, Op::Fixed(Fixed::Dot)) {
            let (from, to) = self.transaction.take().expect("DATA follows a transaction");
            let internet_utils::rfc822::Content { message_id, subject, body, attachments } =
                internet_utils::rfc822::Content::parse(&lines.join("\r\n"));
            return vec![Response::StoreMessage {
                from,
                to,
                message_id,
                subject,
                body,
                attachments,
            }];
        }
        let text = line(op);
        lines.push(match text.strip_prefix('.') {
            Some(rest) if !rest.is_empty() => rest.to_owned(),
            _ => text,
        });
        self.mode = Mode::Data(lines);
        Vec::new()
    }
}

fn run(ops: &[(Op, bool)]) -> Result<(), TestCaseError> {
    let node = "N7LEM".parse::<station::Id>().unwrap();
    let mut session = Session::new(node);
    let mut model = Model { mode: Mode::Command, transaction: None, login: None };
    prop_assert_eq!(session.on_connect(), "220 N7LEM ubb SMTP Service Ready");
    for (op, proves) in ops {
        let mut said = session.process_line(&line(op));
        if let Some(Response::VerifyAuth { operator, .. }) = said.last() {
            let operator = *operator;
            said.push(reply(session.confirm_auth(proves.then_some(&operator))));
        }
        if let Some(Response::AskRecipient(dst)) = said.last() {
            let dst = dst.clone();
            said.push(reply(&session.answer_recipient(dst, Ok(()))));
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
    fn an_smtp_session_answers_every_line_as_its_model_does(
        ops in proptest::collection::vec((op(), any::<bool>()), 0..60),
    ) {
        run(&ops)?;
    }
}
