// SPDX-License-Identifier: MIT

//! NNTP TCP server — async wiring for the NNTP state machine.

use futures_util::StreamExt;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::codec::{Framed, LinesCodec};
use tokio_util::sync::CancellationToken;

use crate::core::services::forward::ForwardHandle;
use crate::mail::wire;
use crate::store::StoreError;
use crate::types::{message, station};

use crate::apps::auth;
use crate::apps::serve;
use crate::apps::tls::TlsState;

use super::article;
use super::groups;
use super::session::{ArticleParts, Response, Session};

/// Start the NNTP server as a background tokio task.
#[allow(clippy::too_many_arguments)]
pub async fn start_nntp_server(
    addr: std::net::SocketAddr,
    auth: auth::AuthService,
    node_id: station::Id,
    messages: crate::store::message::Handle,
    forward: Option<ForwardHandle>,
    cancel: CancellationToken,
    tls: Option<TlsState>,
) -> Result<JoinHandle<()>, std::io::Error> {
    let listener = TcpListener::bind(addr).await?;
    let scheme = if tls.is_some() { "NNTPS" } else { "NNTP" };
    log::info!("{scheme} server listening on {}", listener.local_addr().unwrap_or(addr));

    Ok(serve::connections(listener, scheme, cancel, tls, move |stream, _addr| {
        let auth = auth.clone();
        let node_id = node_id.clone();
        let messages = messages.clone();
        let forward = forward.clone();
        async move { handle_nntp_connection(stream, &auth, &node_id, &messages, forward.as_ref()).await }
    }))
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Line(#[from] tokio_util::codec::LinesCodecError),
}

async fn handle_nntp_connection<S>(
    stream: S,
    auth: &auth::AuthService,
    node_id: &station::Id,
    messages: &crate::store::message::Handle,
    forward: Option<&ForwardHandle>,
) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut conn = Connection {
        framed: Framed::new(stream, LinesCodec::new_with_max_length(4096)),
        session: Session::new(&node_id.to_string()),
        auth,
        node_id,
        messages,
        forward,
    };
    let greeting = conn.session.on_connect();
    send_nntp_replies(conn.framed.get_mut(), &greeting).await?;

    while let Some(result) = conn.framed.next().await {
        let line = result?;
        for action in conn.session.process_line(&line, jiff::Timestamp::now()) {
            match action {
                Response::Reply(text) => conn.line(&text).await?,
                Response::MultiLine(lines) => {
                    for ml in &lines {
                        conn.line(ml).await?;
                    }
                    conn.dot().await?;
                }
                Response::VerifyAuth { call, password } => {
                    conn.verify_auth(&call, &password).await?;
                }
                Response::FetchGroup(group) => conn.fetch_group(&group).await?,
                Response::FetchArticle { msg_id, parts, article_num } => {
                    conn.fetch_article(msg_id, parts, article_num).await?;
                }
                Response::FetchXover { category, low, high } => {
                    conn.fetch_xover(&category, low..=high).await?;
                }
                Response::PostMessage { category, subject, body, from } => {
                    conn.post(category, subject, body, from).await?;
                }
                Response::ListActive => conn.list_active().await?,
                Response::FetchNewNews { wildmat, since_unix } => {
                    conn.new_news(&wildmat, since_unix).await?;
                }
                Response::Close => return Ok(()),
            }
        }
    }
    Ok(())
}

