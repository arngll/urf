// SPDX-License-Identifier: ISC

//! NNTP session state machine — pure logic, no I/O.
//!
//! Implements a minimal NNTP server (RFC 3977) for accessing BBS bulletins
//! as newsgroups.
//!
//! ## Supported commands
//!
//! GROUP, LISTGROUP, ARTICLE, HEAD, BODY, STAT, NEXT, LAST, LIST, OVER,
//! XOVER, HDR, XHDR, NEWNEWS, NEWGROUPS, DATE, POST, AUTHINFO USER/PASS,
//! CAPABILITIES, HELP, MODE READER, QUIT.

use bstr::BString;
use internet_utils::MOST_COPIES;
use internet_utils::wire::{IncomingMessage, TooLarge};
use jiff::Timestamp;

use urf_mail::message;

use urf::station;

use super::groups::Group;
use super::wildmat::Wildmat;

/// NNTP session states.
#[derive(Debug, PartialEq)]
pub(crate) enum State {
    /// Connected, not yet authenticated.
    Connected,
    /// Authenticated with a callsign.
    Authenticated { operator: station::Callsign },
}

/// Which parts of an article to fetch.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ArticleParts {
    /// Full article (HEAD + BODY).
    Full,
    /// Headers only.
    Head,
    /// Body only.
    Body,
    Status,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Listing {
    Numbers,
    Over,
    Xover,
    Hdr(String),
    Xhdr(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GroupList {
    Active,
    New,
    Descriptions,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Posting {
    pub categories: Vec<message::Recipient>,
    pub message_id: Option<String>,
    pub subject: message::Subject,
    pub body: BString,
    pub attachments: Vec<urf_mail::Attachment>,
    pub from: message::Sender,
}

/// Actions produced by the NNTP session for the caller to handle.
#[derive(Debug, PartialEq)]
pub(crate) enum Response {
    /// Send a reply line to the client.
    Reply(String),
    RefuseLogin(String),
    /// Verify credentials with the server wiring layer.
    VerifyAuth {
        call: station::Callsign,
        password: String,
    },
    /// Fetch a newsgroup (populate article list).
    FetchGroup(Group),
    /// Fetch an article (caller retrieves and formats).
    FetchArticle {
        msg_id: message::Id,
        parts: ArticleParts,
        article_num: u32,
    },
    FetchListing {
        msg_id: message::Id,
        listing: Listing,
    },
    /// Fetch the listing of the articles numbered `low..=high` in the
    /// selected group.  These are the group's own article numbers, as
    /// GROUP reported them, which are the messages' numbers in their area.
    FetchRange {
        group: Group,
        low: u32,
        high: u32,
        listing: Listing,
    },
    /// Post a bulletin message.
    PostMessage(Box<Posting>),
    ListGroups {
        list: GroupList,
        wildmat: Wildmat,
    },
    /// Fetch new articles since a date (NEWNEWS command).
    FetchNewNews {
        wildmat: Wildmat,
        since: Timestamp,
    },
    /// Close the connection.
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Article {
    pub number: message::Number,
    pub id: message::Id,
}

/// An NNTP session state machine.
pub(crate) struct Session {
    state: State,
    /// Node callsign (used in greeting).
    node_id: station::Id,
    /// Currently selected group.
    current_group: Option<Group>,
    /// Current article number within the group.
    current_article: Option<Article>,
    /// Articles of the current group (set by caller after FetchGroup).
    articles: Vec<Article>,
    /// Lines collected during POST.
    post: Option<(station::Callsign, IncomingMessage)>,
    /// Username from AUTHINFO USER (waiting for PASS).
    pending_user: Option<station::Callsign>,
}

pub(crate) const TOO_LARGE: &str = "441 Posting failed - article exceeds maximum size";

const COMMANDS: [&str; 22] = [
    "ARTICLE [number|<message-id>]",
    "AUTHINFO USER callsign, AUTHINFO PASS password",
    "BODY [number|<message-id>]",
    "CAPABILITIES",
    "DATE",
    "GROUP group",
    "HDR field [range|<message-id>]",
    "HEAD [number|<message-id>]",
    "HELP",
    "LAST",
    "LIST [ACTIVE|NEWSGROUPS [wildmat]|OVERVIEW.FMT|HEADERS]",
    "LISTGROUP [group [range]]",
    "MODE READER",
    "NEWGROUPS date time [GMT]",
    "NEWNEWS wildmat date time [GMT]",
    "NEXT",
    "OVER [range|<message-id>]",
    "POST",
    "QUIT",
    "STAT [number|<message-id>]",
    "XHDR field [range|<message-id>]",
    "XOVER [range]",
];

const CAPABILITIES: [&str; 7] = [
    "VERSION 2",
    "READER",
    "POST",
    "NEWNEWS",
    "HDR",
    "OVER MSGID",
    "LIST ACTIVE NEWSGROUPS OVERVIEW.FMT HEADERS",
];

const OVERVIEW_FIELDS: [&str; 7] =
    ["Subject:", "From:", "Date:", "Message-ID:", "References:", ":bytes", ":lines"];

fn multiline(status: &str, lines: &[&str]) -> Vec<Response> {
    std::iter::once(status)
        .chain(lines.iter().copied())
        .chain(std::iter::once("."))
        .map(|line| Response::Reply(line.to_owned()))
        .collect()
}

fn newsgroups<'a>(article: &'a mail_parser::Message<'_>) -> Option<&'a str> {
    article.headers().value("Newsgroups")?.as_text()
}

impl Session {
    pub(crate) fn new(node_id: station::Id) -> Self {
        Self {
            state: State::Connected,
            node_id,
            current_group: None,
            current_article: None,
            articles: Vec::new(),
            post: None,
            pending_user: None,
        }
    }

    /// Get the current state.
    #[cfg(test)]
    pub(crate) fn state(&self) -> &State {
        &self.state
    }

    /// The currently selected group.
    #[cfg(test)]
    pub(crate) fn current_group(&self) -> Option<&Group> {
        self.current_group.as_ref()
    }

    /// Set the articles of the current group (called after FetchGroup).
    pub(crate) fn set_articles(&mut self, articles: Vec<Article>) {
        self.current_article = articles.first().copied();
        self.articles = articles;
    }

    /// Called when a client connects. Returns the greeting.
    pub(crate) fn on_connect(&self) -> String {
        format!("200 {} ubb NNTP server ready (posting ok)", self.node_id)
    }

    /// Process one line of input from the client.
    pub(crate) fn process_line(
        &mut self,
        line: &(impl AsRef<[u8]> + ?Sized),
        now: Timestamp,
    ) -> Vec<Response> {
        let line = line.as_ref();
        if let Some((operator, mut article)) = self.post.take() {
            if line == b"." {
                return match article.finish() {
                    Ok(article) => Self::finish_post(&operator, &article),
                    Err(TooLarge) => vec![Response::Reply(TOO_LARGE.into())],
                };
            }
            article.push(line);
            self.post = Some((operator, article));
            return Vec::new();
        }

        let Ok(line) = str::from_utf8(line) else {
            return vec![Response::Reply("501 Syntax error: a command is ASCII".into())];
        };
        let (cmd, rest) = internet_utils::serve::command_and_args(line);
        let (arg1, arg2) = rest.split_once(' ').unwrap_or((rest, ""));

        self.session_command(&cmd, arg1, arg2, now)
            .or_else(|| self.article_command(&cmd, arg1, arg2))
            .or_else(|| self.group_command(&cmd, rest, now))
            .unwrap_or_else(|| vec![Response::Reply("500 Unknown command".into())])
    }

    fn session_command(
        &mut self,
        cmd: &str,
        arg1: &str,
        arg2: &str,
        now: Timestamp,
    ) -> Option<Vec<Response>> {
        match cmd {
            "CAPABILITIES" => Some(self.capabilities()),
            "MODE" => Some(self.handle_mode(arg1)),
            "AUTHINFO" => Some(self.handle_authinfo(arg1, arg2)),
            "HELP" => Some(multiline("100 Help text follows", &COMMANDS)),
            "DATE" => {
                let timestamp = format_nntp_date(now);
                Some(vec![Response::Reply(format!("111 {timestamp}"))])
            }
            "POST" => Some(self.handle_post()),
            "QUIT" => Some(vec![Response::Reply("205 Goodbye".into()), Response::Close]),
            _ => None,
        }
    }

    fn article_command(&mut self, cmd: &str, arg1: &str, arg2: &str) -> Option<Vec<Response>> {
        match cmd {
            "ARTICLE" => Some(self.handle_article(arg1, ArticleParts::Full)),
            "HEAD" => Some(self.handle_article(arg1, ArticleParts::Head)),
            "BODY" => Some(self.handle_article(arg1, ArticleParts::Body)),
            "STAT" => Some(self.handle_stat(arg1)),
            "OVER" => Some(self.handle_listing(arg1, Listing::Over)),
            "XOVER" => Some(self.handle_xover(arg1)),
            "HDR" => Some(self.handle_field(arg1, arg2, Listing::Hdr)),
            "XHDR" => Some(self.handle_field(arg1, arg2, Listing::Xhdr)),
            _ => None,
        }
    }

    fn group_command(&mut self, cmd: &str, rest: &str, now: Timestamp) -> Option<Vec<Response>> {
        let (arg1, arg2) = rest.split_once(' ').unwrap_or((rest, ""));
        match cmd {
            "GROUP" => Some(self.handle_group(arg1)),
            "LISTGROUP" => Some(self.handle_listgroup(arg1, arg2)),
            "NEXT" => Some(self.handle_next()),
            "LAST" => Some(self.handle_last()),
            "LIST" => Some(Self::handle_list(arg1, arg2)),
            "NEWNEWS" => Some(Self::handle_newnews(rest, now)),
            "NEWGROUPS" => Some(Self::handle_newgroups(rest, now)),
            _ => None,
        }
    }

    fn capabilities(&self) -> Vec<Response> {
        let mut lines = CAPABILITIES.to_vec();
        if self.state == State::Connected {
            lines.push("AUTHINFO USER");
        }
        multiline("101 Capability list:", &lines)
    }

    fn handle_mode(&self, mode: &str) -> Vec<Response> {
        if mode.eq_ignore_ascii_case("READER") {
            vec![Response::Reply(format!("200 {} reader mode", self.node_id))]
        } else {
            vec![Response::Reply("501 Unknown MODE".into())]
        }
    }

    fn handle_authinfo(&mut self, subcmd: &str, value: &str) -> Vec<Response> {
        let subcmd_upper = subcmd.to_ascii_uppercase();
        match subcmd_upper.as_str() {
            "USER" => {
                let Ok(call) = value.parse::<station::Callsign>() else {
                    return vec![Response::RefuseLogin(format!("501 {value} is not a callsign"))];
                };
                self.pending_user = Some(call);
                vec![Response::Reply("381 Password required".into())]
            }
            "PASS" => {
                let Some(call) = self.pending_user.take() else {
                    return vec![Response::Reply(
                        "482 Authentication commands issued out of sequence".into(),
                    )];
                };
                // Return VerifyAuth for the server wiring to check credentials.
                // The caller must then call confirm_auth() with the result.
                vec![Response::VerifyAuth { call, password: value.to_string() }]
            }
            _ => vec![Response::Reply("501 Unknown AUTHINFO command".into())],
        }
    }

    /// Confirm or reject authentication after VerifyAuth.
    pub(crate) fn confirm_auth(&mut self, proved: Option<&station::Callsign>) -> &'static str {
        match proved {
            Some(operator) => {
                self.state = State::Authenticated { operator: *operator };
                "281 Authentication accepted"
            }
            None => "481 Authentication rejected",
        }
    }

    fn handle_group(&mut self, group_name: &str) -> Vec<Response> {
        if group_name.is_empty() {
            return vec![Response::Reply("501 Group name required".into())];
        }
        match self.select_group(group_name) {
            Ok(group) => vec![Response::FetchGroup(group)],
            Err(refused) => vec![refused],
        }
    }

    fn handle_list(keyword: &str, wildmat: &str) -> Vec<Response> {
        let wildmat = if wildmat.is_empty() { Wildmat::any() } else { Wildmat::new(wildmat) };
        match keyword.to_ascii_uppercase().as_str() {
            "" | "ACTIVE" => vec![Response::ListGroups { list: GroupList::Active, wildmat }],
            "NEWSGROUPS" => vec![Response::ListGroups { list: GroupList::Descriptions, wildmat }],
            "OVERVIEW.FMT" => {
                multiline("215 Order of fields in overview database", &OVERVIEW_FIELDS)
            }
            "HEADERS" => {
                multiline("215 Headers and metadata items supported", &[":", ":bytes", ":lines"])
            }
            _ => vec![Response::Reply("503 Data item not stored".into())],
        }
    }

    fn current_article(&self) -> Result<Article, Response> {
        self.current_article
            .ok_or_else(|| Response::Reply("420 No current article selected".into()))
    }

    fn article(&mut self, arg: &str) -> Result<Article, Response> {
        if self.current_group.is_none() {
            return Err(Response::Reply("412 No newsgroup selected".into()));
        }
        if arg.is_empty() {
            return self.current_article();
        }
        let named = arg.parse().ok().and_then(|number: message::Number| {
            self.articles.iter().find(|article| article.number == number).copied()
        });
        let Some(article) = named else {
            return Err(Response::Reply("423 No such article number".into()));
        };
        self.current_article = Some(article);
        Ok(article)
    }

    fn by_message_id(&self, arg: &str) -> Result<message::Id, Response> {
        internet_utils::rfc822::parse_message_id(arg, &self.node_id)
            .ok_or_else(|| Response::Reply("430 No such article".into()))
    }

    fn handle_article(&mut self, arg: &str, parts: ArticleParts) -> Vec<Response> {
        let named = if arg.starts_with('<') {
            self.by_message_id(arg).map(|id| (id, 0))
        } else {
            self.article(arg).map(|article| (article.id, article.number.get()))
        };
        match named {
            Ok((msg_id, article_num)) => {
                vec![Response::FetchArticle { msg_id, parts, article_num }]
            }
            Err(refused) => vec![refused],
        }
    }

    fn handle_stat(&mut self, arg: &str) -> Vec<Response> {
        if arg.starts_with('<') {
            return self.handle_article(arg, ArticleParts::Status);
        }
        match self.article(arg) {
            Ok(article) => vec![self.exists(article)],
            Err(refused) => vec![refused],
        }
    }

    fn exists(&self, article: Article) -> Response {
        Response::Reply(format!(
            "223 {} {} article exists",
            article.number,
            internet_utils::rfc822::message_id(article.id, &self.node_id),
        ))
    }

    fn handle_next(&mut self) -> Vec<Response> {
        let index = match self.current_index() {
            Ok(index) => index,
            Err(refused) => return vec![refused],
        };
        self.move_to(index.checked_add(1), "421 No next article in this group")
    }

    fn handle_last(&mut self) -> Vec<Response> {
        let index = match self.current_index() {
            Ok(index) => index,
            Err(refused) => return vec![refused],
        };
        self.move_to(index.checked_sub(1), "422 No previous article in this group")
    }

    fn current_index(&mut self) -> Result<usize, Response> {
        let current = self.article("")?;
        Ok(self.articles.partition_point(|article| article.number < current.number))
    }

    fn move_to(&mut self, index: Option<usize>, refusal: &str) -> Vec<Response> {
        let Some(article) = index.and_then(|index| self.articles.get(index)).copied() else {
            return vec![Response::Reply(refusal.to_owned())];
        };
        self.current_article = Some(article);
        vec![self.exists(article)]
    }

    fn list_range(&self, range: &str, listing: Listing) -> Result<Response, Response> {
        let Some(group) = self.current_group.clone() else {
            return Err(Response::Reply("412 No newsgroup selected".into()));
        };
        let (low, high) = if range.is_empty() {
            let current = self.current_article()?.number.get();
            (current, current)
        } else {
            parse_range(range)?
        };
        Ok(Response::FetchRange { group, low, high, listing })
    }

    fn handle_xover(&self, range: &str) -> Vec<Response> {
        vec![self.list_range(range, Listing::Xover).unwrap_or_else(|refused| refused)]
    }

    fn handle_post(&mut self) -> Vec<Response> {
        let State::Authenticated { operator } = &self.state else {
            return vec![Response::Reply("480 Authentication required".into())];
        };
        self.post = Some((*operator, IncomingMessage::new(messagesd_client::LARGEST)));
        vec![Response::Reply("340 Send article to be posted".into())]
    }

    fn handle_listgroup(&mut self, group_arg: &str, range: &str) -> Vec<Response> {
        vec![self.list_numbers(group_arg, range).unwrap_or_else(|refused| refused)]
    }

    fn list_numbers(&mut self, group_arg: &str, range: &str) -> Result<Response, Response> {
        let (low, high) = if range.is_empty() { (0, u32::MAX) } else { parse_range(range)? };
        let group = if group_arg.is_empty() {
            self.current_group
                .clone()
                .ok_or_else(|| Response::Reply("412 No newsgroup selected".into()))?
        } else {
            self.select_group(group_arg)?
        };
        Ok(Response::FetchRange { group, low, high, listing: Listing::Numbers })
    }

    fn select_group(&mut self, name: &str) -> Result<Group, Response> {
        let Some(group) = Group::named(name) else {
            return Err(Response::Reply("411 No such newsgroup".into()));
        };
        self.current_group = Some(group.clone());
        self.current_article = None;
        self.articles.clear();
        Ok(group)
    }

    fn handle_field(
        &self,
        header: &str,
        which: &str,
        listing: impl Fn(String) -> Listing,
    ) -> Vec<Response> {
        if header.is_empty() {
            return vec![Response::Reply("501 Header name required".into())];
        }
        self.handle_listing(which, listing(header.to_owned()))
    }

    fn handle_listing(&self, which: &str, listing: Listing) -> Vec<Response> {
        let asked = if which.starts_with('<') {
            self.by_message_id(which).map(|msg_id| Response::FetchListing { msg_id, listing })
        } else {
            self.list_range(which, listing)
        };
        vec![asked.unwrap_or_else(|refused| refused)]
    }

    fn finish_post(operator: &station::Callsign, raw: &[u8]) -> Vec<Response> {
        let article = mail_parser::MessageParser::default().parse(raw);
        let categories: Vec<_> = article
            .as_ref()
            .and_then(newsgroups)
            .unwrap_or_default()
            .split(',')
            .filter_map(|name| Group::named(name.trim()))
            .map(|group| group.category)
            .collect();
        if categories.is_empty() {
            return vec![Response::Reply(
                "441 Posting failed - no newsgroup of this BBS is named".into(),
            )];
        }
        if categories.len() > MOST_COPIES {
            return vec![Response::Reply(format!(
                "441 Posting failed - more than {MOST_COPIES} newsgroups of this BBS are named"
            ))];
        }
        let internet_utils::rfc822::Content { message_id, subject, body, attachments } =
            article.as_ref().map_or_else(
                || internet_utils::rfc822::Content::unparsed(raw),
                internet_utils::rfc822::Content::of,
            );

        vec![Response::PostMessage(Box::new(Posting {
            categories,
            message_id,
            subject,
            body,
            attachments,
            from: operator.into(),
        }))]
    }

    /// NEWNEWS wildmat date time — list article IDs newer than date/time.
    fn handle_newnews(args: &str, now: Timestamp) -> Vec<Response> {
        let (wildmat, date_time) = args.split_once(' ').unwrap_or((args, ""));
        let Some(since) = parse_date_and_time(date_time, now) else {
            return vec![Response::Reply("501 Syntax: NEWNEWS wildmat date time".into())];
        };
        vec![Response::FetchNewNews { wildmat: Wildmat::new(wildmat), since }]
    }

    fn handle_newgroups(args: &str, now: Timestamp) -> Vec<Response> {
        if parse_date_and_time(args, now).is_none() {
            return vec![Response::Reply("501 Syntax: NEWGROUPS date time".into())];
        }
        // Always return the full list — groups are created dynamically from
        // message categories, so date filtering isn't applicable.
        vec![Response::ListGroups { list: GroupList::New, wildmat: Wildmat::any() }]
    }
}

fn parse_range(range: &str) -> Result<(u32, u32), Response> {
    // Parse range: "1-10" or "1-" or just "1"
    let (low, high) = range.split_once('-').unwrap_or((range, range));
    let high = if high.is_empty() { Ok(u32::MAX) } else { high.parse() };
    match (low.parse(), high) {
        (Ok(low), Ok(high)) => Ok((low, high)),
        _ => Err(Response::Reply("501 Syntax: a range is number, number- or number-number".into())),
    }
}

fn parse_date_and_time(text: &str, now: Timestamp) -> Option<Timestamp> {
    let mut words = text.split_whitespace();
    parse_nntp_datetime(words.next()?, words.next()?, now)
}

/// Convert a timestamp to NNTP DATE format: YYYYMMDDHHMMSS.
fn format_nntp_date(at: Timestamp) -> String {
    urf::time::utc(at, "%Y%m%d%H%M%S")
}

/// Parse NNTP date/time arguments into a [`Timestamp`].
///
/// Handles both YYMMDD HHMMSS and YYYYMMDD HHMMSS formats (RFC 3977).
/// The `date_str` is "YYMMDD" or "YYYYMMDD" and `time_str` is "HHMMSS".
fn parse_nntp_datetime(date_str: &str, time_str: &str, now: Timestamp) -> Option<Timestamp> {
    let date = match date_str.len() {
        8 => date_str.to_owned(),
        6 => {
            let this_year = now.to_zoned_datetime(jiff::tz::TimeZone::UTC).year();
            let yy = date_str.get(..2)?.parse::<i16>().ok()?;
            let century = this_year / 100 * 100;
            let year = if yy <= this_year % 100 { century + yy } else { century - 100 + yy };
            format!("{year:04}{}", date_str.get(2..)?)
        }
        _ => return None,
    };
    if time_str.len() != 6 {
        return None;
    }
    let at = jiff::civil::DateTime::strptime("%Y%m%d%H%M%S", format!("{date}{time_str}")).ok()?;
    Some(at.to_zoned_datetime(jiff::tz::TimeZone::UTC).ok()?.timestamp())
}

#[cfg(test)]
mod model;

#[cfg(test)]
mod tests {
    use super::*;
    use urf::station::testing::who;
    use urf_mail::message::testing::{recipient, sender};

    fn reply(text: &str) -> Vec<Response> {
        vec![Response::Reply(text.to_owned())]
    }

    fn group(category: &str) -> Group {
        Group::of(&recipient(category)).unwrap()
    }

    fn fetch_range(category: &str, low: u32, high: u32, listing: Listing) -> Vec<Response> {
        vec![Response::FetchRange { group: group(category), low, high, listing }]
    }

    const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

    fn make_session() -> Session {
        let s = Session::new("N7LEM".parse::<station::Id>().unwrap());
        s.on_connect();
        s
    }

    fn make_auth_session() -> Session {
        let mut s = make_session();
        assert_eq!(s.process_line("AUTHINFO USER sysop", NOW), reply("381 Password required"));
        assert_eq!(
            s.process_line("AUTHINFO PASS secret", NOW),
            vec![Response::VerifyAuth { call: who("SYSOP"), password: "secret".into() }]
        );
        assert_eq!(s.confirm_auth(Some(&who("SYSOP"))), "281 Authentication accepted");
        s
    }

    fn make_group_session() -> Session {
        let mut s = make_session();
        assert_eq!(s.process_line("GROUP bbs.wx", NOW), vec![Response::FetchGroup(group("WX"))]);
        s.set_articles(vec![article(1, 10), article(4, 20), article(5, 30)]);
        s
    }

    fn article(number: u32, id: u32) -> Article {
        Article { number: message::Number::new(number).unwrap(), id: message::Id(id) }
    }

    #[test]
    fn the_greeting_names_the_node_and_mode_reader_answers_200() {
        let mut session = Session::new("N7LEM".parse::<station::Id>().unwrap());
        assert_eq!(session.on_connect(), "200 N7LEM ubb NNTP server ready (posting ok)");
        assert_eq!(session.process_line("MODE READER", NOW), reply("200 N7LEM reader mode"));
        assert_eq!(session.process_line("MODE STREAM", NOW), reply("501 Unknown MODE"));
    }

    #[test]
    fn a_group_outside_the_bbs_hierarchy_is_no_such_newsgroup() {
        let mut session = make_session();
        for command in
            ["GROUP alt.test", "LISTGROUP alt.test", "GROUP bbs.", "GROUP bbs.n7lem.sent"]
        {
            assert_eq!(
                session.process_line(command, NOW),
                reply("411 No such newsgroup"),
                "{command}"
            );
            assert_eq!(session.process_line("XOVER 1-10", NOW), reply("412 No newsgroup selected"));
        }
    }

    #[test]
    fn group_selects_a_group_by_its_lowercased_name() {
        let mut session = make_session();
        assert_eq!(
            session.process_line("GROUP BBS.WX", NOW),
            vec![Response::FetchGroup(group("WX"))]
        );
        assert_eq!(session.current_group(), Some(&group("WX")));
        assert_eq!(session.process_line("GROUP", NOW), reply("501 Group name required"));
    }

    #[test]
    fn an_article_is_named_by_its_number_in_the_group() {
        let mut session = make_group_session();
        for (command, number, id, parts) in [
            ("ARTICLE 4", 4, 20, ArticleParts::Full),
            ("HEAD 1", 1, 10, ArticleParts::Head),
            ("BODY 5", 5, 30, ArticleParts::Body),
        ] {
            assert_eq!(
                session.process_line(command, NOW),
                vec![Response::FetchArticle {
                    msg_id: message::Id(id),
                    parts,
                    article_num: number
                }],
                "{command}"
            );
        }
        for command in ["ARTICLE 2", "ARTICLE 0", "ARTICLE 20"] {
            assert_eq!(session.process_line(command, NOW), reply("423 No such article number"));
        }
    }

    #[test]
    fn an_article_is_named_by_its_message_id_with_no_group_selected() {
        let mut session = make_session();
        for (command, parts) in [
            ("ARTICLE <20@n7lem>", ArticleParts::Full),
            ("HEAD <20@n7lem>", ArticleParts::Head),
            ("BODY <20@n7lem>", ArticleParts::Body),
            ("STAT <20@n7lem>", ArticleParts::Status),
        ] {
            assert_eq!(
                session.process_line(command, NOW),
                vec![Response::FetchArticle { msg_id: message::Id(20), parts, article_num: 0 }],
                "{command}"
            );
        }
        for command in ["STAT <20@elsewhere>", "STAT <+20@n7lem>", "STAT <>", "HEAD <20@n7lem"] {
            assert_eq!(session.process_line(command, NOW), reply("430 No such article"));
        }
    }

    #[test]
    fn an_article_named_by_its_message_id_does_not_become_the_current_one() {
        let mut session = make_group_session();
        session.process_line("ARTICLE <30@n7lem>", NOW);
        assert_eq!(session.process_line("STAT", NOW), reply("223 1 <10@n7lem> article exists"));
    }

    #[test]
    fn an_empty_group_has_no_current_article() {
        let mut session = make_session();
        session.process_line("GROUP bbs.empty", NOW);
        session.set_articles(Vec::new());
        for command in ["ARTICLE", "STAT", "XOVER", "XHDR subject"] {
            assert_eq!(
                session.process_line(command, NOW),
                reply("420 No current article selected"),
                "{command}"
            );
        }
    }

    #[test]
    fn without_a_group_there_is_no_article_to_name() {
        let mut session = make_session();
        for command in ["ARTICLE 1", "STAT 1", "LISTGROUP", "XOVER", "XHDR subject 1-10"] {
            assert_eq!(
                session.process_line(command, NOW),
                reply("412 No newsgroup selected"),
                "{command}"
            );
        }
    }

    #[test]
    fn naming_an_article_makes_it_the_current_one() {
        let mut session = make_group_session();
        session.process_line("ARTICLE 4", NOW);
        assert_eq!(session.process_line("STAT", NOW), reply("223 4 <20@n7lem> article exists"));
        session.process_line("STAT 99", NOW);
        assert_eq!(session.process_line("STAT", NOW), reply("223 4 <20@n7lem> article exists"));
    }

    #[test]
    fn stat_says_the_article_exists_with_its_message_id() {
        let mut session = make_group_session();
        assert_eq!(session.process_line("STAT 4", NOW), reply("223 4 <20@n7lem> article exists"));
    }

    #[test]
    fn list_and_newgroups_list_every_active_group() {
        let mut session = make_session();
        let every = |list| vec![Response::ListGroups { list, wildmat: Wildmat::new("*") }];
        assert_eq!(session.process_line("LIST", NOW), every(GroupList::Active));
        assert_eq!(session.process_line("LIST active", NOW), every(GroupList::Active));
        assert_eq!(session.process_line("NEWGROUPS 20240101 000000", NOW), every(GroupList::New));
        assert_eq!(
            session.process_line("LIST DISTRIB.PATS", NOW),
            reply("503 Data item not stored")
        );
    }

    fn replies(lines: &[&str]) -> Vec<Response> {
        lines.iter().map(|line| Response::Reply((*line).to_owned())).collect()
    }

    #[test]
    fn capabilities_offers_authinfo_until_the_client_has_logged_in() {
        let mut session = make_session();
        assert_eq!(
            session.process_line("CAPABILITIES", NOW),
            replies(&[
                "101 Capability list:",
                "VERSION 2",
                "READER",
                "POST",
                "NEWNEWS",
                "HDR",
                "OVER MSGID",
                "LIST ACTIVE NEWSGROUPS OVERVIEW.FMT HEADERS",
                "AUTHINFO USER",
                ".",
            ])
        );
        let mut session = make_auth_session();
        assert_eq!(
            session.process_line("CAPABILITIES", NOW),
            replies(&[
                "101 Capability list:",
                "VERSION 2",
                "READER",
                "POST",
                "NEWNEWS",
                "HDR",
                "OVER MSGID",
                "LIST ACTIVE NEWSGROUPS OVERVIEW.FMT HEADERS",
                ".",
            ])
        );
    }

    #[test]
    fn help_names_every_command() {
        let mut session = make_session();
        assert_eq!(
            session.process_line("HELP", NOW),
            replies(&[
                "100 Help text follows",
                "ARTICLE [number|<message-id>]",
                "AUTHINFO USER callsign, AUTHINFO PASS password",
                "BODY [number|<message-id>]",
                "CAPABILITIES",
                "DATE",
                "GROUP group",
                "HDR field [range|<message-id>]",
                "HEAD [number|<message-id>]",
                "HELP",
                "LAST",
                "LIST [ACTIVE|NEWSGROUPS [wildmat]|OVERVIEW.FMT|HEADERS]",
                "LISTGROUP [group [range]]",
                "MODE READER",
                "NEWGROUPS date time [GMT]",
                "NEWNEWS wildmat date time [GMT]",
                "NEXT",
                "OVER [range|<message-id>]",
                "POST",
                "QUIT",
                "STAT [number|<message-id>]",
                "XHDR field [range|<message-id>]",
                "XOVER [range]",
                ".",
            ])
        );
    }

    #[test]
    fn list_says_what_an_overview_has_and_that_hdr_answers_for_any_field() {
        let mut session = make_session();
        assert_eq!(
            session.process_line("LIST OVERVIEW.FMT", NOW),
            replies(&[
                "215 Order of fields in overview database",
                "Subject:",
                "From:",
                "Date:",
                "Message-ID:",
                "References:",
                ":bytes",
                ":lines",
                ".",
            ])
        );
        assert_eq!(
            session.process_line("LIST HEADERS", NOW),
            replies(&["215 Headers and metadata items supported", ":", ":bytes", ":lines", "."])
        );
    }

    #[test]
    fn xover_asks_for_the_range_the_client_named_or_the_current_article() {
        let mut session = make_group_session();
        assert_eq!(session.process_line("XOVER", NOW), fetch_range("WX", 1, 1, Listing::Xover));
        assert_eq!(
            session.process_line("XOVER 1-10", NOW),
            fetch_range("WX", 1, 10, Listing::Xover)
        );
        assert_eq!(
            session.process_line("XOVER 5-", NOW),
            fetch_range("WX", 5, u32::MAX, Listing::Xover)
        );
    }

    #[test]
    fn post_needs_a_login_and_then_collects_the_article_up_to_the_dot() {
        let mut session = make_session();
        assert_eq!(session.process_line("POST", NOW), reply("480 Authentication required"));

        let mut session = make_auth_session();
        assert_eq!(session.process_line("POST", NOW), reply("340 Send article to be posted"));
        for line in ["Newsgroups: bbs.wx", "Subject: Weather Report", "", "Sunny skies today"] {
            assert_eq!(session.process_line(line, NOW), Vec::new(), "{line:?}");
        }
        assert_eq!(
            session.process_line(".", NOW),
            vec![Response::PostMessage(Box::new(Posting {
                categories: vec![recipient("WX")],
                message_id: None,
                subject: "Weather Report".into(),
                body: "Sunny skies today".into(),
                attachments: Vec::new(),
                from: sender("SYSOP"),
            }))]
        );
    }

    #[test]
    fn a_folded_subject_is_one_line() {
        let mut session = make_auth_session();
        session.process_line("POST", NOW);
        for line in ["Newsgroups: bbs.wx", "Subject: Weather", " Report", "", "Sunny skies today"] {
            session.process_line(line, NOW);
        }
        assert_eq!(
            session.process_line(".", NOW),
            vec![Response::PostMessage(Box::new(Posting {
                categories: vec![recipient("WX")],
                message_id: None,
                subject: "Weather Report".into(),
                body: "Sunny skies today".into(),
                attachments: Vec::new(),
                from: sender("SYSOP"),
            }))]
        );
    }

    fn posted(lines: &[&str]) -> Vec<Response> {
        let mut session = make_auth_session();
        session.process_line("POST", NOW);
        for line in lines {
            assert_eq!(session.process_line(line, NOW), Vec::new(), "{line:?}");
        }
        session.process_line(".", NOW)
    }

    #[test]
    fn a_post_keeps_its_message_id_its_attachments_and_each_group_it_names() {
        assert_eq!(
            posted(&[
                "Newsgroups: bbs.wx, alt.test,bbs.all",
                "Message-ID: <one@client.example>",
                "Subject: Map",
                "Content-Type: multipart/mixed; boundary=B",
                "",
                "--B",
                "",
                "Above",
                " .",
                "--B",
                "Content-Type: image/png; name=map.png",
                "Content-Transfer-Encoding: base64",
                "",
                "AQID",
                "--B--",
            ]),
            vec![Response::PostMessage(Box::new(Posting {
                categories: vec![recipient("WX"), recipient("ALL")],
                message_id: Some("one@client.example".into()),
                subject: "Map".into(),
                body: "Above\n .".into(),
                attachments: vec![urf_mail::Attachment::new(
                    "map.png".into(),
                    "image/png".into(),
                    vec![1, 2, 3]
                )],
                from: sender("SYSOP"),
            }))]
        );
    }

    #[test]
    fn an_article_one_octet_over_the_largest_size_is_441_and_the_next_is_posted() {
        let mut session = make_auth_session();
        session.process_line("POST", NOW);
        assert_eq!(session.process_line(&vec![b'a'; 67_108_863], NOW), Vec::new());
        assert_eq!(session.process_line("more", NOW), Vec::new());
        assert_eq!(
            session.process_line(".", NOW),
            reply("441 Posting failed - article exceeds maximum size")
        );
        for line in ["POST", "Newsgroups: bbs.wx", "Subject: Short", "", "Sunny"] {
            session.process_line(line, NOW);
        }
        assert_eq!(
            session.process_line(".", NOW),
            vec![Response::PostMessage(Box::new(Posting {
                categories: vec![recipient("WX")],
                message_id: None,
                subject: "Short".into(),
                body: "Sunny".into(),
                attachments: Vec::new(),
                from: sender("SYSOP"),
            }))]
        );
    }

    #[test]
    fn a_post_that_names_no_group_of_the_bbs_is_441() {
        let refused = reply("441 Posting failed - no newsgroup of this BBS is named");
        assert_eq!(posted(&["Newsgroups: alt.test", "", "Hello"]), refused);
        assert_eq!(posted(&["Newsgroups: bbs.wx.ne", "", "Hello"]), refused);
        assert_eq!(posted(&["Newsgroups: bbs.w x", "", "Hello"]), refused);
        assert_eq!(posted(&["Subject: Hello", "", "Hello"]), refused);
    }

    #[test]
    fn authinfo_asks_for_the_password_and_has_the_pair_verified() {
        let mut session = make_session();
        assert_eq!(
            session.process_line("AUTHINFO USER myuser", NOW),
            reply("381 Password required")
        );
        assert_eq!(
            session.process_line("AUTHINFO PASS mypass", NOW),
            vec![Response::VerifyAuth { call: who("MYUSER"), password: "mypass".into() }]
        );
        assert_eq!(session.confirm_auth(Some(&who("MYUSER"))), "281 Authentication accepted");
        assert_eq!(*session.state(), State::Authenticated { operator: who("MYUSER") });
        assert_eq!(
            session.process_line("AUTHINFO FROB x", NOW),
            reply("501 Unknown AUTHINFO command")
        );
    }

    #[test]
    fn a_login_the_station_refuses_is_481() {
        let mut session = make_session();
        session.process_line("AUTHINFO USER myuser", NOW);
        assert_eq!(
            session.process_line("AUTHINFO PASS badpass", NOW),
            vec![Response::VerifyAuth { call: who("MYUSER"), password: "badpass".into() }]
        );
        assert_eq!(session.confirm_auth(None), "481 Authentication rejected");
        assert_eq!(*session.state(), State::Connected);
    }

    #[test]
    fn quit_closes_and_an_unknown_command_is_500() {
        let mut session = make_session();
        assert_eq!(session.process_line("BOGUS", NOW), reply("500 Unknown command"));
        assert_eq!(
            session.process_line("QUIT", NOW),
            vec![Response::Reply("205 Goodbye".into()), Response::Close]
        );
    }

    #[test]
    fn date_answers_the_clock_it_is_given() {
        let mut session = make_session();
        assert_eq!(session.process_line("DATE", NOW), reply("111 20231114221320"));
    }

    #[test]
    fn listgroup_lists_the_selected_group_or_selects_the_one_given() {
        let mut session = make_group_session();
        assert_eq!(
            session.process_line("LISTGROUP", NOW),
            fetch_range("WX", 0, u32::MAX, Listing::Numbers)
        );
        let mut session = make_session();
        assert_eq!(
            session.process_line("LISTGROUP bbs.dx", NOW),
            fetch_range("DX", 0, u32::MAX, Listing::Numbers)
        );
        assert_eq!(session.current_group(), Some(&group("DX")));
    }

    #[test]
    fn listgroup_takes_a_range_after_the_group() {
        let mut session = make_session();
        assert_eq!(
            session.process_line("LISTGROUP bbs.dx 2-", NOW),
            fetch_range("DX", 2, u32::MAX, Listing::Numbers)
        );
    }

    #[test]
    fn xhdr_asks_for_the_field_in_a_range_in_the_current_article_or_by_message_id() {
        let mut session = make_group_session();
        assert_eq!(
            session.process_line("XHDR subject 1-10", NOW),
            fetch_range("WX", 1, 10, Listing::Xhdr("subject".into()))
        );
        session.process_line("STAT 4", NOW);
        assert_eq!(
            session.process_line("XHDR From", NOW),
            fetch_range("WX", 4, 4, Listing::Xhdr("From".into()))
        );
        assert_eq!(
            session.process_line("XHDR subject <10@n7lem>", NOW),
            vec![Response::FetchListing {
                msg_id: message::Id(10),
                listing: Listing::Xhdr("subject".into())
            }]
        );
        assert_eq!(
            session.process_line("XHDR subject <10@elsewhere>", NOW),
            reply("430 No such article")
        );
    }

    #[test]
    fn xhdr_needs_a_field() {
        let mut session = make_group_session();
        assert_eq!(session.process_line("XHDR", NOW), reply("501 Header name required"));
    }

    #[test]
    fn format_nntp_date_epoch() {
        assert_eq!(format_nntp_date(Timestamp::UNIX_EPOCH), "19700101000000");
    }

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> Timestamp {
        jiff::civil::date(y as i16, mo as i8, d as i8)
            .at(h as i8, mi as i8, s as i8, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp()
    }

    #[test]
    fn parse_nntp_datetime_reads_four_and_two_digit_years() {
        let now = utc(2026, 9, 23, 0, 0, 0);
        assert_eq!(
            parse_nntp_datetime("20240615", "123000", now).unwrap(),
            utc(2024, 6, 15, 12, 30, 0)
        );
        assert_eq!(
            parse_nntp_datetime("240615", "000000", now).unwrap(),
            utc(2024, 6, 15, 0, 0, 0)
        );
        assert_eq!(parse_nntp_datetime("990101", "000000", now).unwrap(), utc(1999, 1, 1, 0, 0, 0));
        assert_eq!(
            parse_nntp_datetime("260101", "000000", now).unwrap(),
            utc(2026, 1, 1, 0, 0, 0),
            "a two digit year up to this one is this century (RFC 3977 section 7.3.2)"
        );
        assert_eq!(
            parse_nntp_datetime("270101", "000000", now).unwrap(),
            utc(1927, 1, 1, 0, 0, 0),
            "and one past it is the century before"
        );
        assert_eq!(parse_nntp_datetime("2024061", "123000", now), None);
        assert_eq!(parse_nntp_datetime("20240615", "1230", now), None);
    }

    #[test]
    fn newnews_asks_for_what_is_newer_than_the_date_given() {
        let mut session = make_session();
        assert_eq!(
            session.process_line("NEWNEWS bbs.* 20240101 000000", NOW),
            vec![Response::FetchNewNews {
                wildmat: Wildmat::new("bbs.*"),
                since: utc(2024, 1, 1, 0, 0, 0)
            }]
        );
        assert_eq!(
            session.process_line("NEWNEWS", NOW),
            reply("501 Syntax: NEWNEWS wildmat date time")
        );
    }

    #[test]
    fn a_date_that_is_not_one_is_501() {
        let mut session = make_session();
        for command in ["NEWNEWS * yesterday 000000", "NEWNEWS * 20241301 000000", "NEWNEWS *"] {
            assert_eq!(
                session.process_line(command, NOW),
                reply("501 Syntax: NEWNEWS wildmat date time"),
                "{command}"
            );
        }
        for command in ["NEWGROUPS", "NEWGROUPS yesterday 000000", "NEWGROUPS 20240101"] {
            assert_eq!(
                session.process_line(command, NOW),
                reply("501 Syntax: NEWGROUPS date time"),
                "{command}"
            );
        }
    }

    #[test]
    fn a_range_that_is_not_one_is_501() {
        let mut session = make_group_session();
        for command in
            ["XOVER all", "XOVER 1-x", "XOVER -5", "XHDR subject x-", "LISTGROUP bbs.wx x"]
        {
            assert_eq!(
                session.process_line(command, NOW),
                reply("501 Syntax: a range is number, number- or number-number"),
                "{command}"
            );
        }
    }

    #[test]
    fn a_user_that_is_not_a_callsign_is_501_and_a_password_before_a_user_is_482() {
        let mut session = make_session();
        assert_eq!(
            session.process_line("AUTHINFO USER first.last", NOW),
            vec![Response::RefuseLogin("501 first.last is not a callsign".into())]
        );
        assert_eq!(
            session.process_line("AUTHINFO PASS x", NOW),
            reply("482 Authentication commands issued out of sequence")
        );
    }
}
