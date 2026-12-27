// SPDX-License-Identifier: ISC

//! NNTP TCP server — async wiring for the NNTP state machine.

use std::ops::ControlFlow;
use std::time::Duration;

use bstr::BString;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use internet_utils::wire;
use internet_utils::{percent, rfc822};
use urf::station;
use urf_mail::message;

use internet_utils::serve::Error;
use internet_utils::serve::Lines;
use messagesd_client::Refusal;
use messagesd_client::message::Requester;
use userd_client::{Checked, PasswordLogin, auth};

use super::article;
use super::groups::{self, Group, GroupInfo};
use super::session::{
    Article, ArticleParts, GroupList, Listing, Posting, Response, Session, TOO_LARGE,
};
use super::wildmat::Wildmat;

const SILENCE: Duration = Duration::from_secs(180);

pub const UNAVAILABLE: &str = "400 Service not available";
const TOO_MANY_FAILED: &str = "400 Too many failed logins";

pub async fn serve<S>(
    stream: S,
    auth: &auth::AuthService,
    home: &rfc822::Station,
    messages: &messagesd_client::message::Handle,
) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut conn = Connection {
        clock: urf::time::Clock::system(),
        lines: Lines::new(stream, SILENCE),
        session: Session::new(home.id),
        password_login: PasswordLogin::new(auth.clone(), "NNTP"),
        home,
        messages,
        requester: Requester::Anonymous,
    };
    let greeting = conn.session.on_connect();
    conn.line(&greeting).await?;

    while let Some(result) = conn.lines.next().await {
        let line = result?;
        for action in conn.session.process_line(&line, conn.clock.now()) {
            if conn.respond(action).await?.is_break() {
                return Ok(conn.lines.flush().await?);
            }
        }
    }
    Ok(())
}