struct Connection<'a, S> {
    framed: Framed<S, LinesCodec>,
    session: Session,
    auth: &'a auth::AuthService,
    node_id: &'a station::Id,
    messages: &'a crate::store::message::Handle,
    forward: Option<&'a ForwardHandle>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<'_, S> {
    async fn line(&mut self, text: &str) -> Result<(), std::io::Error> {
        self.framed.get_mut().write_all(format!("{text}\r\n").as_bytes()).await
    }

    async fn dot(&mut self) -> Result<(), std::io::Error> {
        self.framed.get_mut().write_all(b".\r\n").await
    }

    async fn loaded<T>(&mut self, result: Result<T, StoreError>) -> Result<Option<T>, Error> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(e) => {
                fault(self.framed.get_mut(), e).await?;
                Ok(None)
            }
        }
    }

    async fn verify_auth(&mut self, call: &str, password: &str) -> Result<(), Error> {
        let operator = station::Callsign::new(call).ok();
        let accepted = match &operator {
            None => false,
            Some(operator) => matches!(
                self.auth.verify_password(operator, password).await,
                crate::identity::Verified::Authenticated { .. }
            ),
        };
        if accepted {
            log::info!("NNTP: auth success for {call}");
        } else {
            log::info!("NNTP: auth failed for {call}");
        }
        let confirmed = self.session.confirm_auth(operator.as_ref().filter(|_| accepted));
        Ok(send_nntp_replies(self.framed.get_mut(), &confirmed).await?)
    }

    async fn fetch_group(&mut self, group: &str) -> Result<(), Error> {
        log::debug!("NNTP: GROUP {group}");
        let category =
            groups::group_to_category(group).unwrap_or_else(|| group.to_ascii_uppercase());
        let listed = self.messages.list_bulletins(&category, message::Id(0), 10000);
        let Some(headers) = self.loaded(listed).await? else { return Ok(()) };
        let article_ids: Vec<message::Id> = headers.iter().map(|h| h.id).collect();
        let count = article_ids.len();
        let low = usize::from(count > 0);
        self.session.set_article_ids(article_ids);
        Ok(self.line(&format!("211 {count} {low} {count} {group}")).await?)
    }

    async fn fetch_article(
        &mut self,
        id: message::Id,
        parts: ArticleParts,
        article_num: usize,
    ) -> Result<(), Error> {
        let group = self.session.current_group().unwrap_or("bbs.misc").to_string();
        let found = self.messages.get_header(id).and_then(|header| match header {
            Some(h) if groups::is_article(&h) => Ok(Some((h, self.messages.read_body(id)?))),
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
        let msg_id_str = crate::mail::rfc822::message_id(id, self.node_id);
        self.line(&format!("{status_code} {article_num} {msg_id_str} article")).await?;
        if !matches!(parts, ArticleParts::Body) {
            self.framed.get_mut().write_all(hdrs.as_bytes()).await?;
        }
        match parts {
            ArticleParts::Full => {
                self.line("").await?;
                wire::write_dot_stuffed(self.framed.get_mut(), &body).await?;
            }
            ArticleParts::Head => self.dot().await?,
            ArticleParts::Body => wire::write_dot_stuffed(self.framed.get_mut(), &body).await?,
        }
        Ok(())
    }

    async fn fetch_xover(
        &mut self,
        category: &str,
        range: std::ops::RangeInclusive<usize>,
    ) -> Result<(), Error> {
        let listed = self.messages.list_bulletins(category, message::Id(0), 10000);
        let Some(headers) = self.loaded(listed).await? else { return Ok(()) };
        self.line("224 Overview information follows").await?;
        for (article_num, h) in (1usize..).zip(headers.iter()) {
            if range.contains(&article_num) {
                self.line(&article::format_xover_line(h, article_num, self.node_id)).await?;
            }
        }
        Ok(self.dot().await?)
    }

    async fn post(
        &mut self,
        category: String,
        subject: String,
        body: String,
        from: String,
    ) -> Result<(), Error> {
        log::debug!("NNTP: POST to {category} from {from} subject={subject:?}");
        let Some(fwd) = self.forward else {
            return Ok(self.line("441 Posting failed - forwarding not configured").await?);
        };
        let delivery = crate::mail::Delivery {
            msg_type: message::Type::Bulletin,
            from,
            to: category,
            at_bbs: String::new(),
            bid: bid(self.node_id, jiff::Timestamp::now()),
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
        let all = self.messages.all_headers();
        let Some(headers) = self.loaded(all).await? else { return Ok(()) };
        self.line("215 List of newsgroups follows").await?;
        for g in groups::list_active_groups(&headers) {
            self.line(&format!("{} {} {} y", g.name, g.high, g.low)).await?;
        }
        Ok(self.dot().await?)
    }

    async fn new_news(&mut self, wildmat: &str, since_unix: u64) -> Result<(), Error> {
        let all = self.messages.all_headers();
        let Some(headers) = self.loaded(all).await? else { return Ok(()) };
        let since =
            jiff::Timestamp::from_second(since_unix as i64).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
        self.line("230 List of new articles follows").await?;
        for hdr in headers.into_iter().filter(groups::is_article) {
            let group = groups::category_to_group(&hdr.to.to_ascii_uppercase());
            if hdr.created >= since && wildmat_matches(wildmat, &group) {
                self.line(&crate::mail::rfc822::message_id(hdr.id, self.node_id)).await?;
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
    let pattern = pattern.to_ascii_lowercase();
    let text = text.to_ascii_lowercase();
    wildmat_match_inner(pattern.as_bytes(), text.as_bytes())
}

fn wildmat_match_inner(pattern: &[u8], text: &[u8]) -> bool {
    let mut pi = 0;
    let mut ti = 0;
    let mut star_pi = usize::MAX;
    let mut star_ti = 0;

    while ti < text.len() {
        if pi < pattern.len() && (pattern[pi] == b'?' || pattern[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pattern.len() && pattern[pi] == b'*' {
            star_pi = pi;
            star_ti = ti;
            pi += 1;
        } else if star_pi != usize::MAX {
            pi = star_pi + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < pattern.len() && pattern[pi] == b'*' {
        pi += 1;
    }

    pi == pattern.len()
}

async fn send_nntp_replies<S>(stream: &mut S, actions: &[Response]) -> Result<(), std::io::Error>
where
    S: AsyncWrite + Unpin,
{
    for action in actions {
        if let Response::Reply(text) = action {
            stream.write_all(format!("{text}\r\n").as_bytes()).await?;
        }
    }
    Ok(())
}

fn bid(node: &station::Id, at: jiff::Timestamp) -> String {
    format!("{node}_NNTP_{}", at.as_millisecond())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_posted_bulletins_bid_names_the_station_and_the_millisecond() {
        let node = station::Id::parse("N7LEM").unwrap();
        assert_eq!(
            bid(&node, jiff::Timestamp::constant(1_700_000_000, 500_000_000)),
            "N7LEM_NNTP_1700000000500"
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
