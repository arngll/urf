// SPDX-License-Identifier: ISC

//! NNTP TCP server — async wiring for the NNTP state machine.

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use crate::wire;
use urf::store::StoreError;
use urf::types::message;
use urf::types::station;

use urf::auth;
use urf::serve;
use urf::serve::Error;
use urf::serve::Lines;

use super::article;
use super::groups;
use super::session::{ArticleParts, Listing, Response, Session};

/// Start the NNTP server as a background tokio task.
pub async fn start_nntp_server(
    binding: serve::Binding,
    auth: auth::AuthService,
    node_id: station::Id,
    messages: urf::store::message::Handle,
    forward: Option<urf::mail::forward::Handle>,
) -> Result<urf::serve::Serving, std::io::Error> {
    Ok(
        serve::bind(binding, "NNTP").await?.connections(move |stream, _addr| {
            let auth = auth.clone();
            let node_id = node_id;
            let messages = messages.clone();
            let forward = forward.clone();
            async move {
                handle_nntp_connection(stream, &auth, &node_id, &messages, forward.as_ref()).await
            }
        }),
    )
}

async fn handle_nntp_connection<S>(
    stream: S,
    auth: &auth::AuthService,
    node_id: &station::Id,
    messages: &urf::store::message::Handle,
    forward: Option<&urf::mail::forward::Handle>,
) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut conn = Connection {
        clock: urf::types::time::Clock::system(),
        lines: Lines::new(stream),
        session: Session::new(*node_id),
        auth,
        node_id,
        messages,
        forward,
    };
    let greeting = conn.session.on_connect();
    send_nntp_replies(&mut conn.lines, &greeting).await?;

    while let Some(result) = conn.lines.next().await {
        let line = result?;
        for action in conn.session.process_line(&line, conn.clock.now()) {
            match action {
                Response::Reply(text) => conn.line(&text).await?,
                Response::VerifyAuth { call, password } => {
                    conn.verify_auth(&call, &password).await?;
                }
                Response::FetchGroup(group) => conn.fetch_group(&group).await?,
                Response::FetchArticle { msg_id, parts, article_num } => {
                    conn.fetch_article(msg_id, parts, article_num).await?;
                }
                Response::FetchRange { category, low, high, listing } => {
                    conn.fetch_range(&category, low..=high, &listing).await?;
                }
                Response::PostMessage { category, subject, body, from } => {
                    conn.post(category, subject, body, from).await?;
                }
                Response::ListActive => conn.list_active().await?,
                Response::FetchNewNews { wildmat, since } => {
                    conn.new_news(&wildmat, since).await?;
                }
                Response::Close => return Ok(()),
            }
        }
    }
    Ok(())
}

