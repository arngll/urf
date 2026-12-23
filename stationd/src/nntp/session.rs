// SPDX-License-Identifier: ISC

//! NNTP session state machine — pure logic, no I/O.
//!
//! Implements a minimal NNTP server (RFC 3977) for accessing BBS bulletins
//! as newsgroups.
//!
//! ## Supported commands
//!
//! GROUP, LISTGROUP, ARTICLE, HEAD, BODY, STAT, LIST, XOVER, XHDR,
//! NEWNEWS, NEWGROUPS, DATE, POST, AUTHINFO USER/PASS, MODE READER, QUIT.

use jiff::Timestamp;

use urf::types::message;

use urf::types::station;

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
    Overview,
    Field(String),
}

#[derive(Debug, PartialEq)]
pub(crate) struct Posting {
    pub categories: Vec<message::Recipient>,
    pub message_id: Option<String>,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<urf::mail::Attachment>,
    pub from: message::Sender,
}

/// Actions produced by the NNTP session for the caller to handle.
#[derive(Debug, PartialEq)]
pub(crate) enum Response {
    /// Send a reply line to the client.
    Reply(String),
    /// Verify credentials with the server wiring layer.
    VerifyAuth {
        call: station::Callsign,
        password: String,
    },
    /// Fetch a newsgroup (populate article list).
    FetchGroup(message::Recipient),
    /// Fetch an article (caller retrieves and formats).
    FetchArticle {
        msg_id: message::Id,
        parts: ArticleParts,
        article_num: u32,
    },
    FetchField {
        msg_id: message::Id,
        name: String,
    },
    /// Fetch the listing of the articles numbered `low..=high` in the
    /// selected group.  These are the group's own article numbers, as
    /// GROUP reported them, which are message ids.
    FetchRange {
        category: message::Recipient,
        low: u32,
        high: u32,
        listing: Listing,
    },
    /// Post a bulletin message.
    PostMessage(Box<Posting>),
    /// List active groups.
    ListActive,
    NewGroups,
    /// Fetch new articles since a date (NEWNEWS command).
    FetchNewNews {
        wildmat: Wildmat,
        since: Timestamp,
    },
    /// Close the connection.
    Close,
}

