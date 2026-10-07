// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::{MailboxEntry, Response, Session};
use urf::types::{message, station};

#[derive(Debug, Clone)]
enum Op {
    User(&'static str),
    Pass(&'static str),
    Stat,
    List(Option<usize>),
    Retr(usize),
    Top(usize, usize),
    Dele(usize),
    Rset,
    Noop,
    Uidl(Option<usize>),
    Unknown,
    Quit,
}

fn op() -> impl Strategy<Value = Op> {
    let seq = 0usize..7;
    prop_oneof![
        proptest::sample::select(vec!["n0abc", "K1XYZ", "NOT!", ""]).prop_map(Op::User),
        proptest::sample::select(vec!["secret", ""]).prop_map(Op::Pass),
        Just(Op::Stat),
        proptest::option::of(seq.clone()).prop_map(Op::List),
        seq.clone().prop_map(Op::Retr),
        (seq.clone(), 0usize..20).prop_map(|(n, k)| Op::Top(n, k)),
        seq.clone().prop_map(Op::Dele),
        Just(Op::Rset),
        Just(Op::Noop),
        proptest::option::of(seq).prop_map(Op::Uidl),
        Just(Op::Unknown),
        Just(Op::Quit),
    ]
}

fn line(op: &Op) -> String {
    let some = |n: &Option<usize>| n.map(|n| format!(" {n}")).unwrap_or_default();
    match op {
        Op::User(call) => format!("USER {call}"),
        Op::Pass(password) => format!("pass {password}"),
        Op::Stat => "STAT".into(),
        Op::List(n) => format!("LIST{}", some(n)),
        Op::Retr(n) => format!("RETR {n}"),
        Op::Top(n, k) => format!("TOP {n} {k}"),
        Op::Dele(n) => format!("DELE {n}"),
        Op::Rset => "RSET".into(),
        Op::Noop => "NOOP".into(),
        Op::Uidl(n) => format!("uidl{}", some(n)),
        Op::Unknown => "XYZZY".into(),
        Op::Quit => "QUIT".into(),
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
            (_, Op::Quit) => {
                if matches!(self.stage, Stage::UserGiven(_)) {
                    self.stage = Stage::Authorization;
                }
                vec![reply("+OK Goodbye"), Response::Close]
            }
            (Stage::Authorization, Op::User("")) => vec![reply("-ERR Missing username")],
            (Stage::Authorization, Op::User(call)) => match station::Callsign::new(call) {
                Ok(call_) => {
                    self.stage = Stage::UserGiven(call_);
                    vec![reply(format!("+OK User {call} accepted"))]
                }
                Err(_) => vec![reply(format!("-ERR {call} is not a callsign"))],
            },
            (Stage::UserGiven(_), Op::Pass("")) => vec![reply("-ERR Missing password")],
            (Stage::UserGiven(call), Op::Pass(password)) => {
                let fetch =
                    Response::FetchMailbox { call: call.clone(), password: (*password).into() };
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
        let refused = |m: &Message<'_>| match m {
            Message::Absent => Some(reply("-ERR No such message")),
            Message::Deleted => Some(reply("-ERR Message deleted")),
            Message::Present(..) => None,
        };
        match op {
            Op::Stat => {
                let (count, size) = self.octets();
                vec![reply(format!("+OK {count} {size}"))]
            }
            Op::List(None) => {
                let (count, size) = self.octets();
                let mut lines = vec![format!("+OK {count} messages ({size} octets)")];
                lines.extend(self.live().iter().map(|(seq, size)| format!("{seq} {size}")));
                lines.push(".".into());
                vec![Response::MultiLine(lines)]
            }
            Op::List(Some(n)) => match self.message(*n) {
                Message::Present(seq, size) => vec![reply(format!("+OK {seq} {size}"))],
                m => vec![refused(&m).unwrap()],
            },
            Op::Retr(n) => match self.message(*n) {
                Message::Present(seq, _) => vec![Response::RetrieveMessage(id(seq))],
                m => vec![refused(&m).unwrap()],
            },
            Op::Top(n, lines) => match self.message(*n) {
                Message::Present(seq, _) => {
                    vec![Response::RetrieveTop { id: id(seq), lines: *lines }]
                }
                m => vec![refused(&m).unwrap()],
            },
            Op::Dele(n) => match self.message(*n) {
                Message::Present(seq, _) => {
                    self.deleted.push(id(seq));
                    vec![reply(format!("+OK Message {seq} deleted"))]
                }
                Message::Deleted => vec![reply("-ERR Message already deleted")],
                Message::Absent => vec![reply("-ERR No such message")],
            },
            Op::Rset => {
                let undeleted = self.deleted.len();
                self.deleted.clear();
                vec![reply(format!("+OK {undeleted} messages undeleted"))]
            }
            Op::Noop => vec![reply("+OK")],
            Op::Uidl(None) => {
                let mut lines = vec!["+OK".to_owned()];
                lines.extend(self.live().iter().map(|(seq, _)| format!("{seq} {}", id(*seq))));
                lines.push(".".into());
                vec![Response::MultiLine(lines)]
            }
            Op::Uidl(Some(n)) => match self.message(*n) {
                Message::Present(seq, _) => vec![reply(format!("+OK {seq} {}", id(seq)))],
                m => vec![refused(&m).unwrap()],
            },
            Op::User(_) | Op::Pass(_) | Op::Unknown | Op::Quit => {
                vec![reply("-ERR Unknown command")]
            }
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
        let mut session = Session::new(station::Id::parse("N7LEM").unwrap());
        let mut model = Model { stage: Stage::Authorization, sizes, deleted: Vec::new() };
        prop_assert_eq!(session.on_connect(), "+OK N7LEM noded POP3 server ready");
        for (op, proves) in &ops {
            let mut said = session.process_line(&line(op));
            if let Some(Response::FetchMailbox { call, .. }) = said.last() {
                let entries = model
                    .sizes
                    .iter()
                    .enumerate()
                    .map(|(i, &size)| MailboxEntry { seq: i + 1, msg_id: id(i + 1), size })
                    .collect();
                let maildrop = proves.then(|| (call.clone(), entries));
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
