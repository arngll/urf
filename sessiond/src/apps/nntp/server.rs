// SPDX-License-Identifier: MIT

//! NNTP TCP server — async wiring for the NNTP state machine.

use futures_util::StreamExt;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::codec::{Framed, LinesCodec};
use tokio_util::sync::CancellationToken;

use crate::core::services::forward::ForwardHandle;
use crate::store::StoreError;
use crate::types::{message, station};

use crate::apps::auth;
use crate::apps::tls::TlsState;
use crate::apps::util;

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

    let join = if let Some(tls) = tls {
        util::tls_accept_loop(listener, "NNTPS", cancel, tls, move |stream, addr, permit| {
            let auth = auth.clone();
            let node_id = node_id.clone();
            let messages = messages.clone();
            let forward = forward.clone();
            async move {
                log::info!("NNTPS: connection from {addr}");
                if let Err(e) =
                    handle_nntp_connection(stream, &auth, &node_id, &messages, forward.as_ref())
                        .await
                {
                    log::debug!("NNTPS {addr}: {e}");
                }
                log::info!("NNTPS: {addr} disconnected");
                drop(permit);
            }
        })
    } else {
        util::tcp_accept_loop(listener, "NNTP", cancel, move |stream, addr, permit| {
            let auth = auth.clone();
            let node_id = node_id.clone();
            let messages = messages.clone();
            let forward = forward.clone();
            async move {
                log::info!("NNTP: connection from {addr}");
                if let Err(e) =
                    handle_nntp_connection(stream, &auth, &node_id, &messages, forward.as_ref())
                        .await
                {
                    log::debug!("NNTP {addr}: {e}");
                }
                log::info!("NNTP: {addr} disconnected");
                drop(permit);
            }
        })
    };

    Ok(join)
}

