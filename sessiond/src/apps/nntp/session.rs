// SPDX-License-Identifier: MIT

//! NNTP session state machine — pure logic, no I/O.
//!
//! Implements a minimal NNTP server (RFC 3977) for accessing BBS bulletins
//! as newsgroups.
//!
//! ## Supported commands
//!
//! GROUP, LISTGROUP, ARTICLE, HEAD, BODY, STAT, LIST, XOVER, XHDR,
//! NEWGROUPS, DATE, POST, AUTHINFO USER/PASS, MODE READER, QUIT.

use crate::types::{message, station};

/// NNTP session states.
#[derive(Debug, PartialEq)]
pub enum State {
    /// Connected, not yet authenticated.
    Connected,
    /// Authenticated with a callsign.
    Authenticated { operator: station::Callsign },
}

/// Which parts of an article to fetch.
#[derive(Debug, Clone, PartialEq)]
pub enum ArticleParts {
    /// Full article (HEAD + BODY).
    Full,
    /// Headers only.
    Head,
    /// Body only.
    Body,
}

/// Actions produced by the NNTP session for the caller to handle.
#[derive(Debug, PartialEq)]
pub enum Response {
    /// Send a reply line to the client.
    Reply(String),
    /// Send a multi-line response (caller adds "." terminator).
    MultiLine(Vec<String>),
    /// Verify credentials with the server wiring layer.
    VerifyAuth { call: String, password: String },
    /// Fetch a newsgroup (populate article list).
    FetchGroup(String),
    /// Fetch an article (caller retrieves and formats).
    FetchArticle { msg_id: message::Id, parts: ArticleParts, article_num: usize },
    /// Fetch XOVER data for a range.
    FetchXover { category: String, low: message::Id, high: message::Id },
    /// Post a bulletin message.
    PostMessage { category: String, subject: String, body: String, from: String },
    /// List active groups.
    ListActive,
    /// Fetch new articles since a date (NEWNEWS command).
    FetchNewNews { wildmat: String, since_unix: u64 },
    /// Close the connection.
    Close,
}

/// An NNTP session state machine.
pub struct Session {
    state: State,
    /// Node callsign (used in greeting).
    node_id: String,
    /// Currently selected group.
    current_group: Option<String>,
    /// Current article number within the group.
    current_article: Option<usize>,
    /// Message IDs for the current group (set by caller after FetchGroup).
    article_ids: Vec<message::Id>,
    /// Lines collected during POST.
    post_lines: Option<Vec<String>>,
    /// Username from AUTHINFO USER (waiting for PASS).
    pending_user: Option<String>,
}

impl Session {
    pub fn new(node_id: &str) -> Self {
        Self {
            state: State::Connected,
            node_id: node_id.to_string(),
            current_group: None,
            current_article: None,
            article_ids: Vec::new(),
            post_lines: None,
            pending_user: None,
        }
    }

    /// Get the current state.
    pub fn state(&self) -> &State {
        &self.state
    }

    /// Get the currently selected group.
    pub fn current_group(&self) -> Option<&str> {
        self.current_group.as_deref()
    }

    /// Set the article IDs for the current group (called after FetchGroup).
    pub fn set_article_ids(&mut self, ids: Vec<message::Id>) {
        self.article_ids = ids;
        if !self.article_ids.is_empty() {
            self.current_article = Some(1);
        }
    }

    /// Called when a client connects. Returns the greeting.
    pub fn on_connect(&mut self) -> Vec<Response> {
        vec![Response::Reply(
            format!("200 {} noded NNTP Service Ready (posting ok)", self.node_id,),
        )]
    }

