// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::{MailboxEntry, Response, Session};
use urf::station;
use urf_mail::message;

#[derive(Debug, Clone)]
enum Op {
    User(&'static str),
    Pass(&'static str),
    List(Option<usize>),
    Retr(usize),
    Top(usize, usize),
    Dele(usize),
    Uidl(Option<usize>),
    Fixed(Fixed),
}

#[derive(Debug, Clone, Copy, strum::IntoStaticStr)]
enum Fixed {
    #[strum(serialize = "STAT")]
    Stat,
    #[strum(serialize = "RSET")]
    Rset,
    #[strum(serialize = "NOOP")]
    Noop,
    #[strum(serialize = "XYZZY")]
    Unknown,
    #[strum(serialize = "QUIT")]
    Quit,
}

fn op() -> impl Strategy<Value = Op> {
    let seq = 0usize..7;
    prop_oneof![
        proptest::sample::select(vec!["n0abc", "K1XYZ", "NOT!", ""]).prop_map(Op::User),
        proptest::sample::select(vec!["secret", ""]).prop_map(Op::Pass),
        Just(Op::Fixed(Fixed::Stat)),
        proptest::option::of(seq.clone()).prop_map(Op::List),
        seq.clone().prop_map(Op::Retr),
        (seq.clone(), 0usize..20).prop_map(|(n, k)| Op::Top(n, k)),
        seq.clone().prop_map(Op::Dele),
        Just(Op::Fixed(Fixed::Rset)),
        Just(Op::Fixed(Fixed::Noop)),
        proptest::option::of(seq).prop_map(Op::Uidl),
        Just(Op::Fixed(Fixed::Unknown)),
        Just(Op::Fixed(Fixed::Quit)),
    ]
}

fn line(op: &Op) -> String {
    let some = |n: &Option<usize>| n.map(|n| format!(" {n}")).unwrap_or_default();
    match op {
        Op::User(call) => format!("USER {call}"),
        Op::Pass(password) => format!("pass {password}"),
        Op::List(n) => format!("LIST{}", some(n)),
        Op::Retr(n) => format!("RETR {n}"),
        Op::Top(n, k) => format!("TOP {n} {k}"),
        Op::Dele(n) => format!("DELE {n}"),
        Op::Uidl(n) => format!("uidl{}", some(n)),
        Op::Fixed(fixed) => <&str>::from(fixed).into(),
    }
}

fn id(seq: usize) -> message::Id {
    message::Id(u32::try_from(100 + 7 * seq).unwrap())
}

fn reply(text: impl Into<String>) -> Response {
    Response::Reply(text.into())
}

#[derive(Debug)]
enum Stage {
    Authorization,
    UserGiven(station::Callsign),
    Transaction,
}

struct Model {
    stage: Stage,
    sizes: Vec<usize>,
    deleted: Vec<message::Id>,
}

enum Message<'a> {
    Absent,
    Deleted,
    Present(usize, &'a usize),
}

impl Model {
    fn message(&self, seq: usize) -> Message<'_> {
        match seq.checked_sub(1).and_then(|i| self.sizes.get(i)) {
            None => Message::Absent,
            Some(_) if self.deleted.contains(&id(seq)) => Message::Deleted,
            Some(size) => Message::Present(seq, size),
        }
    }

    fn live(&self) -> Vec<(usize, usize)> {
        (1..=self.sizes.len())
            .filter(|&seq| !self.deleted.contains(&id(seq)))
            .map(|seq| (seq, self.sizes[seq - 1]))
            .collect()
    }

    fn octets(&self) -> (usize, usize) {
        let live = self.live();
        (live.len(), live.iter().map(|(_, size)| size).sum())
    }

    fn step(&mut self, op: &Op, proves: bool) -> Vec<Response> {
        match (&self.stage, op) {
            (Stage::Transaction, Op::Fixed(Fixed::Quit)) => {
                vec![Response::Update, Response::Close]
            }
            (_, Op::Fixed(Fixed::Quit)) => {
                if matches!(self.stage, Stage::UserGiven(_)) {
                    self.stage = Stage::Authorization;
                }
                vec![reply("+OK Goodbye"), Response::Close]
            }
            (Stage::Authorization, Op::User("")) => vec![reply("-ERR Missing username")],
            (Stage::Authorization, Op::User(call)) => match call.parse::<station::Callsign>() {
                Ok(call_) => {
                    self.stage = Stage::UserGiven(call_);
                    vec![reply(format!("+OK User {call} accepted"))]
                }
                Err(_) => {
                    vec![Response::RefuseLogin(format!("-ERR {call} is not a callsign"))]
                }
            },
            (Stage::UserGiven(_), Op::Pass("")) => vec![reply("-ERR Missing password")],
            (Stage::UserGiven(call), Op::Pass(password)) => {
                let fetch = Response::FetchMailbox { call: *call, password: (*password).into() };
                if proves {
                    self.stage = Stage::Transaction;
                    let (count, size) = self.octets();
                    vec![fetch, reply(format!("+OK Maildrop has {count} messages ({size} octets)"))]
                } else {
                    self.stage = Stage::Authorization;
                    vec![fetch, reply("-ERR Authentication failed")]
                }
            }
            (Stage::Transaction, op) => self.transaction(op),
            _ => vec![reply("-ERR Unknown command")],
        }
    }

    fn transaction(&mut self, op: &Op) -> Vec<Response> {
        match op {
            Op::List(None) => {
                let (count, size) = self.octets();
                let mut lines = vec![format!("+OK {count} messages ({size} octets)")];
                lines.extend(self.live().iter().map(|(seq, size)| format!("{seq} {size}")));
                lines.push(".".into());
                vec![Response::MultiLine(lines)]
            }
            Op::List(Some(n)) => self.present(*n, |seq, size| reply(format!("+OK {seq} {size}"))),
            Op::Retr(n) => self.present(*n, |seq, _| Response::RetrieveMessage(id(seq))),
            Op::Top(n, lines) => {
                self.present(*n, |seq, _| Response::RetrieveTop { id: id(seq), lines: *lines })
            }
            Op::Dele(n) => self.dele(*n),
            Op::Uidl(None) => {
                let mut lines = vec!["+OK".to_owned()];
                lines.extend(self.live().iter().map(|(seq, _)| format!("{seq} {}", id(*seq))));
                lines.push(".".into());
                vec![Response::MultiLine(lines)]
            }
            Op::Uidl(Some(n)) => self.present(*n, |seq, _| reply(format!("+OK {seq} {}", id(seq)))),
            Op::Fixed(fixed) => self.fixed(*fixed),
            Op::User(_) | Op::Pass(_) => vec![reply("-ERR Unknown command")],
        }
    }

    fn fixed(&mut self, fixed: Fixed) -> Vec<Response> {
        match fixed {
            Fixed::Stat => {
                let (count, size) = self.octets();
                vec![reply(format!("+OK {count} {size}"))]
            }
            Fixed::Rset => {
                let undeleted = self.deleted.len();
                self.deleted.clear();
                vec![reply(format!("+OK {undeleted} messages undeleted"))]
            }
            Fixed::Noop => vec![reply("+OK")],
            Fixed::Unknown | Fixed::Quit => vec![reply("-ERR Unknown command")],
        }
    }

    fn present(&self, n: usize, answer: impl FnOnce(usize, usize) -> Response) -> Vec<Response> {
        match self.message(n) {
            Message::Present(seq, size) => vec![answer(seq, *size)],
            Message::Absent => vec![reply("-ERR No such message")],
            Message::Deleted => vec![reply("-ERR Message deleted")],
        }
    }

    fn dele(&mut self, n: usize) -> Vec<Response> {
        match self.message(n) {
            Message::Present(seq, _) => {
                self.deleted.push(id(seq));
                vec![reply(format!("+OK Message {seq} deleted"))]
            }
            Message::Deleted => vec![reply("-ERR Message already deleted")],
            Message::Absent => vec![reply("-ERR No such message")],
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_pop3_session_answers_every_line_as_its_model_does(
        sizes in proptest::collection::vec(0usize..5000, 0..5),
        ops in proptest::collection::vec((op(), any::<bool>()), 0..60),
    ) {
        let mut session = Session::new("N7LEM".parse::<station::Id>().unwrap());
        let mut model = Model { stage: Stage::Authorization, sizes, deleted: Vec::new() };
        prop_assert_eq!(session.on_connect(), "+OK N7LEM ubb POP3 server ready");
        for (op, proves) in &ops {
            let mut said = session.process_line(&line(op));
            if let Some(Response::FetchMailbox { call, .. }) = said.last() {
                let entries = model
                    .sizes
                    .iter()
                    .enumerate()
                    .map(|(i, &size)| MailboxEntry { seq: i + 1, msg_id: id(i + 1), size })
                    .collect();
                let maildrop = proves.then(|| (*call, entries));
                said.push(reply(session.confirm_auth(maildrop)));
            }
            prop_assert_eq!(&said, &model.step(op, *proves), "after {:?}", op);
            if said.contains(&Response::Close) {
                prop_assert_eq!(session.deleted(), model.deleted.as_slice());
                break;
            }
        }
    }
}