struct Connection<'a, S> {
    clock: urf::types::time::Clock,
    lines: Lines<S>,
    session: Session,
    auth: &'a auth::AuthService,
    node_id: &'a station::Id,
    messages: &'a urf::store::message::Handle,
    forward: Option<&'a urf::mail::forward::Handle>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<'_, S> {
    async fn line(&mut self, text: &str) -> Result<(), std::io::Error> {
        self.lines.line(text).await
    }

    async fn dot(&mut self) -> Result<(), std::io::Error> {
        self.lines.dot().await
    }

    async fn loaded<T>(&mut self, result: Result<T, StoreError>) -> Result<Option<T>, Error> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(e) => {
                fault(self.lines.stream(), e).await?;
                Ok(None)
            }
        }
    }

    async fn verify_auth(
        &mut self,
        operator: &station::Callsign,
        password: &str,
    ) -> Result<(), Error> {
        let accepted = self.auth.log_in("NNTP", operator, password).await.is_ok();
        let confirmed = self.session.confirm_auth(accepted.then_some(operator));
        Ok(send_nntp_replies(&mut self.lines, &confirmed).await?)
    }

    async fn fetch_group(&mut self, category: &message::Recipient) -> Result<(), Error> {
        let group = groups::category_to_group(category);
        log::debug!("NNTP: GROUP {group}");
        let listed =
            self.messages.list_bulletins(category, message::Id(0), urf::store::message::LIST_LIMIT);
        let Some(headers) = self.loaded(listed).await? else { return Ok(()) };
        let selected = self.selected(&group, &headers);
        Ok(self.line(&selected).await?)
    }

    fn selected(&mut self, group: &str, headers: &[message::Header]) -> String {
        let count = headers.len();
        let low = usize::from(count > 0);
        self.session.set_article_ids(headers.iter().map(|h| h.id).collect());
        format!("211 {count} {low} {count} {group}")
    }

    async fn fetch_article(
        &mut self,
        id: message::Id,
        parts: ArticleParts,
        article_num: usize,
    ) -> Result<(), Error> {
        let group = self
            .session
            .current_group()
            .map_or_else(|| "bbs.misc".to_owned(), |category| groups::category_to_group(category));
        let found = self.messages.get_header(id).and_then(|header| match header {
            Some(h) if groups::category(&h).is_some() => {
                Ok(Some((h, self.messages.read_body(id)?)))
            }
            _ => Ok(None),
        });
        let (hdr, body) = match self.loaded(found).await? {
            Some(Some(found)) => found,
            Some(None) => return Ok(self.line("430 No such article").await?),
            None => return Ok(()),
        };
        let hdrs = article::format_headers(&hdr, &group, self.node_id);
        let status_code = match parts {
            ArticleParts::Full => 220,
            ArticleParts::Head => 221,
            ArticleParts::Body => 222,
        };
        let msg_id_str = crate::rfc822::message_id(id, self.node_id);
        self.line(&format!("{status_code} {article_num} {msg_id_str} article")).await?;
        if !matches!(parts, ArticleParts::Body) {
            self.lines.stream().write_all(hdrs.as_bytes()).await?;
        }
        match parts {
            ArticleParts::Full => {
                self.line("").await?;
                wire::write_dot_stuffed(self.lines.stream(), &body).await?;
            }
            ArticleParts::Head => self.dot().await?,
            ArticleParts::Body => wire::write_dot_stuffed(self.lines.stream(), &body).await?,
        }
        Ok(())
    }

    async fn fetch_range(
        &mut self,
        category: &message::Recipient,
        range: std::ops::RangeInclusive<usize>,
        listing: &Listing,
    ) -> Result<(), Error> {
        let group = groups::category_to_group(category);
        let listed =
            self.messages.list_bulletins(category, message::Id(0), urf::store::message::LIST_LIMIT);
        let Some(headers) = self.loaded(listed).await? else { return Ok(()) };
        let status = match listing {
            Listing::Numbers => format!("{} list follows", self.selected(&group, &headers)),
            Listing::Overview => "224 Overview information follows".to_owned(),
            Listing::Field(name) => format!("221 Header follows for {name}"),
        };
        self.line(&status).await?;
        for (article_num, h) in (1usize..).zip(headers.iter()) {
            if range.contains(&article_num) {
                let line =
                    article::format_listing_line(h, article_num, &group, self.node_id, listing);
                self.line(&line).await?;
            }
        }
        Ok(self.dot().await?)
    }

    async fn post(
        &mut self,
        category: message::Recipient,
        subject: String,
        body: String,
        from: message::Sender,
    ) -> Result<(), Error> {
        log::debug!("NNTP: POST to {category} from {from} subject={subject:?}");
        let Some(fwd) = self.forward else {
            return Ok(self.line("441 Posting failed - forwarding not configured").await?);
        };
        let delivery = urf::mail::Delivery {
            msg_type: message::Type::Bulletin,
            from: message::Originator::Station(from),
            dst: message::Destination::Station { to: category, at: None },
            bid: Some(bid(self.node_id, self.clock.now())),
            subject,
            body: bytes::Bytes::from(body),
            attachments: Vec::new(),
        };
        let answer = match fwd.receive_message(delivery).await {
            Ok(_) => "240 Article posted successfully",
            Err(e) => {
                log::error!("NNTP: failed to forward posted article: {e}");
                "441 Posting failed - local error"
            }
        };
        Ok(self.line(answer).await?)
    }

    async fn list_active(&mut self) -> Result<(), Error> {
        let categories = self.messages.categories();
        let Some(categories) = self.loaded(categories).await? else { return Ok(()) };
        self.line("215 List of newsgroups follows").await?;
        for g in groups::list_active_groups(&categories) {
            self.line(&format!("{} {} {} y", g.name, g.high, g.low)).await?;
        }
        Ok(self.dot().await?)
    }

    async fn new_news(&mut self, wildmat: &str, since: jiff::Timestamp) -> Result<(), Error> {
        let created = self.messages.bulletins_created_since(since);
        let Some(headers) = self.loaded(created).await? else { return Ok(()) };
        self.line("230 List of new articles follows").await?;
        for hdr in headers {
            let Some(category) = groups::category(&hdr) else { continue };
            let group = groups::category_to_group(category);
            if wildmat_matches(wildmat, &group) {
                self.line(&crate::rfc822::message_id(hdr.id, self.node_id)).await?;
            }
        }
        Ok(self.dot().await?)
    }
}

