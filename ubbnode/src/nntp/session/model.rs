// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use proptest::prelude::*;

use super::{ArticleParts, Response, Session};
use urf::types::{message, station};

#[derive(Debug, Clone)]
enum Op {
    ModeReader,
    AuthUser(&'static str),
    AuthPass(&'static str),
    Group(&'static str),
    ListGroup(Option<&'static str>),
    Article(ArticleParts, Option<usize>),
    Stat(Option<usize>),
    List,
    NewGroups,
    Xover(&'static str),
    Xhdr,
    Date,
    Post,
    Text(&'static str),
    Dot,
    Unknown,
    Quit,
}

const GROUPS: [&str; 5] = ["bbs.wx", "BBS.All", "alt.test", "bbs.", ""];
const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

fn op() -> impl Strategy<Value = Op> {
    let group = proptest::sample::select(GROUPS.to_vec());
    let number = proptest::option::of(0usize..6);
    let parts =
        prop_oneof![Just(ArticleParts::Full), Just(ArticleParts::Head), Just(ArticleParts::Body)];
    prop_oneof![
        Just(Op::ModeReader),
        proptest::sample::select(vec!["n0abc", "NOT!"]).prop_map(Op::AuthUser),
        proptest::sample::select(vec!["secret", ""]).prop_map(Op::AuthPass),
        group.clone().prop_map(Op::Group),
        proptest::option::of(group).prop_map(Op::ListGroup),
        (parts, number.clone()).prop_map(|(p, n)| Op::Article(p, n)),
        number.prop_map(Op::Stat),
        Just(Op::List),
        Just(Op::NewGroups),
        proptest::sample::select(vec!["", "1-3", "2-", "4"]).prop_map(Op::Xover),
        Just(Op::Xhdr),
        Just(Op::Date),
        Just(Op::Post),
        proptest::sample::select(vec!["Newsgroups: bbs.wx", "Subject: hi", "", "text", "..dot"])
            .prop_map(Op::Text),
        Just(Op::Dot),
        Just(Op::Unknown),
        Just(Op::Quit),
    ]
}

fn line(op: &Op) -> String {
    let some = |n: &Option<usize>| n.map(|n| format!(" {n}")).unwrap_or_default();
    match op {
        Op::ModeReader => "mode reader".into(),
        Op::AuthUser(call) => format!("AUTHINFO USER {call}"),
        Op::AuthPass(password) => format!("AUTHINFO PASS {password}"),
        Op::Group(group) => format!("GROUP {group}"),
        Op::ListGroup(group) => format!("LISTGROUP {}", group.unwrap_or_default()),
        Op::Article(ArticleParts::Full, n) => format!("ARTICLE{}", some(n)),
        Op::Article(ArticleParts::Head, n) => format!("HEAD{}", some(n)),
        Op::Article(ArticleParts::Body, n) => format!("body{}", some(n)),
        Op::Stat(n) => format!("STAT{}", some(n)),
        Op::List => "LIST".into(),
        Op::NewGroups => "NEWGROUPS 240101 000000".into(),
        Op::Xover(range) => format!("XOVER {range}"),
        Op::Xhdr => "XHDR Subject 1-3".into(),
        Op::Date => "DATE".into(),
        Op::Post => "POST".into(),
        Op::Text(text) => (*text).into(),
        Op::Dot => ".".into(),
        Op::Unknown => "XYZZY".into(),
        Op::Quit => "QUIT".into(),
    }
}

fn reply(text: impl Into<String>) -> Response {
    Response::Reply(text.into())
}

#[derive(Default)]
struct Model {
    login: Option<station::Callsign>,
    pending: Option<station::Callsign>,
    post: Option<Vec<String>>,
    group: Option<message::Recipient>,
    articles: Vec<message::Id>,
    current: Option<usize>,
    counts: [usize; 2],
}

impl Model {
    fn ids(&self, group: &message::Recipient) -> Vec<message::Id> {
        let count = if group == "WX" { self.counts[0] } else { self.counts[1] };
        (0..count).map(|i| message::Id(u32::try_from(40 + 3 * i).unwrap())).collect()
    }

    fn select(&mut self, name: &str) -> Vec<Response> {
        let Some(category) = name
            .to_ascii_lowercase()
            .strip_prefix("bbs.")
            .and_then(|c| (!c.is_empty()).then(|| message::Recipient::from(c)))
        else {
            return vec![reply("411 No such newsgroup")];
        };
        self.fetched(category)
    }

    fn fetched(&mut self, category: message::Recipient) -> Vec<Response> {
        self.articles = self.ids(&category);
        self.current = (!self.articles.is_empty()).then_some(1);
        self.group = Some(category.clone());
        vec![Response::FetchGroup(category)]
    }

    fn article(&mut self, n: Option<usize>) -> Result<(usize, message::Id), Response> {
        if self.group.is_none() {
            return Err(reply("412 No newsgroup selected"));
        }
        let Some((num, id)) = n
            .or(self.current)
            .and_then(|num| Some((num, *self.articles.get(num.checked_sub(1)?)?)))
        else {
            return Err(reply("423 No such article number"));
        };
        self.current = Some(num);
        Ok((num, id))
    }

    fn step(&mut self, op: &Op, proves: bool) -> Vec<Response> {
        if let Some(mut lines) = self.post.take() {
            if matches!(op, Op::Dot) {
                let operator = self.login.clone().expect("a post is made logged in");
                return Session::finish_post(&operator, &lines);
            }
            let text = line(op);
            lines.push(if text.starts_with("..") { text[1..].to_owned() } else { text });
            self.post = Some(lines);
            return Vec::new();
        }
        match op {
            Op::ModeReader => vec![reply("200 N7LEM reader mode")],
            Op::AuthUser(call) => match station::Callsign::new(call) {
                Ok(user) => {
                    self.pending = Some(user);
                    vec![reply("381 Password required")]
                }
                Err(_) => vec![reply(format!("501 {call} is not a callsign"))],
            },
            Op::AuthPass(password) => match self.pending.take() {
                None => vec![reply("482 Authentication commands issued out of sequence")],
                Some(call) => {
                    let verify =
                        Response::VerifyAuth { call: call.clone(), password: (*password).into() };
                    if proves {
                        self.login = Some(call);
                        vec![verify, reply("281 Authentication accepted")]
                    } else {
                        vec![verify, reply("481 Authentication rejected")]
                    }
                }
            },
            Op::Group("") => vec![reply("501 Group name required")],
            Op::Group(name) | Op::ListGroup(Some(name)) if !name.is_empty() => self.select(name),
            Op::Group(_) | Op::ListGroup(_) => match self.group.clone() {
                Some(group) => self.fetched(group),
                None => vec![reply("412 No newsgroup selected")],
            },
            Op::Article(parts, n) => match self.article(*n) {
                Ok((article_num, msg_id)) => {
                    vec![Response::FetchArticle { msg_id, parts: parts.clone(), article_num }]
                }
                Err(refused) => vec![refused],
            },
            Op::Stat(n) => match self.article(*n) {
                Ok((num, id)) => vec![reply(format!("223 {num} <{id}@n7lem> article exists"))],
                Err(refused) => vec![refused],
            },
            Op::List | Op::NewGroups => vec![Response::ListActive],
            Op::Xover(range) => match &self.group {
                None => vec![reply("412 No newsgroup selected")],
                Some(category) => {
                    let (low, high) = match *range {
                        "" => (0, usize::MAX),
                        "1-3" => (1, 3),
                        "2-" => (2, usize::MAX),
                        _ => (4, 4),
                    };
                    vec![Response::FetchXover { category: category.clone(), low, high }]
                }
            },
            Op::Xhdr => match &self.group {
                None => vec![reply("412 No newsgroup selected")],
                Some(_) => {
                    vec![reply("221 Header follows for Subject"), Response::MultiLine(Vec::new())]
                }
            },
            Op::Date => vec![reply("111 20231114221320")],
            Op::Post => match &self.login {
                None => vec![reply("480 Authentication required")],
                Some(_) => {
                    self.post = Some(Vec::new());
                    vec![reply("340 Send article to be posted")]
                }
            },
            Op::Quit => vec![reply("205 Goodbye"), Response::Close],
            Op::Text(_) | Op::Dot | Op::Unknown => vec![reply("500 Unknown command")],
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn an_nntp_session_answers_every_line_as_its_model_does(
        counts in [0usize..5, 0usize..5],
        ops in proptest::collection::vec((op(), any::<bool>()), 0..60),
    ) {
        let mut session = Session::new(station::Id::parse("N7LEM").unwrap());
        let mut model = Model { counts, ..Model::default() };
        for (op, proves) in &ops {
            let mut said = session.process_line(&line(op), NOW);
            match said.last() {
                Some(Response::VerifyAuth { call, .. }) => {
                    let call = call.clone();
                    said.extend(session.confirm_auth(proves.then_some(&call)));
                }
                Some(Response::FetchGroup(group)) => session.set_article_ids(model.ids(group)),
                _ => {}
            }
            prop_assert_eq!(&said, &model.step(op, *proves), "after {:?}", op);
            prop_assert_eq!(session.current_group(), model.group.as_ref());
            if said.contains(&Response::Close) {
                break;
            }
        }
    }
}