struct Connection<'a, S> {
    clock: urf::time::Clock,
    lines: Lines<S>,
    session: Session,
    password_login: PasswordLogin,
    home: &'a rfc822::Station,
    messages: &'a messagesd_client::message::Handle,
    requester: Requester,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<'_, S> {
    async fn line(&mut self, text: &str) -> Result<(), std::io::Error> {
        self.lines.line(text).await
    }

    async fn dot(&mut self) -> Result<(), std::io::Error> {
        self.lines.dot().await
    }

    async fn loaded<T>(
        &mut self,
        result: Result<T, messagesd_client::Error>,
    ) -> Result<Option<T>, Error> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(e) => {
                fault(self.lines.stream(), e).await?;
                Ok(None)
            }
        }
    }

    async fn respond(&mut self, response: Response) -> Result<ControlFlow<()>, Error> {
        match response {
            Response::Reply(text) => self.line(&text).await?,
            Response::RefuseLogin(text) => {
                let next = self.password_login.refuse().await;
                return self.refuse_login(&text, next).await;
            }
            Response::VerifyAuth { call, password } => {
                return self.verify_auth(&call, &password).await;
            }
            Response::FetchGroup(group) => self.fetch_group(&group).await?,
            Response::FetchArticle { msg_id, parts, article_num } => {
                self.fetch_article(msg_id, parts, article_num).await?;
            }
            Response::FetchRange { group, low, high, listing } => {
                self.fetch_range(&group, low..=high, &listing).await?;
            }
            Response::FetchListing { msg_id, listing } => {
                self.fetch_listing(msg_id, &listing).await?;
            }
            Response::PostMessage(posting) => self.post(*posting).await?,
            Response::ListGroups { list, wildmat } => self.list_groups(list, &wildmat).await?,
            Response::FetchNewNews { wildmat, since } => self.new_news(&wildmat, since).await?,
            Response::Close => return Ok(ControlFlow::Break(())),
        }
        Ok(ControlFlow::Continue(()))
    }

    async fn verify_auth(
        &mut self,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<ControlFlow<()>, Error> {
        match self.password_login.check(operator, password).await {
            Checked::LoggedIn(login) => {
                self.requester = Requester::logged_in(*operator, login.roles);
                self.lines.line(self.session.confirm_auth(Some(operator))).await?;
                Ok(ControlFlow::Continue(()))
            }
            Checked::Refused(next) => {
                let refused = self.session.confirm_auth(None);
                self.refuse_login(refused, next).await
            }
            Checked::Unanswered => {
                self.line(UNAVAILABLE).await?;
                Ok(ControlFlow::Break(()))
            }
        }
    }

    async fn refuse_login(
        &mut self,
        answer: &str,
        next: ControlFlow<()>,
    ) -> Result<ControlFlow<()>, Error> {
        self.line(if next.is_break() { TOO_MANY_FAILED } else { answer }).await?;
        Ok(next)
    }

    async fn fetch_group(&mut self, group: &Group) -> Result<(), Error> {
        log::debug!("NNTP: GROUP {}", group.name);
        let listed = self
            .messages
            .list_bulletins(
                group.category.as_bstr(),
                message::Id(0),
                messagesd_client::message::LIST_LIMIT,
            )
            .await;
        let Some(entries) = self.loaded(listed).await? else { return Ok(()) };
        let selected = self.selected(&group.name, &entries);
        Ok(self.line(&selected).await?)
    }

    fn selected(&mut self, group: &str, entries: &[message::Entry]) -> String {
        let articles: Vec<Article> = entries
            .iter()
            .map(|entry| Article { number: entry.name.number, id: entry.header.id })
            .collect();
        let low = articles.first().map_or(0, |article| article.number.get());
        let high = articles.last().map_or(0, |article| article.number.get());
        let selected = format!("211 {} {low} {high} {group}", articles.len());
        self.session.set_articles(articles);
        selected
    }

    async fn header(
        &self,
        id: message::Id,
    ) -> Result<Option<(message::Header, String)>, messagesd_client::Error> {
        let found = unless_absent(self.messages.get_header(id, self.requester).await)?;
        let Some(header) = found else { return Ok(None) };
        let group = groups::category(&header).and_then(Group::of);
        Ok(group.map(|group| (header, group.name)))
    }

    async fn read_article<'a>(
        &'a self,
        header: &'a message::Header,
        group: &'a str,
    ) -> Result<Option<article::Article<'a>>, messagesd_client::Error> {
        let found = unless_absent(self.messages.read_body(header.id, self.requester).await)?;
        Ok(found.map(|body| article::Article::new(header, group, self.home, &body)))
    }

    async fn article(
        &self,
        id: message::Id,
    ) -> Result<Option<(String, BString)>, messagesd_client::Error> {
        let Some((header, group)) = self.header(id).await? else { return Ok(None) };
        let Some(article) = self.read_article(&header, &group).await? else { return Ok(None) };
        let files = self.messages.read_attachments(&header, self.requester).await?;
        Ok(Some((article.headers(), article.text(&files))))
    }

    async fn listing_line(
        &self,
        number: &str,
        header: &message::Header,
        group: &str,
        listing: &Listing,
    ) -> Result<Option<String>, messagesd_client::Error> {
        match listing {
            Listing::Numbers => Ok(Some(number.to_owned())),
            Listing::Over | Listing::Xover => {
                let article = self.read_article(header, group).await?;
                Ok(article.map(|article| article.overview_line(number)))
            }
            Listing::Hdr(name) | Listing::Xhdr(name) => {
                let article = self.read_article(header, group).await?;
                Ok(article.map(|article| format!("{number} {}", article.field(name))))
            }
        }
    }

    async fn listing_lines(
        &self,
        entries: &[message::Entry],
        group: &str,
        listing: &Listing,
    ) -> Result<Vec<String>, messagesd_client::Error> {
        let mut lines = Vec::new();
        for entry in entries {
            let number = entry.name.number.to_string();
            lines.extend(self.listing_line(&number, &entry.header, group, listing).await?);
        }
        Ok(lines)
    }

    async fn fetch_article(
        &mut self,
        id: message::Id,
        parts: ArticleParts,
        article_num: u32,
    ) -> Result<(), Error> {
        let found = self.article(id).await;
        let (hdrs, body) = match self.loaded(found).await? {
            Some(Some(found)) => found,
            Some(None) if article_num == 0 => return Ok(self.line("430 No such article").await?),
            Some(None) => return Ok(self.line("423 No such article number").await?),
            None => return Ok(()),
        };
        let (status_code, text) = match parts {
            ArticleParts::Full => (220, "article"),
            ArticleParts::Head => (221, "article"),
            ArticleParts::Body => (222, "article"),
            ArticleParts::Status => (223, "article exists"),
        };
        let msg_id_str = rfc822::message_id(id, &self.home.id);
        self.line(&format!("{status_code} {article_num} {msg_id_str} {text}")).await?;
        match parts {
            ArticleParts::Full => {
                self.line(&hdrs).await?;
                wire::write_dot_stuffed(self.lines.stream(), &body).await?;
            }
            ArticleParts::Head => {
                self.lines.stream().write_all(hdrs.as_bytes()).await?;
                self.dot().await?;
            }
            ArticleParts::Body => wire::write_dot_stuffed(self.lines.stream(), &body).await?,
            ArticleParts::Status => {}
        }
        Ok(())
    }

    async fn fetch_listing(&mut self, id: message::Id, listing: &Listing) -> Result<(), Error> {
        let found = self.header(id).await;
        let Some(found) = self.loaded(found).await? else { return Ok(()) };
        let Some((header, group)) = found else {
            return Ok(self.line("430 No such article").await?);
        };
        let number = match listing {
            Listing::Xhdr(_) => rfc822::message_id(id, &self.home.id),
            _ => "0".to_owned(),
        };
        let line = self.listing_line(&number, &header, &group, listing).await;
        let Some(line) = self.loaded(line).await? else { return Ok(()) };
        let Some(line) = line else {
            return Ok(self.line("430 No such article").await?);
        };
        let status = self.listing_status(listing, &group, &[]);
        self.line(&status).await?;
        self.line(&line).await?;
        Ok(self.dot().await?)
    }

    fn listing_status(
        &mut self,
        listing: &Listing,
        group: &str,
        entries: &[message::Entry],
    ) -> String {
        match listing {
            Listing::Numbers => format!("{} list follows", self.selected(group, entries)),
            Listing::Over | Listing::Xover => "224 Overview information follows".to_owned(),
            Listing::Hdr(_) => "225 Headers follow".to_owned(),
            Listing::Xhdr(name) => format!("221 Header follows for {name}"),
        }
    }

    async fn fetch_range(
        &mut self,
        group: &Group,
        range: std::ops::RangeInclusive<u32>,
        listing: &Listing,
    ) -> Result<(), Error> {
        let listed = self
            .messages
            .list_bulletins(
                group.category.as_bstr(),
                message::Id(0),
                messagesd_client::message::LIST_LIMIT,
            )
            .await;
        let Some(entries) = self.loaded(listed).await? else { return Ok(()) };
        let status = self.listing_status(listing, &group.name, &entries);
        let mut in_range = entries;
        in_range.retain(|entry| range.contains(&entry.name.number.get()));
        let lines = self.listing_lines(&in_range, &group.name, listing).await;
        let Some(lines) = self.loaded(lines).await? else { return Ok(()) };
        if lines.is_empty()
            && let Some(refusal) = none_listed(listing)
        {
            return Ok(self.line(refusal).await?);
        }
        self.line(&status).await?;
        for line in &lines {
            self.line(line).await?;
        }
        Ok(self.dot().await?)
    }

    async fn post(&mut self, posting: Posting) -> Result<(), Error> {
        let Posting { categories, message_id, subject, body, attachments, from } = posting;
        log::debug!("NNTP: POST to {categories:?} from {from:?} subject={subject:?}");
        let posted_at = self.clock.now();
        let body = bytes::Bytes::from(Vec::from(body));
        let mut answer = "240 Article posted successfully";
        let from = message::Originator::Station(from);
        for category in categories {
            let dst = message::Destination::Station { to: category, at: None };
            let bid = internet_utils::bid::of(
                message::Origin::Nntp,
                &self.home.id,
                &from,
                &dst,
                posted_at,
                message_id.as_deref(),
            );
            let delivery = urf_mail::Delivery {
                msg_type: message::Type::Bulletin,
                from: from.clone(),
                dst,
                bid: Some(bid),
                subject: subject.clone(),
                body: body.clone(),
                attachments: attachments.clone(),
            };
            match internet_utils::bid::stored(self.messages, delivery).await {
                Ok(()) => {}
                Err(e) if e.is_too_large() => {
                    answer = TOO_LARGE;
                    break;
                }
                Err(e) => {
                    log::error!("NNTP: failed to store the posted article: {e}");
                    answer = "441 Posting failed - local error";
                }
            }
        }
        Ok(self.line(answer).await?)
    }

    async fn list_groups(&mut self, list: GroupList, wildmat: &Wildmat) -> Result<(), Error> {
        let categories = self.messages.categories(None).await;
        let Some(categories) = self.loaded(categories).await? else { return Ok(()) };
        let status = match list {
            GroupList::Active => "215 List of newsgroups follows",
            GroupList::New => "231 List of new newsgroups follows",
            GroupList::Descriptions => "215 Descriptions of newsgroups follow",
        };
        self.line(status).await?;
        for GroupInfo { group, low, high } in groups::list_active_groups(&categories) {
            if !wildmat.matches(&group.name) {
                continue;
            }
            let line = match list {
                GroupList::Active | GroupList::New => format!("{} {high} {low} y", group.name),
                GroupList::Descriptions => {
                    let category =
                        percent::encode(&group.category, |octet| octet.is_ascii_graphic());
                    format!("{}\tBulletins to {category}", group.name)
                }
            };
            self.line(&line).await?;
        }
        Ok(self.dot().await?)
    }

    async fn new_news(&mut self, wildmat: &Wildmat, since: jiff::Timestamp) -> Result<(), Error> {
        let listed = self.messages.bulletins_since(since, message::Id(0)).await;
        let Some(headers) = self.loaded(listed).await? else { return Ok(()) };
        self.line("230 List of new articles follows").await?;
        for hdr in headers {
            let Some(group) = groups::category(&hdr).and_then(Group::of) else { continue };
            if wildmat.matches(&group.name) {
                self.line(&rfc822::message_id(hdr.id, &self.home.id)).await?;
            }
        }
        Ok(self.dot().await?)
    }
}