async fn fault<S: AsyncWrite + Unpin>(stream: &mut S, e: StoreError) -> Result<(), std::io::Error> {
    log::error!("NNTP store error: {e}");
    stream.write_all(b"403 Internal fault\r\n").await
}

/// Simple wildmat pattern matching for NNTP newsgroup names.
///
/// Supports `*` (match any sequence of characters) and `?` (match one character).
/// Matching is case-insensitive.
fn wildmat_matches(pattern: &str, text: &str) -> bool {
    wildmatch::WildMatch::new(&pattern.to_ascii_lowercase()).matches(&text.to_ascii_lowercase())
}

async fn send_nntp_replies<S>(
    lines: &mut Lines<S>,
    actions: &[Response],
) -> Result<(), std::io::Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    for action in actions {
        if let Response::Reply(text) = action {
            lines.line(text).await?;
        }
    }
    Ok(())
}

fn bid(node: &station::Id, at: jiff::Timestamp) -> message::Bid {
    message::Bid::new(&format!("{node}_NNTP_{}", at.as_millisecond()))
        .expect("a BID the node makes has no spaces")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn nntp_stores_the_bid_at_the_connection_time() {
        let (ts, _cancel) = urf::test_util::spawn_station();
        let forward = urf::test_util::forward_for(&ts.stores.messages);
        let (stream, _peer) = tokio::io::duplex(4096);
        let mut conn = Connection {
            clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(
                1_700_000_000,
                500_000_000,
            )),
            lines: Lines::new(stream),
            session: Session::new(ts.my_id),
            auth: &ts.auth,
            node_id: &ts.my_id,
            messages: &ts.stores.messages,
            forward: Some(&forward),
        };
        conn.post(Posting {
            categories: vec!["WX".into()],
            message_id: None,
            subject: "Clock".into(),
            body: "A bulletin".into(),
            attachments: Vec::new(),
            from: "W1AW".into(),
        })
        .await
        .unwrap();
        let headers = ts.stores.messages.all_headers().unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].bid.as_str(), "NNTPK4SX2A2N");
    }

    #[tokio::test]
    async fn an_article_posted_again_with_its_message_id_is_accepted_and_stored_once_in_each_group()
    {
        let (ts, _cancel) = urf::test_util::spawn_station();
        let forward = urf::test_util::forward_for(&ts.stores.messages);
        let (stream, mut client) = tokio::io::duplex(4096);
        let mut conn = Connection {
            clock: urf::types::time::Clock::system(),
            lines: Lines::new(stream),
            session: Session::new(ts.my_id),
            auth: &ts.auth,
            node_id: &ts.my_id,
            messages: &ts.stores.messages,
            forward: Some(&forward),
        };
        for second in [1_700_000_000, 1_700_000_060] {
            conn.clock =
                urf::types::time::Clock::fixed(jiff::Timestamp::from_second(second).unwrap());
            conn.post(Posting {
                categories: vec!["WX".into(), "ALL".into()],
                message_id: Some("one@client.example".into()),
                subject: "Again".into(),
                body: "A bulletin".into(),
                attachments: Vec::new(),
                from: "SYSOP".into(),
            })
            .await
            .unwrap();
        }
        drop(conn);

        let mut said = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut client, &mut said).await.unwrap();
        assert_eq!(said, "240 Article posted successfully\r\n".repeat(2));
        let mut bids: Vec<String> = ts
            .stores
            .messages
            .all_headers()
            .unwrap()
            .iter()
            .map(|header| header.bid.to_string())
            .collect();
        bids.sort_unstable();
        assert_eq!(bids, ["NNTP1EQDYPDA", "NNTPJY45EEAX"]);
    }

    async fn transcript(commands: &str) -> String {
        let bulletins = [("WX", "Forecast"), ("WX", "Storm warning"), ("WX", "All clear")];
        transcript_over(&bulletins, commands).await
    }

    async fn transcript_over(bulletins: &[(&str, &str)], commands: &str) -> String {
        let (ts, _cancel) = urf::test_util::spawn_station();
        for (category, subject) in bulletins {
            let new = urf::test_util::new_message(
                message::Type::Bulletin,
                "N7LEM",
                category,
                subject,
                jiff::Timestamp::constant(1_700_000_000, 0),
            );
            ts.stores.messages.create_message(new, "Sunny").unwrap();
        }
        let (near, mut far) = tokio::io::duplex(4096);
        let server = handle_nntp_connection(near, &ts.auth, &ts.my_id, &ts.stores.messages, None);
        let client = async move {
            far.write_all(commands.as_bytes()).await.unwrap();
            let mut heard = String::new();
            tokio::io::AsyncReadExt::read_to_string(&mut far, &mut heard).await.unwrap();
            heard
        };
        let (served, heard) = tokio::join!(server, client);
        served.unwrap();
        heard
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
    async fn an_article_number_is_the_message_number_in_group_list_and_xover() {
        assert_eq!(
            transcript_over(
                &MIXED,
                "GROUP bbs.wx\r\nLIST\r\nNEWGROUPS 20240101 000000\r\nSTAT 4\r\nXOVER\r\n\
                 XOVER 5-\r\nARTICLE 3\r\nQUIT\r\n"
            )
            .await,
            "200 N7LEM ubb NNTP server ready (posting ok)\r\n\
             211 2 2 4 bbs.wx\r\n\
             215 List of newsgroups follows\r\n\
             bbs.dx 3 1 y\r\n\
             bbs.wx 4 2 y\r\n\
             .\r\n\
             231 List of new newsgroups follows\r\n\
             bbs.dx 3 1 y\r\n\
             bbs.wx 4 2 y\r\n\
             .\r\n\
             223 4 <4@n7lem> article exists\r\n\
             224 Overview information follows\r\n\
             4\tStorm warning\tn7lem@n7lem\tTue, 14 Nov 2023 22:13:20 +0000\t<4@n7lem>\t\t5\t1\r\n\
             .\r\n\
             420 No article(s) selected\r\n\
             423 No such article number\r\n\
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

    #[test]
    fn wildmat_star_matches_all() {
        assert!(wildmat_matches("*", "bbs.wx"));
        assert!(wildmat_matches("*", "anything.at.all"));
        assert!(wildmat_matches("*", ""));
    }

    #[test]
    fn wildmat_exact_match() {
        assert!(wildmat_matches("bbs.wx", "bbs.wx"));
        assert!(!wildmat_matches("bbs.wx", "bbs.dx"));
    }

    #[test]
    fn wildmat_prefix_star() {
        assert!(wildmat_matches("bbs.*", "bbs.wx"));
        assert!(wildmat_matches("bbs.*", "bbs.dx"));
        assert!(wildmat_matches("bbs.*", "bbs.emcomm"));
        assert!(!wildmat_matches("bbs.*", "alt.test"));
    }

    #[test]
    fn wildmat_question_mark() {
        assert!(wildmat_matches("bbs.w?", "bbs.wx"));
        assert!(!wildmat_matches("bbs.w?", "bbs.dx"));
        assert!(!wildmat_matches("bbs.w?", "bbs.wxx"));
    }

    #[test]
    fn wildmat_case_insensitive() {
        assert!(wildmat_matches("BBS.*", "bbs.wx"));
        assert!(wildmat_matches("bbs.*", "BBS.WX"));
    }

    #[test]
    fn wildmat_complex_pattern() {
        assert!(wildmat_matches("bbs.*.local", "bbs.wx.local"));
        assert!(!wildmat_matches("bbs.*.local", "bbs.wx.remote"));
    }
}