    /// Process one line of input from the client.
    pub fn process_line(&mut self, line: &str) -> Vec<Response> {
        // Handle POST data collection
        if let Some(ref mut lines) = self.post_lines {
            if line.trim() == "." {
                let collected = std::mem::take(lines);
                self.post_lines = None;
                return self.finish_post(collected);
            }
            // Dot-unstuffing
            if let Some(rest) = line.strip_prefix("..") {
                lines.push(format!(".{rest}"));
            } else {
                lines.push(line.to_string());
            }
            return Vec::new();
        }

        let line = line.trim();
        let parts: Vec<&str> = line.splitn(3, ' ').collect();
        let cmd = parts[0].to_ascii_uppercase();
        let arg1 = if parts.len() > 1 { parts[1] } else { "" };
        let arg2 = if parts.len() > 2 { parts[2] } else { "" };

        match cmd.as_str() {
            "MODE" => {
                if arg1.eq_ignore_ascii_case("READER") {
                    vec![Response::Reply(format!("200 {} reader mode", self.node_id,))]
                } else {
                    vec![Response::Reply("501 Unknown MODE".into())]
                }
            }
            "AUTHINFO" => self.handle_authinfo(arg1, arg2),
            "GROUP" => self.handle_group(arg1),
            "LISTGROUP" => self.handle_listgroup(arg1),
            "ARTICLE" => self.handle_article(arg1, ArticleParts::Full),
            "HEAD" => self.handle_article(arg1, ArticleParts::Head),
            "BODY" => self.handle_article(arg1, ArticleParts::Body),
            "STAT" => self.handle_stat(arg1),
            "LIST" => vec![Response::ListActive],
            "XOVER" => self.handle_xover(arg1),
            "XHDR" => self.handle_xhdr(arg1, arg2),
            "NEWNEWS" => self.handle_newnews(arg1, arg2),
            "NEWGROUPS" => {
                // Always return the full list — groups are created dynamically from
                // message categories, so date filtering isn't applicable.
                vec![Response::ListActive]
            }
            "DATE" => {
                let timestamp = format_nntp_date(unix_now());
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
                self.pending_user = Some(value.to_ascii_uppercase());
                vec![Response::Reply("381 Password required".into())]
            }
            "PASS" => {
                let call = self.pending_user.take().unwrap_or_else(|| value.to_ascii_uppercase());
                // Return VerifyAuth for the server wiring to check credentials.
                // The caller must then call confirm_auth() with the result.
                vec![Response::VerifyAuth { call, password: value.to_string() }]
            }
            _ => vec![Response::Reply("501 Unknown AUTHINFO command".into())],
        }
    }

    /// Confirm or reject authentication after VerifyAuth.
    pub fn confirm_auth(&mut self, proved: Option<&station::Callsign>) -> Vec<Response> {
        match proved {
            Some(operator) => {
                self.state = State::Authenticated { operator: operator.clone() };
                vec![Response::Reply("281 Authentication accepted".into())]
            }
            None => vec![Response::Reply("481 Authentication rejected".into())],
        }
    }

    fn handle_group(&mut self, group_name: &str) -> Vec<Response> {
        if group_name.is_empty() {
            return vec![Response::Reply("501 Group name required".into())];
        }
        self.current_group = Some(group_name.to_ascii_lowercase());
        self.current_article = None;
        self.article_ids.clear();
        vec![Response::FetchGroup(group_name.to_ascii_lowercase())]
    }

    fn handle_article(&self, arg: &str, parts: ArticleParts) -> Vec<Response> {
        if self.current_group.is_none() {
            return vec![Response::Reply("412 No newsgroup selected".into())];
        }

        let article_num = if arg.is_empty() {
            self.current_article.unwrap_or(0)
        } else {
            arg.parse().unwrap_or(0)
        };

        if article_num == 0 || article_num > self.article_ids.len() {
            return vec![Response::Reply("423 No such article number".into())];
        }

        let msg_id = self.article_ids[article_num - 1];
        vec![Response::FetchArticle { msg_id, parts, article_num }]
    }

    fn handle_stat(&self, arg: &str) -> Vec<Response> {
        if self.current_group.is_none() {
            return vec![Response::Reply("412 No newsgroup selected".into())];
        }

        let article_num: usize = if arg.is_empty() {
            self.current_article.unwrap_or(0)
        } else {
            arg.parse().unwrap_or(0)
        };

        if article_num == 0 || article_num > self.article_ids.len() {
            return vec![Response::Reply("423 No such article number".into())];
        }

        let msg_id = self.article_ids[article_num - 1];
        vec![Response::Reply(format!(
            "223 {} <{}@{}> article exists",
            article_num,
            msg_id,
            self.node_id.to_ascii_lowercase(),
        ))]
    }