async fn handle_nntp_connection<S>(
    stream: S,
    auth: &auth::AuthService,
    node_id: &station::Id,
    messages: &crate::store::message::Handle,
    forward: Option<&ForwardHandle>,
) -> Result<(), Box<dyn std::error::Error>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut session = Session::new(&node_id.to_string());

    // Send greeting
    let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(4096));
    let actions = session.on_connect();
    send_nntp_replies(framed.get_mut(), &actions).await?;

    while let Some(result) = framed.next().await {
        let line = result?;

        let actions = session.process_line(&line);

        for action in &actions {
            match action {
                Response::Reply(text) => {
                    framed.get_mut().write_all(format!("{text}\r\n").as_bytes()).await?;
                }
                Response::MultiLine(lines) => {
                    for ml in lines {
                        framed.get_mut().write_all(format!("{ml}\r\n").as_bytes()).await?;
                    }
                    framed.get_mut().write_all(b".\r\n").await?;
                }
                Response::VerifyAuth { call, password } => {
                    let operator = crate::types::station::Callsign::new(call).ok();
                    let accepted = match &operator {
                        None => false,
                        Some(operator) => matches!(
                            auth.verify_password(operator, password).await,
                            crate::identity::Verified::Authenticated { .. }
                        ),
                    };

                    if accepted {
                        log::info!("NNTP: auth success for {call}");
                    } else {
                        log::info!("NNTP: auth failed for {call}");
                    }
                    let confirm_actions =
                        session.confirm_auth(operator.as_ref().filter(|_| accepted));
                    send_nntp_replies(framed.get_mut(), &confirm_actions).await?;
                }
                Response::FetchGroup(group_name) => {
                    log::debug!("NNTP: GROUP {group_name}");
                    let category = groups::group_to_category(group_name)
                        .unwrap_or_else(|| group_name.to_ascii_uppercase());

                    let result = match (|| -> Result<String, StoreError> {
                        let headers = messages.list_bulletins(&category, message::Id(0), 10000)?;
                        let mut ids = String::new();
                        for h in &headers {
                            if !ids.is_empty() {
                                ids.push(',');
                            }
                            ids.push_str(&h.id.to_string());
                        }
                        Ok(ids)
                    })() {
                        Ok(s) => s,
                        Err(e) => {
                            log::error!("NNTP store error: {e}");
                            framed.get_mut().write_all(b"403 Internal fault\r\n").await?;
                            continue;
                        }
                    };

                    let article_ids: Vec<message::Id> = result
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .filter_map(|s| s.parse().ok())
                        .collect();

                    let count = article_ids.len();
                    let low = if count > 0 { 1 } else { 0 };
                    let high = count;

                    session.set_article_ids(article_ids);

                    framed
                        .get_mut()
                        .write_all(format!("211 {count} {low} {high} {group_name}\r\n",).as_bytes())
                        .await?;
                }
                Response::FetchArticle { msg_id, parts, article_num } => {
                    let id = *msg_id;
                    let p = parts.clone();
                    let anum = *article_num;
                    let node_id_str = node_id.to_string();
                    let group = session.current_group().unwrap_or("bbs.misc").to_string();

                    let result = match (|| -> Result<String, StoreError> {
                        let hdr = match messages.get_header(id)? {
                            Some(h) if groups::is_article(&h) => h,
                            _ => return Ok("ERR".into()),
                        };
                        let body = messages.read_body(id)?;
                        let (hdrs, body_text) =
                            article::format_article(&hdr, &body, &group, anum, &node_id_str);
                        Ok(format!("OK\t{hdrs}\t{body_text}"))
                    })() {
                        Ok(s) => s,
                        Err(e) => {
                            log::error!("NNTP store error: {e}");
                            framed.get_mut().write_all(b"403 Internal fault\r\n").await?;
                            continue;
                        }
                    };

                    if let Some(rest) = result.strip_prefix("OK\t") {
                        let (hdrs, body_text) = if let Some(tab_pos) = rest.find('\t') {
                            (&rest[..tab_pos], &rest[tab_pos + 1..])
                        } else {
                            (rest, "")
                        };

                        let status_code = match p {
                            ArticleParts::Full => 220,
                            ArticleParts::Head => 221,
                            ArticleParts::Body => 222,
                        };

                        let msg_id_str = article::format_message_id(id, &node_id_str);
                        framed
                            .get_mut()
                            .write_all(
                                format!("{status_code} {anum} {msg_id_str} article\r\n",)
                                    .as_bytes(),
                            )
                            .await?;

                        match p {
                            ArticleParts::Full => {
                                framed.get_mut().write_all(hdrs.as_bytes()).await?;
                                framed.get_mut().write_all(b"\r\n").await?;
                                for body_line in body_text.lines() {
                                    if body_line.starts_with('.') {
                                        framed.get_mut().write_all(b".").await?;
                                    }
                                    framed.get_mut().write_all(body_line.as_bytes()).await?;
                                    framed.get_mut().write_all(b"\r\n").await?;
                                }
                                framed.get_mut().write_all(b".\r\n").await?;
                            }
                            ArticleParts::Head => {
                                framed.get_mut().write_all(hdrs.as_bytes()).await?;
                                framed.get_mut().write_all(b".\r\n").await?;
                            }
                            ArticleParts::Body => {
                                for body_line in body_text.lines() {
                                    if body_line.starts_with('.') {
                                        framed.get_mut().write_all(b".").await?;
                                    }
                                    framed.get_mut().write_all(body_line.as_bytes()).await?;
                                    framed.get_mut().write_all(b"\r\n").await?;
                                }
                                framed.get_mut().write_all(b".\r\n").await?;
                            }
                        }
                    } else {
                        framed.get_mut().write_all(b"430 No such article\r\n").await?;
                    }
                }
                Response::FetchXover { category, low, high } => {
                    let lo = *low;
                    let hi = *high;
                    let node_id_str = node_id.to_string();

                    let result = match (|| -> Result<String, StoreError> {
                        let headers = messages.list_bulletins(category, message::Id(0), 10000)?;
                        let mut out = String::new();
                        for (article_num, h) in (1usize..).zip(headers.iter()) {
                            if (lo..=hi).contains(&article_num) {
                                let line = article::format_xover_line(h, article_num, &node_id_str);
                                out.push_str(&line);
                                out.push('\n');
                            }
                        }
                        Ok(out)
                    })() {
                        Ok(s) => s,
                        Err(e) => {
                            log::error!("NNTP store error: {e}");
                            framed.get_mut().write_all(b"403 Internal fault\r\n").await?;
                            continue;
                        }
                    };

                    framed.get_mut().write_all(b"224 Overview information follows\r\n").await?;
                    for xline in result.lines() {
                        if !xline.is_empty() {
                            framed.get_mut().write_all(xline.as_bytes()).await?;
                            framed.get_mut().write_all(b"\r\n").await?;
                        }
                    }
                    framed.get_mut().write_all(b".\r\n").await?;
                }
                Response::PostMessage { category, subject, body, from } => {
                    log::debug!("NNTP: POST to {category} from {from} subject={subject:?}");
                    let Some(fwd) = forward else {
                        framed
                            .get_mut()
                            .write_all(b"441 Posting failed - forwarding not configured\r\n")
                            .await?;
                        continue;
                    };
                    let node_id_str = node_id.to_string();
                    let timestamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis();
                    let bid = format!("{node_id_str}_NNTP_{timestamp}");
                    if let Err(e) = fwd
                        .receive_message(
                            message::Type::Bulletin,
                            from.clone(),
                            category.clone(),
                            String::new(),
                            bid,
                            subject.clone(),
                            body.as_bytes().to_vec(),
                            Vec::new(),
                        )
                        .await
                    {
                        log::error!("NNTP: failed to forward posted article: {e}");
                        framed.get_mut().write_all(b"441 Posting failed - local error\r\n").await?;
                    } else {
                        framed.get_mut().write_all(b"240 Article posted successfully\r\n").await?;
                    }
                }
                Response::ListActive => {
                    let result = match (|| -> Result<String, StoreError> {
                        let headers = messages.all_headers()?;
                        let active = groups::list_active_groups(&headers);
                        let mut out = String::new();
                        for g in &active {
                            out.push_str(&format!("{} {} {} y\n", g.name, g.high, g.low,));
                        }
                        Ok(out)
                    })() {
                        Ok(s) => s,
                        Err(e) => {
                            log::error!("NNTP store error: {e}");
                            framed.get_mut().write_all(b"403 Internal fault\r\n").await?;
                            continue;
                        }
                    };

                    framed.get_mut().write_all(b"215 List of newsgroups follows\r\n").await?;
                    for gline in result.lines() {
                        if !gline.is_empty() {
                            framed.get_mut().write_all(gline.as_bytes()).await?;
                            framed.get_mut().write_all(b"\r\n").await?;
                        }
                    }
                    framed.get_mut().write_all(b".\r\n").await?;
                }
                Response::FetchNewNews { wildmat, since_unix } => {
                    let since = *since_unix;
                    let node_id_str = node_id.to_string();
                    let result = match (|| -> Result<String, StoreError> {
                        let headers = messages.all_headers()?;
                        let since_dt = jiff::Timestamp::from_second(since as i64)
                            .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
                        let mut msg_ids = Vec::new();
                        for hdr in headers.into_iter().filter(groups::is_article) {
                            // Filter by date
                            if hdr.created >= since_dt {
                                // Filter by wildmat pattern (simple * matching)
                                let group = groups::category_to_group(&hdr.to.to_ascii_uppercase());
                                if wildmat_matches(wildmat, &group) {
                                    msg_ids.push(format!("<{}@{}>", hdr.id, node_id_str));
                                }
                            }
                        }
                        Ok(msg_ids.join("\n"))
                    })() {
                        Ok(s) => s,
                        Err(e) => {
                            log::error!("NNTP store error: {e}");
                            framed.get_mut().write_all(b"403 Internal fault\r\n").await?;
                            continue;
                        }
                    };

                    framed.get_mut().write_all(b"230 List of new articles follows\r\n").await?;
                    for line in result.lines() {
                        if !line.is_empty() {
                            framed.get_mut().write_all(line.as_bytes()).await?;
                            framed.get_mut().write_all(b"\r\n").await?;
                        }
                    }
                    framed.get_mut().write_all(b".\r\n").await?;
                }
                Response::Close => {
                    return Ok(());
                }
            }
        }
    }

    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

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
