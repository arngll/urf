// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use proptest::prelude::*;

use super::{Article, ArticleParts, Group, GroupList, Listing, Response, Session, Wildmat};
use urf::station;
use urf_mail::message;
use urf_mail::message::testing::recipient;

#[derive(Debug, Clone)]
enum Op {
    AuthUser(&'static str),
    AuthPass(&'static str),
    Group(&'static str),
    ListGroup(Option<&'static str>),
    Article(ArticleParts, Option<u32>),
    Stat(Option<u32>),
    Over(&'static str),
    Xover(&'static str),
    Text(&'static str),
    Fixed(Fixed),
}

#[derive(Debug, Clone, Copy, strum::IntoStaticStr)]
enum Fixed {
    #[strum(serialize = "mode reader")]
    ModeReader,
    #[strum(serialize = "LIST")]
    List,
    #[strum(serialize = "NEWGROUPS 240101 000000")]
    NewGroups,
    #[strum(serialize = "XHDR Subject 1-3")]
    Xhdr,
    #[strum(serialize = "NEXT")]
    Next,
    #[strum(serialize = "LAST")]
    Last,
    #[strum(serialize = "DATE")]
    Date,
    #[strum(serialize = "POST")]
    Post,
    #[strum(serialize = ".")]
    Dot,
    #[strum(serialize = "XYZZY")]
    Unknown,
    #[strum(serialize = "QUIT")]
    Quit,
}

const GROUPS: [&str; 6] = ["bbs.wx", "BBS.All", "alt.test", "bbs.wx.ne", "bbs.", ""];
const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

fn op() -> impl Strategy<Value = Op> {
    let group = proptest::sample::select(GROUPS.to_vec());
    let number = proptest::option::of(proptest::sample::select(vec![0u32, 1, 40, 43, 46, 52]));
    let range = proptest::sample::select(vec!["", "1-42", "43-", "46"]);
    let parts =
        prop_oneof![Just(ArticleParts::Full), Just(ArticleParts::Head), Just(ArticleParts::Body)];
    prop_oneof![
        Just(Op::Fixed(Fixed::ModeReader)),
        proptest::sample::select(vec!["n0abc", "NOT!"]).prop_map(Op::AuthUser),
        proptest::sample::select(vec!["secret", ""]).prop_map(Op::AuthPass),
        group.clone().prop_map(Op::Group),
        proptest::option::of(group).prop_map(Op::ListGroup),
        (parts, number.clone()).prop_map(|(p, n)| Op::Article(p, n)),
        number.prop_map(Op::Stat),
        Just(Op::Fixed(Fixed::List)),
        Just(Op::Fixed(Fixed::NewGroups)),
        range.clone().prop_map(Op::Over),
        range.prop_map(Op::Xover),
        Just(Op::Fixed(Fixed::Xhdr)),
        Just(Op::Fixed(Fixed::Next)),
        Just(Op::Fixed(Fixed::Last)),
        Just(Op::Fixed(Fixed::Date)),
        Just(Op::Fixed(Fixed::Post)),
        proptest::sample::select(vec!["Newsgroups: bbs.wx", "Subject: hi", "", "text", "..dot"])
            .prop_map(Op::Text),
        Just(Op::Fixed(Fixed::Dot)),
        Just(Op::Fixed(Fixed::Unknown)),
        Just(Op::Fixed(Fixed::Quit)),
    ]
}

fn line(op: &Op) -> String {
    let some = |n: &Option<u32>| n.map(|n| format!(" {n}")).unwrap_or_default();
    match op {
        Op::AuthUser(call) => format!("AUTHINFO USER {call}"),
        Op::AuthPass(password) => format!("AUTHINFO PASS {password}"),
        Op::Group(group) => format!("GROUP {group}"),
        Op::ListGroup(group) => format!("LISTGROUP {}", group.unwrap_or_default()),
        Op::Article(parts, n) => format!("{}{}", verb(parts), some(n)),
        Op::Stat(n) => format!("STAT{}", some(n)),
        Op::Over(range) => format!("OVER {range}"),
        Op::Xover(range) => format!("XOVER {range}"),
        Op::Text(text) => (*text).into(),
        Op::Fixed(fixed) => <&str>::from(fixed).into(),
    }
}

fn verb(parts: &ArticleParts) -> &'static str {
    match parts {
        ArticleParts::Full => "ARTICLE",
        ArticleParts::Head => "HEAD",
        ArticleParts::Body => "body",
        ArticleParts::Status => "STAT",
    }
}

fn reply(text: impl Into<String>) -> Response {
    Response::Reply(text.into())
}

#[derive(Default)]
struct Model {
    login: Option<station::Callsign>,
    pending: Option<station::Callsign>,
    post: Option<Vec<Vec<u8>>>,
    group: Option<Group>,
    articles: Vec<Article>,
    current: Option<Article>,
    counts: [usize; 2],
}

impl Model {
    fn stored(&self, group: &Group) -> Vec<Article> {
        let count = if group.category == "WX" { self.counts[0] } else { self.counts[1] };
        (0..count)
            .map(|i| {
                let number = u32::try_from(40 + 3 * i).unwrap();
                Article {
                    number: message::Number::new(number).unwrap(),
                    id: message::Id(1000 + number),
                }
            })
            .collect()
    }

    fn select(name: &str) -> Result<Group, Response> {
        let name = name.to_ascii_lowercase();
        match name.strip_prefix("bbs.") {
            Some(category) if !category.is_empty() && !category.contains('.') => {
                Ok(Group { category: recipient(category), name })
            }
            _ => Err(reply("411 No such newsgroup")),
        }
    }

    fn fetched(&mut self, group: &Group) {
        self.articles = self.stored(group);
        self.current = self.articles.first().copied();
        self.group = Some(group.clone());
    }

    fn article(&mut self, n: Option<u32>) -> Result<Article, Response> {
        if self.group.is_none() {
            return Err(reply("412 No newsgroup selected"));
        }
        let Some(n) = n else {
            return self.current.ok_or_else(|| reply("420 No current article selected"));
        };
        let Some(article) = self.articles.iter().copied().find(|a| a.number.get() == n) else {
            return Err(reply("423 No such article number"));
        };
        self.current = Some(article);
        Ok(article)
    }

    fn step(&mut self, op: &Op, proves: bool) -> Vec<Response> {
        match self.post.take() {
            Some(lines) => self.posting(lines, op),
            None => self.command(op, proves),
        }
    }

    fn posting(&mut self, mut lines: Vec<Vec<u8>>, op: &Op) -> Vec<Response> {
        if matches!(op, Op::Fixed(Fixed::Dot)) {
            let operator = self.login.expect("a post is made logged in");
            return Session::finish_post(&operator, &lines.join(&b"\r\n"[..]));
        }
        let text = line(op);
        let text = if text.starts_with("..") { text[1..].to_owned() } else { text };
        lines.push(text.into_bytes());
        self.post = Some(lines);
        Vec::new()
    }

    fn command(&mut self, op: &Op, proves: bool) -> Vec<Response> {
        match op {
            Op::AuthUser(call) => self.auth_user(call),
            Op::AuthPass(password) => self.auth_pass(password, proves),
            Op::Group(name) => self.group(name),
            Op::ListGroup(name) => self.list_group(*name),
            Op::Article(parts, n) => self.fetch_article(parts, *n),
            Op::Stat(n) => self.stat(*n),
            Op::Over(range) => self.overview(range, Listing::Over),
            Op::Xover(range) => self.overview(range, Listing::Xover),
            Op::Text(_) => vec![reply("500 Unknown command")],
            Op::Fixed(fixed) => self.fixed(*fixed),
        }
    }

    fn fixed(&mut self, fixed: Fixed) -> Vec<Response> {
        match fixed {
            Fixed::ModeReader => vec![reply("200 N7LEM reader mode")],
            Fixed::List => Self::every_group(GroupList::Active),
            Fixed::NewGroups => Self::every_group(GroupList::New),
            Fixed::Xhdr => self.range(1, 3, Listing::Xhdr("Subject".into())),
            Fixed::Next => self.next(),
            Fixed::Last => self.last(),
            Fixed::Date => vec![reply("111 20231114221320")],
            Fixed::Post => {
                if self.login.is_none() {
                    vec![reply("480 Authentication required")]
                } else {
                    self.post = Some(Vec::new());
                    vec![reply("340 Send article to be posted")]
                }
            }
            Fixed::Quit => vec![reply("205 Goodbye"), Response::Close],
            Fixed::Dot | Fixed::Unknown => vec![reply("500 Unknown command")],
        }
    }

    fn every_group(list: GroupList) -> Vec<Response> {
        vec![Response::ListGroups { list, wildmat: Wildmat::new("*") }]
    }

    fn next(&mut self) -> Vec<Response> {
        let current = match self.article(None) {
            Ok(current) => current,
            Err(refused) => return vec![refused],
        };
        match self.articles.iter().copied().find(|a| a.number > current.number) {
            Some(article) => self.stat(Some(article.number.get())),
            None => vec![reply("421 No next article in this group")],
        }
    }

    fn last(&mut self) -> Vec<Response> {
        let current = match self.article(None) {
            Ok(current) => current,
            Err(refused) => return vec![refused],
        };
        match self.articles.iter().copied().rfind(|a| a.number < current.number) {
            Some(article) => self.stat(Some(article.number.get())),
            None => vec![reply("422 No previous article in this group")],
        }
    }

    fn auth_user(&mut self, call: &str) -> Vec<Response> {
        match call.parse::<station::Callsign>() {
            Ok(user) => {
                self.pending = Some(user);
                vec![reply("381 Password required")]
            }
            Err(_) => vec![Response::RefuseLogin(format!("501 {call} is not a callsign"))],
        }
    }

    fn auth_pass(&mut self, password: &str, proves: bool) -> Vec<Response> {
        let Some(call) = self.pending.take() else {
            return vec![reply("482 Authentication commands issued out of sequence")];
        };
        let verify = Response::VerifyAuth { call, password: password.into() };
        if proves {
            self.login = Some(call);
            vec![verify, reply("281 Authentication accepted")]
        } else {
            vec![verify, reply("481 Authentication rejected")]
        }
    }

    fn group(&mut self, name: &str) -> Vec<Response> {
        if name.is_empty() {
            return vec![reply("501 Group name required")];
        }
        match Self::select(name) {
            Ok(group) => {
                self.fetched(&group);
                vec![Response::FetchGroup(group)]
            }
            Err(refused) => vec![refused],
        }
    }

    fn fetch_article(&mut self, parts: &ArticleParts, n: Option<u32>) -> Vec<Response> {
        match self.article(n) {
            Ok(Article { number, id }) => vec![Response::FetchArticle {
                msg_id: id,
                parts: parts.clone(),
                article_num: number.get(),
            }],
            Err(refused) => vec![refused],
        }
    }

    fn stat(&mut self, n: Option<u32>) -> Vec<Response> {
        match self.article(n) {
            Ok(Article { number, id }) => {
                vec![reply(format!("223 {number} <{id}@n7lem> article exists"))]
            }
            Err(refused) => vec![refused],
        }
    }

    fn list_group(&mut self, name: Option<&str>) -> Vec<Response> {
        let named = name.filter(|name| !name.is_empty());
        let group = match named {
            Some(name) => Self::select(name),
            None => self.group.clone().ok_or_else(|| reply("412 No newsgroup selected")),
        };
        match group {
            Ok(group) => {
                self.fetched(&group);
                self.range(0, u32::MAX, Listing::Numbers)
            }
            Err(refused) => vec![refused],
        }
    }

    fn range(&self, low: u32, high: u32, listing: Listing) -> Vec<Response> {
        let Some(group) = self.group.clone() else {
            return vec![reply("412 No newsgroup selected")];
        };
        vec![Response::FetchRange { group, low, high, listing }]
    }

    fn overview(&self, range: &str, listing: Listing) -> Vec<Response> {
        let (low, high) = match (range, self.current) {
            ("", Some(current)) => (current.number.get(), current.number.get()),
            ("", None) if self.group.is_some() => {
                return vec![reply("420 No current article selected")];
            }
            ("1-42", _) => (1, 42),
            ("43-", _) => (43, u32::MAX),
            _ => (46, 46),
        };
        self.range(low, high, listing)
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn an_nntp_session_answers_every_line_as_its_model_does(
        counts in [0usize..5, 0usize..5],
        ops in proptest::collection::vec((op(), any::<bool>()), 0..60),
    ) {
        let mut session = Session::new("N7LEM".parse::<station::Id>().unwrap());
        let mut model = Model { counts, ..Model::default() };
        for (op, proves) in &ops {
            let mut said = session.process_line(&line(op), NOW);
            match said.last() {
                Some(Response::VerifyAuth { call, .. }) => {
                    let call = *call;
                    said.push(reply(session.confirm_auth(proves.then_some(&call))));
                }
                Some(
                    Response::FetchGroup(group)
                    | Response::FetchRange { group, listing: Listing::Numbers, .. },
                ) => session.set_articles(model.stored(group)),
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