    fn handle_xover(&self, range: &str) -> Vec<Response> {
        if self.current_group.is_none() {
            return vec![Response::Reply("412 No newsgroup selected".into())];
        }

        let category = match &self.current_group {
            Some(g) => super::groups::group_to_category(g).unwrap_or_default(),
            None => return vec![Response::Reply("412 No newsgroup selected".into())],
        };

        // Parse range: "1-10" or "1-" or just "1"
        let (low, high) = if range.contains('-') {
            let parts: Vec<&str> = range.split('-').collect();
            let lo: message::Id = parts[0].parse().unwrap_or(message::Id(0));
            let hi: message::Id = if parts.len() > 1 && !parts[1].is_empty() {
                parts[1].parse().unwrap_or(message::Id(u32::MAX))
            } else {
                message::Id(u32::MAX)
            };
            (lo, hi)
        } else if range.is_empty() {
            (message::Id(0), message::Id(u32::MAX))
        } else {
            let n: message::Id = range.parse().unwrap_or(message::Id(0));
            (n, n)
        };

        vec![Response::FetchXover { category, low, high }]
    }

    fn handle_post(&mut self) -> Vec<Response> {
        if !matches!(self.state, State::Authenticated { .. }) {
            return vec![Response::Reply("480 Authentication required".into())];
        }
        self.post_lines = Some(Vec::new());
        vec![Response::Reply("340 Send article to be posted".into())]
    }

    fn handle_listgroup(&mut self, group_arg: &str) -> Vec<Response> {
        if group_arg.is_empty() {
            return if let Some(group) = self.current_group.clone() {
                vec![Response::FetchGroup(group)]
            } else {
                vec![Response::Reply("412 No newsgroup selected".into())]
            };
        }

        // Switch to the specified group (same as GROUP command)
        self.current_group = Some(group_arg.to_ascii_lowercase());
        self.current_article = None;
        self.article_ids.clear();
        vec![Response::FetchGroup(group_arg.to_ascii_lowercase())]
    }

    fn handle_xhdr(&self, header: &str, _range: &str) -> Vec<Response> {
        if self.current_group.is_none() {
            return vec![Response::Reply("412 No newsgroup selected".into())];
        }
        vec![
            Response::Reply(format!("221 Header follows for {header}")),
            Response::MultiLine(Vec::new()),
        ]
    }

    fn finish_post(&self, lines: Vec<String>) -> Vec<Response> {
        // Parse headers and body
        let mut newsgroups = String::new();
        let mut subject = String::new();
        let mut in_headers = true;
        let mut body_lines = Vec::new();

        for line in &lines {
            if in_headers {
                if line.is_empty() {
                    in_headers = false;
                    continue;
                }
                let upper = line.to_ascii_uppercase();
                if upper.starts_with("NEWSGROUPS:") {
                    newsgroups = line[11..].trim().to_string();
                } else if upper.starts_with("SUBJECT:") {
                    subject = line[8..].trim().to_string();
                }
            } else {
                body_lines.push(line.as_str());
            }
        }

        let category = super::groups::group_to_category(&newsgroups)
            .unwrap_or_else(|| newsgroups.to_ascii_uppercase());

        let from = match &self.state {
            State::Authenticated { operator } => operator.to_string(),
            _ => "ANONYMOUS".into(),
        };

        vec![Response::PostMessage { category, subject, body: body_lines.join("\n"), from }]
    }

    /// NEWNEWS wildmat date time — list article IDs newer than date/time.
    fn handle_newnews(&self, wildmat: &str, date_time: &str) -> Vec<Response> {
        if wildmat.is_empty() || date_time.is_empty() {
            return vec![Response::Reply("501 Syntax: NEWNEWS wildmat date time".into())];
        }
        // date_time is "YYYYMMDD HHMMSS" or "YYMMDD HHMMSS" (combined from splitn)
        let dt_parts: Vec<&str> = date_time.splitn(2, ' ').collect();
        let date_str = dt_parts[0];
        let time_str = if dt_parts.len() > 1 { dt_parts[1] } else { "000000" };
        let since_unix = parse_nntp_datetime(date_str, time_str).unwrap_or(0);
        vec![Response::FetchNewNews { wildmat: wildmat.to_string(), since_unix }]
    }
}

/// Get the current Unix timestamp in seconds.
fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Convert a Unix timestamp to NNTP DATE format: YYYYMMDDHHMMSS.
fn format_nntp_date(unix_secs: u64) -> String {
    match jiff::Timestamp::from_second(unix_secs as i64) {
        Ok(ts) => ts.to_zoned(jiff::tz::TimeZone::UTC).strftime("%Y%m%d%H%M%S").to_string(),
        Err(_) => "19700101000000".to_string(),
    }
}