fn unless_absent<T>(
    found: Result<T, messagesd_client::Error>,
) -> Result<Option<T>, messagesd_client::Error> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(messagesd_client::Error::Refused(Refusal::NotFound(_) | Refusal::NotYours(_))) => {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn none_listed(listing: &Listing) -> Option<&'static str> {
    match listing {
        Listing::Numbers => None,
        Listing::Over | Listing::Hdr(_) => Some("423 No articles in that range"),
        Listing::Xover | Listing::Xhdr(_) => Some("420 No article(s) selected"),
    }
}

async fn fault<S: AsyncWrite + Unpin>(
    stream: &mut S,
    e: messagesd_client::Error,
) -> Result<(), std::io::Error> {
    log::error!("NNTP store error: {e}");
    stream.write_all(b"403 Internal fault\r\n").await
}

#[cfg(test)]
mod tests {
    use bstr::ByteSlice as _;

    use super::*;
    use urf_mail::message::testing::{recipient, sender};

    #[tokio::test]
    async fn nntp_stores_the_bid_at_the_connection_time() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (stream, _peer) = tokio::io::duplex(4096);
        let mut conn = Connection {
            clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 500_000_000)),
            lines: Lines::new(stream, SILENCE),
            session: Session::new(ts.my_id),
            requester: Requester::Anonymous,
            password_login: PasswordLogin::new(ts.users.auth.clone(), "NNTP"),
            home: &ts.home,
            messages: &ts.messagesd.messages,
        };
        conn.post(Posting {
            categories: vec![recipient("WX")],
            message_id: None,
            subject: "Clock".into(),
            body: "A bulletin".into(),
            attachments: Vec::new(),
            from: sender("W1AW"),
        })
        .await
        .unwrap();
        let headers = ts.store.messages.all_headers().unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].bid.as_bstr(), "NNTPYSQM01TS");
    }

    #[tokio::test]
    async fn an_article_posted_again_with_its_message_id_is_accepted_and_stored_once_in_each_group()
    {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (stream, mut client) = tokio::io::duplex(4096);
        let mut conn = Connection {
            clock: urf::time::Clock::system(),
            lines: Lines::new(stream, SILENCE),
            session: Session::new(ts.my_id),
            requester: Requester::Anonymous,
            password_login: PasswordLogin::new(ts.users.auth.clone(), "NNTP"),
            home: &ts.home,
            messages: &ts.messagesd.messages,
        };
        for second in [1_700_000_000, 1_700_000_060] {
            conn.clock = urf::time::Clock::fixed(jiff::Timestamp::from_second(second).unwrap());
            conn.post(Posting {
                categories: vec![recipient("WX"), recipient("ALL")],
                message_id: Some("one@client.example".into()),
                subject: "Again".into(),
                body: "A bulletin".into(),
                attachments: Vec::new(),
                from: sender("SYSOP"),
            })
            .await
            .unwrap();
        }
        drop(conn);

        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        assert_eq!(said, "240 Article posted successfully\r\n".repeat(2));
        let mut bids: Vec<String> = ts
            .store
            .messages
            .all_headers()
            .unwrap()
            .iter()
            .map(|header| header.bid.to_string())
            .collect();
        bids.sort_unstable();
        assert_eq!(bids, ["NNTPA33VP9Z9", "NNTPQTY1V731"]);
    }

    #[tokio::test]
    async fn an_article_that_messagesd_refuses_as_too_large_is_441() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (stream, mut client) = tokio::io::duplex(4096);
        let mut conn = Connection {
            clock: urf::time::Clock::system(),
            lines: Lines::new(stream, SILENCE),
            session: Session::new(ts.my_id),
            requester: Requester::Anonymous,
            password_login: PasswordLogin::new(ts.users.auth.clone(), "NNTP"),
            home: &ts.home,
            messages: &ts.messagesd.messages,
        };
        conn.post(Posting {
            categories: vec![recipient("WX")],
            message_id: None,
            subject: "Large".into(),
            body: "a".repeat(67_108_865).into(),
            attachments: Vec::new(),
            from: sender("SYSOP"),
        })
        .await
        .unwrap();
        drop(conn);

        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        assert_eq!(said, "441 Posting failed - article exceeds maximum size\r\n");
        assert_eq!(ts.store.messages.all_headers().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn an_article_with_an_attachment_is_sent_with_it() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let mut new = urf_mail::message::testing::new_message(
            message::Type::Bulletin,
            "N7LEM",
            "WX",
            "Forecast",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        new.attachments = vec![urf_mail::Attachment::octet_stream("map.bin".into(), vec![1, 2])];
        ts.store.messages.create_message(new, "Sunny").unwrap();
        let (near, mut client) = tokio::io::duplex(4096);
        client
            .write_all(b"GROUP bbs.wx\r\nARTICLE 1\r\nHEAD 1\r\nBODY 1\r\nQUIT\r\n")
            .await
            .unwrap();
        serve(near, &ts.users.auth, &ts.home, &ts.messagesd.messages).await.unwrap();
        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        let head = "From: <n7lem@n7lem>\r\n\
                    Newsgroups: bbs.wx\r\n\
                    Subject: Forecast\r\n\
                    Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
                    Message-ID: <1@n7lem>\r\n\
                    Lines: 13\r\n\
                    MIME-Version: 1.0\r\n\
                    Content-Type: multipart/mixed; boundary=\"=_1_n7lem\"\r\n\
                    Content-Transfer-Encoding: 7bit\r\n";
        let body = "--=_1_n7lem\r\n\
                    Content-Type: text/plain; charset=us-ascii\r\n\
                    Content-Transfer-Encoding: 7bit\r\n\
                    \r\n\
                    Sunny\r\n\
                    --=_1_n7lem\r\n\
                    Content-Type: application/octet-stream\r\n\
                    Content-Disposition: attachment; filename=\"map.bin\"\r\n\
                    Content-Transfer-Encoding: base64\r\n\
                    \r\n\
                    AQI=\r\n\
                    \r\n\
                    --=_1_n7lem--\r\n";
        assert_eq!(
            said,
            format!(
                "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
                 211 1 1 1 bbs.wx\r\n\
                 220 1 <1@n7lem> article\r\n\
                 {head}\r\n{body}.\r\n\
                 221 1 <1@n7lem> article\r\n\
                 {head}.\r\n\
                 222 1 <1@n7lem> article\r\n\
                 {body}.\r\n\
                 205 Goodbye\r\n"
            )
        );
    }

    #[tokio::test]
    async fn the_bytes_and_lines_of_an_article_are_those_it_is_sent_with() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let bulletin = urf_mail::message::testing::new_message(
            message::Type::Bulletin,
            "N7LEM",
            "WX",
            "Forecast",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        ts.store.messages.create_message(bulletin.clone(), "one\n.two").unwrap();
        let mut with_a_file = bulletin;
        with_a_file.attachments =
            vec![urf_mail::Attachment::octet_stream("map.bin".into(), vec![0; 100])];
        ts.store.messages.create_message(with_a_file, "Sunny").unwrap();
        assert_eq!(
            converse(
                &ts,
                "GROUP bbs.wx\r\nOVER 1-2\r\nHDR :bytes 1-2\r\nHDR :lines 1-2\r\n\
                 HDR Lines 1-2\r\nHDR Content-Type 1-2\r\nHEAD 2\r\nQUIT\r\n"
            )
            .await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             211 2 1 2 bbs.wx\r\n\
             224 Overview information follows\r\n\
             1\tForecast\t<n7lem@n7lem>\tTue, 14 Nov 2023 22:13:20 +0000\t\
             <1@n7lem>\t\t145\t2\r\n\
             2\tForecast\t<n7lem@n7lem>\tTue, 14 Nov 2023 22:13:20 +0000\t\
             <2@n7lem>\t\t639\t14\r\n\
             .\r\n\
             225 Headers follow\r\n\
             1 145\r\n\
             2 639\r\n\
             .\r\n\
             225 Headers follow\r\n\
             1 2\r\n\
             2 14\r\n\
             .\r\n\
             225 Headers follow\r\n\
             1 2\r\n\
             2 14\r\n\
             .\r\n\
             225 Headers follow\r\n\
             1 \r\n\
             2 multipart/mixed; boundary=\"=_2_n7lem\"\r\n\
             .\r\n\
             221 2 <2@n7lem> article\r\n\
             From: <n7lem@n7lem>\r\n\
             Newsgroups: bbs.wx\r\n\
             Subject: Forecast\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <2@n7lem>\r\n\
             Lines: 14\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=\"=_2_n7lem\"\r\n\
             Content-Transfer-Encoding: 7bit\r\n\
             .\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn the_goodbye_is_flushed_before_the_connection_closes() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (near, mut client) = tokio::io::duplex(4096);
        client.write_all(b"QUIT\r\n").await.unwrap();
        let near = tokio::io::BufWriter::new(near);
        serve(near, &ts.users.auth, &ts.home, &ts.messagesd.messages).await.unwrap();
        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        assert_eq!(said, "200 N7LEM ubb NNTP server ready (posting ok)\r\n205 Goodbye\r\n");
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_silent_for_three_minutes_is_hung_up_on_without_a_word() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (near, mut client) = tokio::io::duplex(4096);
        let start = tokio::time::Instant::now();
        let served = serve(near, &ts.users.auth, &ts.home, &ts.messagesd.messages);
        let served = tokio::time::timeout(std::time::Duration::from_secs(3600), served)
            .await
            .expect("the server gives the client up");
        assert_eq!(served.unwrap_err().to_string(), "the client has sent nothing for 3m");
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(180));
        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        assert_eq!(said, "200 N7LEM ubb NNTP server ready (posting ok)\r\n");
    }

    #[tokio::test(start_paused = true)]
    async fn a_login_that_userd_does_not_answer_within_five_seconds_is_400() {
        use urf::telemetry::testing::{keep_warnings, warnings_about};
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        keep_warnings();
        let (users, _asked) = userd::test_util::client_withholding(&["LogIn"]);
        let (near, mut client) = tokio::io::duplex(4096);
        client
            .write_all(b"AUTHINFO USER G4KLX\r\nAUTHINFO PASS hunter2\r\nQUIT\r\n")
            .await
            .unwrap();
        let asked = tokio::time::Instant::now();
        serve(near, &users.auth, &ts.home, &ts.messagesd.messages).await.unwrap();
        assert_eq!(asked.elapsed(), std::time::Duration::from_secs(5));
        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        assert_eq!(
            said,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             381 Password required\r\n\
             400 Service not available\r\n"
        );
        assert_eq!(
            warnings_about("G4KLX"),
            ["G4KLX cannot be checked: userd did not answer within 5s"]
        );
    }

    async fn failed_logins(typed: &str) -> (String, std::time::Duration) {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let operator = urf::station::testing::who("K1ABC");
        ts.users.auth.set_password(&operator, "hunter2").await.unwrap();
        let (near, mut client) = tokio::io::duplex(4096);
        client.write_all(typed.as_bytes()).await.unwrap();
        let start = tokio::time::Instant::now();
        serve(near, &ts.users.auth, &ts.home, &ts.messagesd.messages).await.unwrap();
        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        (said, start.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn the_fourth_wrong_password_is_answered_after_five_seconds() {
        let typed = "AUTHINFO USER K1ABC\r\nAUTHINFO PASS wrong\r\n".repeat(4) + "QUIT\r\n";
        let (said, took) = failed_logins(&typed).await;
        let refused = "381 Password required\r\n481 Authentication rejected\r\n".repeat(4);
        assert_eq!(
            said,
            format!("200 N7LEM ubb NNTP server ready (posting ok)\r\n{refused}205 Goodbye\r\n")
        );
        assert_eq!(took, std::time::Duration::from_secs(5));
    }

    #[tokio::test(start_paused = true)]
    async fn the_tenth_wrong_password_is_400_and_the_connection_closes() {
        let typed = "AUTHINFO USER K1ABC\r\nAUTHINFO PASS wrong\r\n".repeat(10) + "QUIT\r\n";
        let (said, took) = failed_logins(&typed).await;
        let refused = "381 Password required\r\n481 Authentication rejected\r\n".repeat(9);
        assert_eq!(
            said,
            format!(
                "200 N7LEM ubb NNTP server ready (posting ok)\r\n{refused}\
                 381 Password required\r\n400 Too many failed logins\r\n"
            )
        );
        assert_eq!(took, std::time::Duration::from_secs(105));
    }

    #[tokio::test(start_paused = true)]
    async fn a_login_under_a_name_that_is_no_callsign_counts_as_a_failed_one() {
        let typed = "AUTHINFO USER first.last\r\n".repeat(4) + "QUIT\r\n";
        let (said, took) = failed_logins(&typed).await;
        let refused = "501 first.last is not a callsign\r\n".repeat(4);
        assert_eq!(
            said,
            format!("200 N7LEM ubb NNTP server ready (posting ok)\r\n{refused}205 Goodbye\r\n")
        );
        assert_eq!(took, std::time::Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_login_while_userd_does_not_answer_is_400_and_the_connection_closes() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
        let away = userd_client::Client::at(&nowhere).auth;
        let (near, mut client) = tokio::io::duplex(4096);
        let commands = b"AUTHINFO USER K1ABC\r\nAUTHINFO PASS hunter2\r\nQUIT\r\n";
        client.write_all(commands).await.unwrap();
        serve(near, &away, &ts.home, &ts.messagesd.messages).await.unwrap();
        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        assert_eq!(
            said,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             381 Password required\r\n\
             400 Service not available\r\n"
        );
    }

    #[tokio::test]
    async fn an_article_in_latin_1_with_a_long_line_is_stored_as_it_was_written() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let operator = urf::station::testing::who("K1ABC");
        ts.users.auth.set_password(&operator, "hunter2").await.unwrap();
        let long = "a".repeat(5000);
        let commands = [
            b"AUTHINFO USER K1ABC\r\nAUTHINFO PASS hunter2\r\nPOST\r\n".as_slice(),
            b"Newsgroups: bbs.all\r\nSubject: Menu\r\n",
            b"Content-Type: text/plain; charset=iso-8859-1\r\n\r\n",
            b"caf\xe9\r\n",
            long.as_bytes(),
            b"\r\n.\r\nQUIT\r\n",
        ]
        .concat();
        let (near, mut client) = tokio::io::duplex(4096);
        let messages = &ts.messagesd.messages;
        let server = serve(near, &ts.users.auth, &ts.home, messages);
        let client = async move {
            client.write_all(&commands).await.unwrap();
            let mut said = String::new();
            tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
            said
        };
        let (served, said) = tokio::join!(server, client);
        served.unwrap();
        assert_eq!(
            said,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             381 Password required\r\n\
             281 Authentication accepted\r\n\
             340 Send article to be posted\r\n\
             240 Article posted successfully\r\n\
             205 Goodbye\r\n"
        );
        assert_eq!(
            messages.read_body(message::Id(1), Requester::Station).await.unwrap(),
            [b"caf\xe9\n", long.as_bytes()].concat()
        );
    }

    async fn transcript(commands: &str) -> String {
        let bulletins = [("WX", "Forecast"), ("WX", "Storm warning"), ("WX", "All clear")];
        transcript_over(&bulletins, commands).await
    }

    async fn transcript_over(bulletins: &[(&str, &str)], commands: &str) -> String {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        for (category, subject) in bulletins {
            let new = urf_mail::message::testing::new_message(
                message::Type::Bulletin,
                "N7LEM",
                category,
                subject,
                jiff::Timestamp::constant(1_700_000_000, 0),
            );
            ts.store.messages.create_message(new, "Sunny").unwrap();
        }
        converse(&ts, commands).await
    }

    async fn converse(ts: &testkit::messagesd::TestStation, commands: &str) -> String {
        String::from_utf8(converse_in_octets(ts, commands.as_bytes()).await.into()).unwrap()
    }

    async fn converse_in_octets(ts: &testkit::messagesd::TestStation, commands: &[u8]) -> BString {
        let (near, mut far) = tokio::io::duplex(4096);
        let server = serve(near, &ts.users.auth, &ts.home, &ts.messagesd.messages);
        let client = async move {
            far.write_all(commands).await.unwrap();
            let mut heard = Vec::new();
            tokio::io::AsyncReadExt::read_to_end(&mut far, &mut heard).await.unwrap();
            heard.into()
        };
        let (served, heard) = tokio::join!(server, client);
        served.unwrap();
        heard
    }

    async fn posted_to(ts: &testkit::messagesd::TestStation, groups: &[String]) -> String {
        let newsgroups = groups.join(",");
        let commands = format!(
            "AUTHINFO USER K1ABC\r\nAUTHINFO PASS hunter2\r\nPOST\r\n\
             Newsgroups: {newsgroups}\r\nSubject: Everywhere\r\n\r\nHello\r\n.\r\nQUIT\r\n"
        );
        converse(ts, &commands).await
    }

    #[tokio::test]
    async fn a_post_to_101_groups_is_441_and_not_stored_and_one_to_100_is_stored_in_each() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let operator = urf::station::testing::who("K1ABC");
        ts.users.auth.set_password(&operator, "hunter2").await.unwrap();
        let groups: Vec<String> = (1..=101).map(|number| format!("bbs.wx{number}")).collect();

        assert_eq!(
            posted_to(&ts, &groups).await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             381 Password required\r\n\
             281 Authentication accepted\r\n\
             340 Send article to be posted\r\n\
             441 Posting failed - more than 100 newsgroups of this BBS are named\r\n\
             205 Goodbye\r\n"
        );
        assert_eq!(ts.store.messages.all_headers().unwrap().len(), 0);

        assert_eq!(
            posted_to(&ts, &groups[..100]).await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             381 Password required\r\n\
             281 Authentication accepted\r\n\
             340 Send article to be posted\r\n\
             240 Article posted successfully\r\n\
             205 Goodbye\r\n"
        );
        assert_eq!(ts.store.messages.all_headers().unwrap().len(), 100);
    }

    #[tokio::test]
    async fn listgroup_sends_the_article_numbers_and_a_dot() {
        assert_eq!(
            transcript("LISTGROUP bbs.wx\r\nLISTGROUP bbs.wx 2-\r\nSTAT\r\nQUIT\r\n").await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             211 3 1 3 bbs.wx list follows\r\n\
             1\r\n\
             2\r\n\
             3\r\n\
             .\r\n\
             211 3 1 3 bbs.wx list follows\r\n\
             2\r\n\
             3\r\n\
             .\r\n\
             223 1 <1@n7lem> article exists\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn xhdr_sends_the_field_of_each_article_in_the_range() {
        assert_eq!(
            transcript(
                "GROUP bbs.wx\r\nXHDR subject 2-3\r\nXHDR Message-ID\r\nXHDR X-None 1\r\nQUIT\r\n"
            )
            .await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             211 3 1 3 bbs.wx\r\n\
             221 Header follows for subject\r\n\
             2 Storm warning\r\n\
             3 All clear\r\n\
             .\r\n\
             221 Header follows for Message-ID\r\n\
             1 <1@n7lem>\r\n\
             .\r\n\
             221 Header follows for X-None\r\n\
             1 \r\n\
             .\r\n\
             205 Goodbye\r\n"
        );
    }

    const MIXED: [(&str, &str); 4] =
        [("DX", "Opening"), ("WX", "Forecast"), ("DX", "Closing"), ("WX", "Storm warning")];

    #[tokio::test]
    async fn an_article_number_is_the_number_in_the_group_in_group_list_and_xover() {
        assert_eq!(
            transcript_over(
                &MIXED,
                "GROUP bbs.wx\r\nLIST\r\nNEWGROUPS 20240101 000000\r\nSTAT 2\r\nXOVER\r\n\
                 XOVER 3-\r\nARTICLE 4\r\nQUIT\r\n"
            )
            .await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             211 2 1 2 bbs.wx\r\n\
             215 List of newsgroups follows\r\n\
             bbs.dx 2 1 y\r\n\
             bbs.wx 2 1 y\r\n\
             .\r\n\
             231 List of new newsgroups follows\r\n\
             bbs.dx 2 1 y\r\n\
             bbs.wx 2 1 y\r\n\
             .\r\n\
             223 2 <4@n7lem> article exists\r\n\
             224 Overview information follows\r\n\
             2\tStorm warning\t<n7lem@n7lem>\tTue, 14 Nov 2023 22:13:20 +0000\t\
             <4@n7lem>\t\t146\t1\r\n\
             .\r\n\
             420 No article(s) selected\r\n\
             423 No such article number\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn a_bulletin_to_a_name_with_a_dot_is_in_the_group_with_the_dot_in_hex() {
        let bulletins = [("WX.NE", "Snow"), ("WX", "Forecast")];
        let commands = "LIST\r\nNEWNEWS * 20230101 000000\r\nGROUP bbs.wx%2ene\r\nSTAT 1\r\n\
                        LIST NEWSGROUPS bbs.wx%2E*\r\nQUIT\r\n";
        assert_eq!(
            transcript_over(&bulletins, commands).await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             215 List of newsgroups follows\r\n\
             bbs.wx 1 1 y\r\n\
             bbs.wx%2Ene 1 1 y\r\n\
             .\r\n\
             230 List of new articles follows\r\n\
             <1@n7lem>\r\n\
             <2@n7lem>\r\n\
             .\r\n\
             211 1 1 1 bbs.wx%2Ene\r\n\
             223 1 <1@n7lem> article exists\r\n\
             215 Descriptions of newsgroups follow\r\n\
             bbs.wx%2Ene\tBulletins to WX.NE\r\n\
             .\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn a_group_whose_category_is_not_ascii_is_named_and_described_in_hex() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        testkit::files::stored(&ts.store, message::Type::Bulletin, b"M\xDCLLER", "Sunny");
        assert_eq!(
            converse(&ts, "LIST\r\nLIST NEWSGROUPS\r\nGROUP bbs.m%DCller\r\nQUIT\r\n").await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             215 List of newsgroups follows\r\n\
             bbs.m%DCller 1 1 y\r\n\
             .\r\n\
             215 Descriptions of newsgroups follow\r\n\
             bbs.m%DCller\tBulletins to M%DCLLER\r\n\
             .\r\n\
             211 1 1 1 bbs.m%DCller\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn a_sent_area_is_no_group() {
        assert_eq!(
            transcript("LISTGROUP bbs.n7lem.sent\r\nLIST ACTIVE bbs.n7lem*\r\nQUIT\r\n").await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             411 No such newsgroup\r\n\
             215 List of newsgroups follows\r\n\
             .\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn an_overview_has_the_subject_as_the_header_writes_it() {
        assert_eq!(
            transcript_over(
                &[("WX", "Übung")],
                "GROUP bbs.wx\r\nXOVER 1\r\nXHDR Subject 1\r\nQUIT\r\n"
            )
            .await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             211 1 1 1 bbs.wx\r\n\
             224 Overview information follows\r\n\
             1\t=?utf-8?B?w5xidW5n?=\t<n7lem@n7lem>\tTue, 14 Nov 2023 22:13:20 +0000\t\
             <1@n7lem>\t\t153\t1\r\n\
             .\r\n\
             221 Header follows for Subject\r\n\
             1 =?utf-8?B?w5xidW5n?=\r\n\
             .\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn over_and_hdr_answer_by_range_by_message_id_and_for_the_current_article() {
        assert_eq!(
            transcript_over(
                &MIXED,
                "OVER <3@n7lem>\r\nHDR Subject <3@n7lem>\r\nGROUP bbs.wx\r\nOVER\r\n\
                 HDR Subject 1-9\r\nHDR :bytes 1\r\nHDR :lines 1\r\nOVER 3-\r\n\
                 HDR Subject 3-\r\nOVER <9@n7lem>\r\nQUIT\r\n"
            )
            .await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             224 Overview information follows\r\n\
             0\tClosing\t<n7lem@n7lem>\tTue, 14 Nov 2023 22:13:20 +0000\t<3@n7lem>\t\t140\t1\r\n\
             .\r\n\
             225 Headers follow\r\n\
             0 Closing\r\n\
             .\r\n\
             211 2 1 2 bbs.wx\r\n\
             224 Overview information follows\r\n\
             1\tForecast\t<n7lem@n7lem>\tTue, 14 Nov 2023 22:13:20 +0000\t<2@n7lem>\t\t141\t1\r\n\
             .\r\n\
             225 Headers follow\r\n\
             1 Forecast\r\n\
             2 Storm warning\r\n\
             .\r\n\
             225 Headers follow\r\n\
             1 141\r\n\
             .\r\n\
             225 Headers follow\r\n\
             1 1\r\n\
             .\r\n\
             423 No articles in that range\r\n\
             423 No articles in that range\r\n\
             430 No such article\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn next_and_last_move_through_the_articles_of_the_group() {
        assert_eq!(
            transcript_over(
                &MIXED,
                "NEXT\r\nGROUP bbs.wx\r\nLAST\r\nNEXT\r\nNEXT\r\nSTAT\r\nLAST\r\nQUIT\r\n"
            )
            .await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             412 No newsgroup selected\r\n\
             211 2 1 2 bbs.wx\r\n\
             422 No previous article in this group\r\n\
             223 2 <4@n7lem> article exists\r\n\
             421 No next article in this group\r\n\
             223 2 <4@n7lem> article exists\r\n\
             223 1 <2@n7lem> article exists\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn list_lists_the_groups_that_its_wildmat_matches_and_describes_them() {
        assert_eq!(
            transcript_over(
                &MIXED,
                "LIST ACTIVE bbs.d*\r\nLIST NEWSGROUPS\r\nLIST NEWSGROUPS bbs.wx\r\nQUIT\r\n"
            )
            .await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             215 List of newsgroups follows\r\n\
             bbs.dx 2 1 y\r\n\
             .\r\n\
             215 Descriptions of newsgroups follow\r\n\
             bbs.dx\tBulletins to DX\r\n\
             bbs.wx\tBulletins to WX\r\n\
             .\r\n\
             215 Descriptions of newsgroups follow\r\n\
             bbs.wx\tBulletins to WX\r\n\
             .\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn newnews_lists_the_articles_since_a_time_given_in_gmt() {
        assert_eq!(
            transcript(
                "NEWNEWS * 20231114 221320 GMT\r\nNEWNEWS * 20231114 221321 GMT\r\nQUIT\r\n"
            )
            .await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             230 List of new articles follows\r\n\
             <1@n7lem>\r\n\
             <2@n7lem>\r\n\
             <3@n7lem>\r\n\
             .\r\n\
             230 List of new articles follows\r\n\
             .\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn newnews_lists_an_article_released_from_hold_since_the_time_whenever_it_was_written() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let written = jiff::Timestamp::constant(1_699_000_000, 0);
        for held in [true, false] {
            let new = urf_mail::message::testing::new_message(
                message::Type::Bulletin,
                "N7LEM",
                "WX",
                "Forecast",
                written,
            );
            ts.store.messages.create_message(message::New { held, ..new }, "Sunny").unwrap();
        }
        let newnews = "NEWNEWS * 20231114 221320 GMT\r\nQUIT\r\n";
        assert_eq!(
            converse(&ts, newnews).await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             230 List of new articles follows\r\n\
             .\r\n\
             205 Goodbye\r\n"
        );
        ts.messagesd.messages.unhold_message(message::Id(1), Requester::Station).await.unwrap();
        assert_eq!(
            converse(&ts, newnews).await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             230 List of new articles follows\r\n\
             <1@n7lem>\r\n\
             .\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn newnews_goes_by_the_last_pattern_of_the_wildmat_that_matches() {
        assert_eq!(
            transcript_over(
                &MIXED,
                "NEWNEWS bbs.*,!bbs.dx 20230101 000000\r\n\
                 NEWNEWS !bbs.*,bbs.dx 20230101 000000\r\nQUIT\r\n"
            )
            .await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             230 List of new articles follows\r\n\
             <2@n7lem>\r\n\
             <4@n7lem>\r\n\
             .\r\n\
             230 List of new articles follows\r\n\
             <1@n7lem>\r\n\
             <3@n7lem>\r\n\
             .\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn an_article_is_read_by_its_message_id_with_no_group_selected() {
        assert_eq!(
            transcript_over(
                &MIXED,
                "STAT <2@n7lem>\r\nBODY <2@n7lem>\r\nXHDR Newsgroups <3@n7lem>\r\n\
                 HEAD <9@n7lem>\r\nXHDR Subject <9@n7lem>\r\nQUIT\r\n"
            )
            .await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             223 0 <2@n7lem> article exists\r\n\
             222 0 <2@n7lem> article\r\n\
             Sunny\r\n\
             .\r\n\
             221 Header follows for Newsgroups\r\n\
             <3@n7lem> bbs.dx\r\n\
             .\r\n\
             430 No such article\r\n\
             430 No such article\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn an_article_that_is_not_utf_8_is_sent_as_its_octets_in_the_configured_character_set() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let mut bulletin = urf_mail::message::testing::new_message(
            message::Type::Bulletin,
            "N7LEM",
            "WX",
            "",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        bulletin.subject = b"Tr\xE8s bien".into();
        ts.store.messages.create_message(bulletin, b"\xC7a va ?").unwrap();
        let commands = b"GROUP bbs.wx\r\nARTICLE 1\r\nXHDR Subject 1\r\nQUIT\r\n";
        let expected = b"200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             211 1 1 1 bbs.wx\r\n\
             220 1 <1@n7lem> article\r\n\
             From: <n7lem@n7lem>\r\n\
             Newsgroups: bbs.wx\r\n\
             Subject: =?iso-8859-1?Q?Tr=E8s_bien?=\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <1@n7lem>\r\n\
             Lines: 1\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=iso-8859-1\r\n\
             Content-Transfer-Encoding: 8bit\r\n\
             \r\n\
             \xC7a va ?\r\n\
             .\r\n\
             221 Header follows for Subject\r\n\
             1 =?iso-8859-1?Q?Tr=E8s_bien?=\r\n\
             .\r\n\
             205 Goodbye\r\n";
        assert_eq!(converse_in_octets(&ts, commands).await, expected.as_bstr());
    }

    #[tokio::test]
    async fn a_command_that_is_not_utf_8_is_a_syntax_error() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        assert_eq!(
            converse_in_octets(&ts, b"GROUP bbs.m\xFCller\r\nQUIT\r\n").await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             501 Syntax error: a command is ASCII\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn an_article_whose_body_is_beyond_ascii_declares_utf_8() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let bulletin = urf_mail::message::testing::new_message(
            message::Type::Bulletin,
            "N7LEM",
            "WX",
            "Forecast",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        ts.store.messages.create_message(bulletin, "Grüße").unwrap();
        assert_eq!(
            converse(&ts, "ARTICLE <1@n7lem>\r\nQUIT\r\n").await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             220 0 <1@n7lem> article\r\n\
             From: <n7lem@n7lem>\r\n\
             Newsgroups: bbs.wx\r\n\
             Subject: Forecast\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <1@n7lem>\r\n\
             Lines: 1\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             Content-Transfer-Encoding: 8bit\r\n\
             \r\n\
             Grüße\r\n\
             .\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn personal_mail_is_no_article_to_a_user_logged_in_who_may_read_it_elsewhere() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        ts.users.auth.set_password(&urf::station::testing::who("W1AW"), "hunter2").await.unwrap();
        for to in ["W1AW", "K1ABC"] {
            let personal = urf_mail::message::testing::new_message(
                message::Type::Personal,
                "N7LEM",
                to,
                "For your eyes",
                jiff::Timestamp::constant(1_700_000_000, 0),
            );
            ts.store.messages.create_message(personal, "Secret").unwrap();
        }
        assert_eq!(
            converse(
                &ts,
                "AUTHINFO USER W1AW\r\nAUTHINFO PASS hunter2\r\n\
                 ARTICLE <1@n7lem>\r\nARTICLE <2@n7lem>\r\nQUIT\r\n"
            )
            .await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             381 Password required\r\n\
             281 Authentication accepted\r\n\
             430 No such article\r\n\
             430 No such article\r\n\
             205 Goodbye\r\n"
        );
    }

    #[tokio::test]
    async fn personal_mail_asked_for_by_its_message_id_is_no_article() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let personal = urf_mail::message::testing::new_message(
            message::Type::Personal,
            "N7LEM",
            "W1AW",
            "For your eyes",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        ts.store.messages.create_message(personal, "Secret").unwrap();
        let (near, mut far) = tokio::io::duplex(4096);
        let server = serve(near, &ts.users.auth, &ts.home, &ts.messagesd.messages);
        let client = async move {
            let commands = "STAT <1@n7lem>\r\nHEAD <1@n7lem>\r\nBODY <1@n7lem>\r\n\
                            ARTICLE <1@n7lem>\r\nXHDR Subject <1@n7lem>\r\nQUIT\r\n";
            far.write_all(commands.as_bytes()).await.unwrap();
            let mut heard = String::new();
            tokio::io::AsyncReadExt::read_to_string(&mut far, &mut heard).await.unwrap();
            heard
        };
        let (served, heard) = tokio::join!(server, client);
        served.unwrap();
        assert_eq!(
            heard,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             430 No such article\r\n\
             430 No such article\r\n\
             430 No such article\r\n\
             430 No such article\r\n\
             430 No such article\r\n\
             205 Goodbye\r\n"
        );
    }
}