/// An NNTP session state machine.
pub(crate) struct Session {
    state: State,
    /// Node callsign (used in greeting).
    node_id: station::Id,
    /// Currently selected group.
    current_group: Option<message::Recipient>,
    /// Current article number within the group.
    current_article: Option<message::Id>,
    /// Message IDs for the current group (set by caller after FetchGroup).
    article_ids: Vec<message::Id>,
    /// Lines collected during POST.
    post: Option<(station::Callsign, Vec<Vec<u8>>)>,
    /// Username from AUTHINFO USER (waiting for PASS).
    pending_user: Option<station::Callsign>,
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
            article_ids: Vec::new(),
            post: None,
            pending_user: None,
        }
    }

    /// Get the current state.
    #[cfg(test)]
    pub(crate) fn state(&self) -> &State {
        &self.state
    }

    /// The category of the currently selected group.
    #[cfg(test)]
    pub(crate) fn current_group(&self) -> Option<&message::Recipient> {
        self.current_group.as_ref()
    }

    /// Set the article IDs for the current group (called after FetchGroup).
    pub(crate) fn set_article_ids(&mut self, ids: Vec<message::Id>) {
        self.current_article = ids.first().copied();
        self.article_ids = ids;
    }

    /// Called when a client connects. Returns the greeting.
    pub(crate) fn on_connect(&self) -> Vec<Response> {
        vec![Response::Reply(format!("200 {} ubb NNTP server ready (posting ok)", self.node_id))]
    }

    /// Process one line of input from the client.
    pub(crate) fn process_line(
        &mut self,
        line: &(impl AsRef<[u8]> + ?Sized),
        now: Timestamp,
    ) -> Vec<Response> {
        let line = line.as_ref();
        if let Some((operator, mut lines)) = self.post.take() {
            if line == b"." {
                return Self::finish_post(&operator, &lines);
            }
            lines.push(crate::wire::unstuffed(line).to_owned());
            self.post = Some((operator, lines));
            return Vec::new();
        }

        let line = String::from_utf8_lossy(line);
        let (cmd, rest) = urf::serve::command_and_args(&line);
        let (arg1, arg2) = rest.split_once(' ').unwrap_or((rest, ""));

        match cmd.as_str() {
            "MODE" => {
                if arg1.eq_ignore_ascii_case("READER") {
                    vec![Response::Reply(format!("200 {} reader mode", self.node_id))]
                } else {
                    vec![Response::Reply("501 Unknown MODE".into())]
                }
            }
            "AUTHINFO" => self.handle_authinfo(arg1, arg2),
            "GROUP" => self.handle_group(arg1),
            "LISTGROUP" => self.handle_listgroup(arg1, arg2),
            "ARTICLE" => self.handle_article(arg1, ArticleParts::Full),
            "HEAD" => self.handle_article(arg1, ArticleParts::Head),
            "BODY" => self.handle_article(arg1, ArticleParts::Body),
            "STAT" => self.handle_stat(arg1),
            "LIST" => Self::handle_list(arg1),
            "XOVER" => self.handle_xover(arg1),
            "XHDR" => self.handle_xhdr(arg1, arg2),
            "NEWNEWS" => Self::handle_newnews(rest, now),
            "NEWGROUPS" => Self::handle_newgroups(rest, now),
            "DATE" => {
                let timestamp = format_nntp_date(now);
                vec![Response::Reply(format!("111 {timestamp}"))]
            }
            "POST" => self.handle_post(),
            "QUIT" => vec![Response::Reply("205 Goodbye".into()), Response::Close],
            _ => vec![Response::Reply("500 Unknown command".into())],
        }
    }

    fn handle_authinfo(&mut self, subcmd: &str, value: &str) -> Vec<Response> {
        let subcmd_upper = subcmd.to_ascii_uppercase();
        match subcmd_upper.as_str() {
            "USER" => {
                let Ok(call) = station::Callsign::new(value) else {
                    return vec![Response::Reply(format!("501 {value} is not a callsign"))];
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
    pub(crate) fn confirm_auth(&mut self, proved: Option<&station::Callsign>) -> Vec<Response> {
        match proved {
            Some(operator) => {
                self.state = State::Authenticated { operator: *operator };
                vec![Response::Reply("281 Authentication accepted".into())]
            }
            None => vec![Response::Reply("481 Authentication rejected".into())],
        }
    }

    fn handle_group(&mut self, group_name: &str) -> Vec<Response> {
        if group_name.is_empty() {
            return vec![Response::Reply("501 Group name required".into())];
        }
        match self.select_group(group_name) {
            Ok(category) => vec![Response::FetchGroup(category)],
            Err(refused) => vec![refused],
        }
    }

    fn handle_list(keyword: &str) -> Vec<Response> {
        if keyword.is_empty() || keyword.eq_ignore_ascii_case("ACTIVE") {
            vec![Response::ListActive]
        } else {
            vec![Response::Reply("503 Data item not stored".into())]
        }
    }

    fn current_article(&self) -> Result<message::Id, Response> {
        self.current_article
            .ok_or_else(|| Response::Reply("420 No current article selected".into()))
    }

    fn article(&mut self, arg: &str) -> Result<message::Id, Response> {
        if self.current_group.is_none() {
            return Err(Response::Reply("412 No newsgroup selected".into()));
        }
        if arg.is_empty() {
            return self.current_article();
        }
        let numbered = arg.parse().ok().map(message::Id);
        let Some(id) = numbered.filter(|id| self.article_ids.contains(id)) else {
            return Err(Response::Reply("423 No such article number".into()));
        };
        self.current_article = Some(id);
        Ok(id)
    }

    fn by_message_id(&self, arg: &str) -> Result<message::Id, Response> {
        crate::rfc822::parse_message_id(arg, &self.node_id)
            .ok_or_else(|| Response::Reply("430 No such article".into()))
    }

    fn handle_article(&mut self, arg: &str, parts: ArticleParts) -> Vec<Response> {
        let named = if arg.starts_with('<') {
            self.by_message_id(arg).map(|id| (id, 0))
        } else {
            self.article(arg).map(|id| (id, id.0))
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
            Ok(id) => vec![Response::Reply(format!(
                "223 {id} {} article exists",
                crate::rfc822::message_id(id, &self.node_id),
            ))],
            Err(refused) => vec![refused],
        }
    }

    fn list_range(&self, range: &str, listing: Listing) -> Result<Response, Response> {
        let Some(category) = self.current_group.clone() else {
            return Err(Response::Reply("412 No newsgroup selected".into()));
        };
        let (low, high) = if range.is_empty() {
            let current = self.current_article()?;
            (current.0, current.0)
        } else {
            parse_range(range)?
        };
        Ok(Response::FetchRange { category, low, high, listing })
    }

    fn handle_xover(&self, range: &str) -> Vec<Response> {
        vec![self.list_range(range, Listing::Overview).unwrap_or_else(|refused| refused)]
    }

    fn handle_post(&mut self) -> Vec<Response> {
        let State::Authenticated { operator } = &self.state else {
            return vec![Response::Reply("480 Authentication required".into())];
        };
        self.post = Some((*operator, Vec::new()));
        vec![Response::Reply("340 Send article to be posted".into())]
    }

    fn handle_listgroup(&mut self, group_arg: &str, range: &str) -> Vec<Response> {
        vec![self.list_numbers(group_arg, range).unwrap_or_else(|refused| refused)]
    }

    fn list_numbers(&mut self, group_arg: &str, range: &str) -> Result<Response, Response> {
        let (low, high) = if range.is_empty() { (0, u32::MAX) } else { parse_range(range)? };
        let category = if group_arg.is_empty() {
            self.current_group
                .clone()
                .ok_or_else(|| Response::Reply("412 No newsgroup selected".into()))?
        } else {
            self.select_group(group_arg)?
        };
        Ok(Response::FetchRange { category, low, high, listing: Listing::Numbers })
    }

    fn select_group(&mut self, name: &str) -> Result<message::Recipient, Response> {
        let Some(category) = super::groups::group_to_category(&name.to_ascii_lowercase()) else {
            return Err(Response::Reply("411 No such newsgroup".into()));
        };
        self.current_group = Some(category.clone());
        self.current_article = None;
        self.article_ids.clear();
        Ok(category)
    }

    fn handle_xhdr(&self, header: &str, range: &str) -> Vec<Response> {
        if header.is_empty() {
            return vec![Response::Reply("501 Header name required".into())];
        }
        let name = header.to_owned();
        let asked = if range.starts_with('<') {
            self.by_message_id(range).map(|msg_id| Response::FetchField { msg_id, name })
        } else {
            self.list_range(range, Listing::Field(name))
        };
        vec![asked.unwrap_or_else(|refused| refused)]
    }

    fn finish_post(operator: &station::Callsign, lines: &[Vec<u8>]) -> Vec<Response> {
        let raw = lines.join(&b"\r\n"[..]);
        let article = mail_parser::MessageParser::default().parse(&raw);
        let categories: Vec<_> = article
            .as_ref()
            .and_then(newsgroups)
            .unwrap_or_default()
            .split(',')
            .filter_map(|group| {
                super::groups::group_to_category(&group.trim().to_ascii_lowercase())
            })
            .collect();
        if categories.is_empty() {
            return vec![Response::Reply(
                "441 Posting failed - no newsgroup of this BBS is named".into(),
            )];
        }
        let crate::rfc822::Content { message_id, subject, body, attachments } = article
            .as_ref()
            .map_or_else(|| crate::rfc822::Content::unparsed(&raw), crate::rfc822::Content::of);

        vec![Response::PostMessage(Box::new(Posting {
            categories,
            message_id,
            subject,
            body,
            attachments,
            from: operator.as_str().into(),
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
        vec![Response::NewGroups]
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
    urf::types::time::utc(at, "%Y%m%d%H%M%S")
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
    use urf::test_util::who;

    fn reply(text: &str) -> Vec<Response> {
        vec![Response::Reply(text.to_owned())]
    }

    fn fetch_range(category: &str, low: u32, high: u32, listing: Listing) -> Vec<Response> {
        vec![Response::FetchRange { category: category.into(), low, high, listing }]
    }

    const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

    fn make_session() -> Session {
        let s = Session::new(station::Id::parse("N7LEM").unwrap());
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
        assert_eq!(s.confirm_auth(Some(&who("SYSOP"))), reply("281 Authentication accepted"));
        s
    }

    fn make_group_session() -> Session {
        let mut s = make_session();
        assert_eq!(s.process_line("GROUP bbs.wx", NOW), vec![Response::FetchGroup("WX".into())]);
        s.set_article_ids(vec![message::Id(10), message::Id(20), message::Id(30)]);
        s
    }

    #[test]
    fn the_greeting_names_the_node_and_mode_reader_answers_200() {
        let mut session = Session::new(station::Id::parse("N7LEM").unwrap());
        assert_eq!(session.on_connect(), reply("200 N7LEM ubb NNTP server ready (posting ok)"));
        assert_eq!(session.process_line("MODE READER", NOW), reply("200 N7LEM reader mode"));
        assert_eq!(session.process_line("MODE STREAM", NOW), reply("501 Unknown MODE"));
    }

    #[test]
    fn a_group_outside_the_bbs_hierarchy_is_no_such_newsgroup() {
        let mut session = make_session();
        for command in ["GROUP alt.test", "LISTGROUP alt.test", "GROUP bbs."] {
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
            vec![Response::FetchGroup("WX".into())]
        );
        assert_eq!(session.current_group().map(|c| c.as_str()), Some("WX"));
        assert_eq!(session.process_line("GROUP", NOW), reply("501 Group name required"));
    }

    #[test]
    fn an_article_is_named_by_its_message_number() {
        let mut session = make_group_session();
        for (command, number, parts) in [
            ("ARTICLE 20", 20, ArticleParts::Full),
            ("HEAD 10", 10, ArticleParts::Head),
            ("BODY 30", 30, ArticleParts::Body),
        ] {
            assert_eq!(
                session.process_line(command, NOW),
                vec![Response::FetchArticle {
                    msg_id: message::Id(number),
                    parts,
                    article_num: number
                }],
                "{command}"
            );
        }
        for command in ["ARTICLE 2", "ARTICLE 99"] {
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
        assert_eq!(session.process_line("STAT", NOW), reply("223 10 <10@n7lem> article exists"));
    }

    #[test]
    fn an_empty_group_has_no_current_article() {
        let mut session = make_session();
        session.process_line("GROUP bbs.empty", NOW);
        session.set_article_ids(Vec::new());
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
        session.process_line("ARTICLE 20", NOW);
        assert_eq!(session.process_line("STAT", NOW), reply("223 20 <20@n7lem> article exists"));
        session.process_line("STAT 99", NOW);
        assert_eq!(session.process_line("STAT", NOW), reply("223 20 <20@n7lem> article exists"));
    }

    #[test]
    fn stat_says_the_article_exists_with_its_message_id() {
        let mut session = make_group_session();
        assert_eq!(session.process_line("STAT 20", NOW), reply("223 20 <20@n7lem> article exists"));
    }

    #[test]
    fn list_and_newgroups_list_every_active_group() {
        let mut session = make_session();
        assert_eq!(session.process_line("LIST", NOW), vec![Response::ListActive]);
        assert_eq!(session.process_line("LIST active", NOW), vec![Response::ListActive]);
        assert_eq!(
            session.process_line("NEWGROUPS 20240101 000000", NOW),
            vec![Response::NewGroups]
        );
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
        assert_eq!(
            session.process_line("XOVER", NOW),
            fetch_range("WX", 10, 10, Listing::Overview)
        );
        assert_eq!(
            session.process_line("XOVER 1-10", NOW),
            fetch_range("WX", 1, 10, Listing::Overview)
        );
        assert_eq!(
            session.process_line("XOVER 5-", NOW),
            fetch_range("WX", 5, u32::MAX, Listing::Overview)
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
                categories: vec!["WX".into()],
                message_id: None,
                subject: "Weather Report".into(),
                body: "Sunny skies today".into(),
                attachments: Vec::new(),
                from: "SYSOP".into(),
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
                categories: vec!["WX".into()],
                message_id: None,
                subject: "Weather Report".into(),
                body: "Sunny skies today".into(),
                attachments: Vec::new(),
                from: "SYSOP".into(),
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
                categories: vec!["WX".into(), "ALL".into()],
                message_id: Some("one@client.example".into()),
                subject: "Map".into(),
                body: "Above\n .".into(),
                attachments: vec![urf::mail::Attachment::new(
                    "map.png".into(),
                    "image/png".into(),
                    vec![1, 2, 3]
                )],
                from: "SYSOP".into(),
            }))]
        );
    }

    #[test]
    fn a_post_that_names_no_group_of_the_bbs_is_441() {
        let refused = reply("441 Posting failed - no newsgroup of this BBS is named");
        assert_eq!(posted(&["Newsgroups: alt.test", "", "Hello"]), refused);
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
        assert_eq!(
            session.confirm_auth(Some(&who("MYUSER"))),
            reply("281 Authentication accepted")
        );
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
        assert_eq!(session.confirm_auth(None), reply("481 Authentication rejected"));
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
        assert_eq!(session.current_group().map(|c| c.as_str()), Some("DX"));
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
            fetch_range("WX", 1, 10, Listing::Field("subject".into()))
        );
        session.process_line("STAT 20", NOW);
        assert_eq!(
            session.process_line("XHDR From", NOW),
            fetch_range("WX", 20, 20, Listing::Field("From".into()))
        );
        assert_eq!(
            session.process_line("XHDR subject <10@n7lem>", NOW),
            vec![Response::FetchField { msg_id: message::Id(10), name: "subject".into() }]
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
            reply("501 first.last is not a callsign")
        );
        assert_eq!(
            session.process_line("AUTHINFO PASS x", NOW),
            reply("482 Authentication commands issued out of sequence")
        );
    }
}