/// Parse NNTP date/time arguments into Unix timestamp.
///
/// Handles both YYMMDD HHMMSS and YYYYMMDD HHMMSS formats (RFC 3977).
/// The `date_str` is combined from the two args: "YYMMDD" or "YYYYMMDD"
/// and `time_str` is "HHMMSS". Actually NEWNEWS puts wildmat as arg1 and
/// "date time" as arg2, so we need to handle the combined string.
fn parse_nntp_datetime(date_str: &str, time_str: &str) -> Option<u64> {
    // date_str might be "YYYYMMDD HHMMSS" combined, or split across args
    let (date, time) = if date_str.len() >= 14 {
        // Combined YYYYMMDDHHMMSS
        (&date_str[..8], &date_str[8..14])
    } else if date_str.len() == 8 && time_str.len() >= 6 {
        // Split: YYYYMMDD HHMMSS
        (date_str, &time_str[..6])
    } else if date_str.len() == 6 && time_str.len() >= 6 {
        // Legacy: YYMMDD HHMMSS
        (date_str, &time_str[..6])
    } else {
        return None;
    };

    let year: u64 = if date.len() == 8 {
        date[..4].parse().ok()?
    } else {
        let yy: u64 = date[..2].parse().ok()?;
        if yy >= 70 { 1900 + yy } else { 2000 + yy }
    };
    let month: u32 = date[date.len() - 4..date.len() - 2].parse().ok()?;
    let day: u32 = date[date.len() - 2..].parse().ok()?;
    let hours: u32 = time[..2].parse().ok()?;
    let minutes: u32 = time[2..4].parse().ok()?;
    let seconds: u32 = time[4..6].parse().ok()?;

    let dt = jiff::civil::date(year as i16, month as i8, day as i8)
        .at(hours as i8, minutes as i8, seconds as i8, 0)
        .to_zoned(jiff::tz::TimeZone::UTC)
        .ok()?;
    Some(dt.timestamp().as_second() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::who;

    fn make_session() -> Session {
        let mut s = Session::new("N7LEM");
        s.on_connect();
        s
    }

    fn make_auth_session() -> Session {
        let mut s = make_session();
        s.process_line("AUTHINFO USER sysop");
        let actions = s.process_line("AUTHINFO PASS secret");
        match &actions[0] {
            Response::VerifyAuth { call, .. } => {
                s.confirm_auth(Some(&who(call)));
            }
            _ => panic!("expected VerifyAuth"),
        }
        s
    }

    fn make_group_session() -> Session {
        let mut s = make_session();
        s.process_line("GROUP bbs.wx");
        s.set_article_ids(vec![message::Id(10), message::Id(20), message::Id(30)]);
        s
    }

    #[test]
    fn greeting() {
        let mut session = Session::new("N7LEM");
        let actions = session.on_connect();
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::Reply(s) => {
                assert!(s.starts_with("200"));
                assert!(s.contains("N7LEM"));
            }
            _ => panic!("expected Reply"),
        }
    }

    #[test]
    fn mode_reader() {
        let mut session = make_session();
        let actions = session.process_line("MODE READER");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("200")),
            _ => panic!("expected 200"),
        }
    }

    #[test]
    fn group_valid() {
        let mut session = make_session();
        let actions = session.process_line("GROUP bbs.wx");
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::FetchGroup(g) => assert_eq!(g, "bbs.wx"),
            _ => panic!("expected FetchGroup"),
        }
        assert_eq!(session.current_group(), Some("bbs.wx"));
    }

    #[test]
    fn group_empty_name() {
        let mut session = make_session();
        let actions = session.process_line("GROUP");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("501")),
            _ => panic!("expected 501"),
        }
    }

    #[test]
    fn article_full() {
        let mut session = make_group_session();
        let actions = session.process_line("ARTICLE 2");
        match &actions[0] {
            Response::FetchArticle { msg_id, parts, article_num } => {
                assert_eq!(*msg_id, message::Id(20));
                assert_eq!(*parts, ArticleParts::Full);
                assert_eq!(*article_num, 2);
            }
            _ => panic!("expected FetchArticle"),
        }
    }

    #[test]
    fn head() {
        let mut session = make_group_session();
        let actions = session.process_line("HEAD 1");
        match &actions[0] {
            Response::FetchArticle { msg_id, parts, article_num } => {
                assert_eq!(*msg_id, message::Id(10));
                assert_eq!(*parts, ArticleParts::Head);
                assert_eq!(*article_num, 1);
            }
            _ => panic!("expected FetchArticle"),
        }
    }

    #[test]
    fn body() {
        let mut session = make_group_session();
        let actions = session.process_line("BODY 3");
        match &actions[0] {
            Response::FetchArticle { msg_id, parts, article_num } => {
                assert_eq!(*msg_id, message::Id(30));
                assert_eq!(*parts, ArticleParts::Body);
                assert_eq!(*article_num, 3);
            }
            _ => panic!("expected FetchArticle"),
        }
    }

    #[test]
    fn article_no_group() {
        let mut session = make_session();
        let actions = session.process_line("ARTICLE 1");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("412")),
            _ => panic!("expected 412"),
        }
    }

    #[test]
    fn stat() {
        let mut session = make_group_session();
        let actions = session.process_line("STAT 2");
        match &actions[0] {
            Response::Reply(s) => {
                assert!(s.starts_with("223"));
                assert!(s.contains("20")); // msg_id
            }
            _ => panic!("expected 223"),
        }
    }

    #[test]
    fn stat_no_group() {
        let mut session = make_session();
        let actions = session.process_line("STAT 1");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("412")),
            _ => panic!("expected 412"),
        }
    }

    #[test]
    fn list() {
        let mut session = make_session();
        let actions = session.process_line("LIST");
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], Response::ListActive));
    }

    #[test]
    fn xover() {
        let mut session = make_group_session();
        let actions = session.process_line("XOVER 1-10");
        match &actions[0] {
            Response::FetchXover { category, low, high } => {
                assert_eq!(category, "WX");
                assert_eq!(*low, message::Id(1));
                assert_eq!(*high, message::Id(10));
            }
            _ => panic!("expected FetchXover"),
        }
    }

    #[test]
    fn xover_open_range() {
        let mut session = make_group_session();
        let actions = session.process_line("XOVER 5-");
        match &actions[0] {
            Response::FetchXover { low, high, .. } => {
                assert_eq!(*low, message::Id(5));
                assert_eq!(*high, message::Id(u32::MAX));
            }
            _ => panic!("expected FetchXover"),
        }
    }

    #[test]
    fn newgroups() {
        let mut session = make_session();
        let actions = session.process_line("NEWGROUPS 20240101 000000");
        assert!(matches!(actions[0], Response::ListActive));
    }

    #[test]
    fn post_requires_auth() {
        let mut session = make_session();
        let actions = session.process_line("POST");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("480")),
            _ => panic!("expected 480"),
        }
    }

    #[test]
    fn post_flow() {
        let mut session = make_auth_session();
        let actions = session.process_line("POST");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("340")),
            _ => panic!("expected 340"),
        }

        // Send article
        assert!(session.process_line("Newsgroups: bbs.wx").is_empty());
        assert!(session.process_line("Subject: Weather Report").is_empty());
        assert!(session.process_line("").is_empty());
        assert!(session.process_line("Sunny skies today").is_empty());

        let actions = session.process_line(".");
        // State machine produces PostMessage only — reply generated by server
        // based on actual forwarding outcome.
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::PostMessage { category, subject, body, from } => {
                assert_eq!(category, "WX");
                assert_eq!(subject, "Weather Report");
                assert_eq!(body, "Sunny skies today");
                assert_eq!(from, "SYSOP");
            }
            _ => panic!("expected PostMessage"),
        }
    }

    #[test]
    fn authinfo_flow() {
        let mut session = make_session();
        let actions = session.process_line("AUTHINFO USER myuser");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("381")),
            _ => panic!("expected 381"),
        }

        let actions = session.process_line("AUTHINFO PASS mypass");
        match &actions[0] {
            Response::VerifyAuth { call, password } => {
                assert_eq!(call, "MYUSER");
                assert_eq!(password, "mypass");
            }
            _ => panic!("expected VerifyAuth"),
        }

        let actions = session.confirm_auth(Some(&who("MYUSER")));
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("281")),
            _ => panic!("expected 281"),
        }
        assert!(matches!(session.state(), State::Authenticated { .. }));
    }

    #[test]
    fn authinfo_rejected() {
        let mut session = make_session();
        session.process_line("AUTHINFO USER myuser");
        let actions = session.process_line("AUTHINFO PASS badpass");
        match &actions[0] {
            Response::VerifyAuth { .. } => {}
            _ => panic!("expected VerifyAuth"),
        }
        let actions = session.confirm_auth(None);
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("481")),
            _ => panic!("expected 481"),
        }
        assert!(matches!(session.state(), State::Connected));
    }

    #[test]
    fn quit() {
        let mut session = make_session();
        let actions = session.process_line("QUIT");
        assert_eq!(actions.len(), 2);
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("205")),
            _ => panic!("expected 205"),
        }
        assert_eq!(actions[1], Response::Close);
    }

    #[test]
    fn unknown_command() {
        let mut session = make_session();
        let actions = session.process_line("BOGUS");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("500")),
            _ => panic!("expected 500"),
        }
    }

    #[test]
    fn article_out_of_range() {
        let mut session = make_group_session();
        let actions = session.process_line("ARTICLE 99");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("423")),
            _ => panic!("expected 423"),
        }
    }

    // --- New NNTP command tests ---

    #[test]
    fn date_returns_111() {
        let mut session = make_session();
        let actions = session.process_line("DATE");
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::Reply(s) => {
                assert!(s.starts_with("111"), "expected 111, got: {}", s);
                // The timestamp should be 14 digits after "111 "
                let ts = &s[4..];
                assert_eq!(ts.len(), 14, "timestamp length: {}", ts.len());
                assert!(ts.chars().all(|c| c.is_ascii_digit()));
            }
            _ => panic!("expected Reply"),
        }
    }

    #[test]
    fn listgroup_with_selected_group() {
        let mut session = make_group_session();
        let actions = session.process_line("LISTGROUP");
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::FetchGroup(g) => assert_eq!(g, "bbs.wx"),
            _ => panic!("expected FetchGroup"),
        }
    }

    #[test]
    fn listgroup_with_arg() {
        let mut session = make_session();
        let actions = session.process_line("LISTGROUP bbs.dx");
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::FetchGroup(g) => assert_eq!(g, "bbs.dx"),
            _ => panic!("expected FetchGroup"),
        }
        assert_eq!(session.current_group(), Some("bbs.dx"));
    }

    #[test]
    fn listgroup_no_group_returns_412() {
        let mut session = make_session();
        let actions = session.process_line("LISTGROUP");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("412")),
            _ => panic!("expected 412"),
        }
    }

    #[test]
    fn xhdr_returns_221() {
        let mut session = make_group_session();
        let actions = session.process_line("XHDR subject 1-10");
        assert!(!actions.is_empty());
        match &actions[0] {
            Response::Reply(s) => {
                assert!(s.starts_with("221"), "got: {}", s);
                assert!(s.contains("subject"));
            }
            _ => panic!("expected 221"),
        }
    }

    #[test]
    fn xhdr_no_group_returns_412() {
        let mut session = make_session();
        let actions = session.process_line("XHDR subject 1-10");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("412")),
            _ => panic!("expected 412"),
        }
    }

    #[test]
    fn format_nntp_date_epoch() {
        assert_eq!(format_nntp_date(0), "19700101000000");
    }

    fn ymd_hms_to_unix(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> u64 {
        jiff::civil::date(y as i16, mo as i8, d as i8)
            .at(h as i8, mi as i8, s as i8, 0)
            .to_zoned(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_second() as u64
    }

    #[test]
    fn parse_nntp_datetime_yyyymmdd() {
        let ts = parse_nntp_datetime("20240615", "123000").unwrap();
        assert_eq!(ts, ymd_hms_to_unix(2024, 6, 15, 12, 30, 0));
    }

    #[test]
    fn parse_nntp_datetime_yymmdd() {
        let ts = parse_nntp_datetime("240615", "000000").unwrap();
        assert_eq!(ts, ymd_hms_to_unix(2024, 6, 15, 0, 0, 0));
    }

    #[test]
    fn parse_nntp_datetime_legacy_yy() {
        let ts = parse_nntp_datetime("990101", "000000").unwrap();
        assert_eq!(ts, ymd_hms_to_unix(1999, 1, 1, 0, 0, 0));
    }

    #[test]
    fn newnews_produces_fetch() {
        let mut session = make_session();
        let actions = session.process_line("NEWNEWS bbs.* 20240101 000000");
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Response::FetchNewNews { wildmat, since_unix } => {
                assert_eq!(wildmat, "bbs.*");
                assert!(*since_unix > 0);
            }
            _ => panic!("expected FetchNewNews, got: {:?}", actions[0]),
        }
    }

    #[test]
    fn newnews_missing_args() {
        let mut session = make_session();
        let actions = session.process_line("NEWNEWS");
        match &actions[0] {
            Response::Reply(s) => assert!(s.starts_with("501"), "got: {}", s),
            _ => panic!("expected 501"),
        }
    }
}
