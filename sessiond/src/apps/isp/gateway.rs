// SPDX-License-Identifier: MIT

//! ISP gateway runtime — spawns async tasks for POP3 polling and SMTP sending.
//!
//! Drives the POP3/SMTP state machines over real TCP connections, bridging
//! between internet email and the BBS message store.

use std::sync::Arc;

use crate::core::services::forward::ForwardHandle;
use crate::store::StoreError;
use crate::types::config::{Credentials, IspConfig, Pop3Account, Security, SmtpAccount};
use crate::types::message;
use crate::types::station;
use futures_util::StreamExt;
use rustls_pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;
use tokio_util::codec::{Framed, LinesCodec};
use tokio_util::sync::CancellationToken;

use super::pop3_client::{
    Action as Pop3Action, Client as Pop3Client, ReceivedEmail, State as Pop3State,
};
use super::smtp_client::{
    Action as SmtpAction, Client as SmtpClient, OutboundEmail, State as SmtpState,
};

/// Start the ISP gateway background task.
///
/// Spawns a tokio task that periodically polls POP3 for inbound mail
/// and sends outbound mail via SMTP. Shuts down cleanly when `cancel`
/// is triggered.
pub fn start_isp_gateway(
    config: IspConfig,
    messages: crate::store::message::Handle,
    forward: Option<ForwardHandle>,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    if let Some(smtp) = &config.smtp {
        log::info!("ISP gateway: sending by SMTP through {}:{}", smtp.host, smtp.port);
    }
    if let Some(pop3) = &config.pop3 {
        log::info!(
            "ISP gateway: fetching by POP3 from {}:{} every {}",
            pop3.host,
            pop3.port,
            crate::types::duration::friendly(config.poll_interval),
        );
    }

    let tls = client_connector();
    tokio::spawn(async move {
        let interval = config.poll_interval;
        loop {
            if let Some(pop3) = &config.pop3 {
                match poll_pop3(pop3, &config.account, &tls).await {
                    Ok(emails) => {
                        for email in emails {
                            deliver_inbound(forward.as_ref(), &email, config.gmail_mode).await;
                        }
                    }
                    Err(e) => log::warn!("ISP POP3 poll error: {e}"),
                }
            }

            if let Some(smtp) = &config.smtp {
                let isp_id = isp_remote_id();
                enqueue_isp_messages(&messages, &config, &isp_id).await;
                let emails = collect_queued_outbound(&messages, &config, &isp_id);
                for email in &emails {
                    if let Err(e) = send_smtp(smtp, &config.account, email, &tls).await {
                        log::warn!("ISP SMTP send error for msg {}: {}", email.msg_id, e);
                    } else {
                        confirm_isp_sent(forward.as_ref(), email.msg_id, &isp_id).await;
                    }
                }
            }

            tokio::select! {
                _ = cancel.cancelled() => {
                    log::info!("ISP gateway: shutting down");
                    break;
                }
                _ = tokio::time::sleep(interval) => {}
            }
        }
    })
}

/// Maximum line length accepted from a POP3/SMTP server.
const MAX_ISP_LINE_LEN: usize = 4096;

fn client_connector() -> TlsConnector {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config =
        rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

trait Wire: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Wire for T {}

type Lines = Framed<Box<dyn Wire>, LinesCodec>;

fn lines(io: Box<dyn Wire>) -> Lines {
    Framed::new(io, LinesCodec::new_with_max_length(MAX_ISP_LINE_LEN))
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{what} connect {addr}: {source}")]
    Connect { what: &'static str, addr: String, source: std::io::Error },
    #[error("{what} {host}: bytes arrived before the TLS handshake")]
    EarlyBytes { what: &'static str, host: String },
    #[error("{what} {host}: {source}")]
    ServerName { what: &'static str, host: String, source: rustls_pki_types::InvalidDnsNameError },
    #[error("{what} TLS to {host}: {source}")]
    Tls { what: &'static str, host: String, source: std::io::Error },
    #[error("{what} read: {source}")]
    Read { what: &'static str, source: tokio_util::codec::LinesCodecError },
    #[error("{what} write: {source}")]
    Write { what: &'static str, source: std::io::Error },
}

async fn connect(
    what: &'static str,
    host: &str,
    port: u16,
    security: Security,
    tls: &TlsConnector,
) -> Result<Lines, Error> {
    let addr = format!("{host}:{port}");
    let tcp = TcpStream::connect(&addr).await.map_err(|source| Error::Connect {
        what,
        addr: addr.clone(),
        source,
    })?;
    let framed = lines(Box::new(tcp));
    match security {
        Security::Tls => start_tls(what, framed, host, tls).await,
        Security::StartTls | Security::None => Ok(framed),
    }
}

async fn start_tls(
    what: &'static str,
    framed: Lines,
    host: &str,
    tls: &TlsConnector,
) -> Result<Lines, Error> {
    let parts = framed.into_parts();
    if !parts.read_buf.is_empty() {
        return Err(Error::EarlyBytes { what, host: host.to_owned() });
    }
    let name = ServerName::try_from(host.to_string()).map_err(|source| Error::ServerName {
        what,
        host: host.to_owned(),
        source,
    })?;
    let secured = tls.connect(name, parts.io).await.map_err(|source| Error::Tls {
        what,
        host: host.to_owned(),
        source,
    })?;
    Ok(lines(Box::new(secured)))
}

/// Poll POP3 server and return received emails.
async fn poll_pop3(
    pop3: &Pop3Account,
    account: &Credentials,
    tls: &TlsConnector,
) -> Result<Vec<ReceivedEmail>, Error> {
    let mut framed = connect("POP3", &pop3.host, pop3.port, pop3.security, tls).await?;
    let mut client =
        Pop3Client::new(&account.name, &account.password, pop3.security == Security::StartTls);
    let mut emails = Vec::new();

    loop {
        let line = match framed.next().await {
            Some(Ok(l)) => l,
            Some(Err(source)) => return Err(Error::Read { what: "POP3", source }),
            None => break,
        };

        let actions = client.process_line(&line);
        for action in actions {
            match action {
                Pop3Action::Send(cmd) => {
                    framed
                        .get_mut()
                        .write_all(cmd.as_bytes())
                        .await
                        .map_err(|source| Error::Write { what: "POP3", source })?;
                }
                Pop3Action::StartTls => {
                    framed = start_tls("POP3", framed, &pop3.host, tls).await?;
                }
                Pop3Action::MessageReceived(email) => {
                    emails.push(email);
                }
                Pop3Action::Close => {
                    return Ok(emails);
                }
            }
        }

        if matches!(client.state(), Pop3State::Done | Pop3State::Error(_)) {
            break;
        }
    }

    Ok(emails)
}

/// Deliver an inbound email to the BBS message store via the forward handle.
///
/// Parses the email routing (destination callsign, message type) from the To:
/// address, converts email attachments to the forward engine's format, and
/// calls `receive_message` which handles BID dedup, filtering, and storage.
async fn deliver_inbound(forward: Option<&ForwardHandle>, email: &ReceivedEmail, gmail_mode: bool) {
    let routing = parse_email_routing(&email.to, gmail_mode);

    // Extract sender callsign from the From: header email address
    let from_call = extract_callsign_from_email(&email.from);

    // Split dst at '@' for hierarchical addressing (call@bbs)
    let (to, at_bbs) = if let Some(pos) = routing.dst.find('@') {
        (routing.dst[..pos].to_string(), routing.dst[pos + 1..].to_string())
    } else {
        (routing.dst.clone(), String::new())
    };

    // Generate a BID from the email's message-id or subject hash
    let bid = isp_bid(email);

    let attachments: Vec<crate::mail::Attachment> = email
        .attachments
        .iter()
        .map(|(name, data)| {
            crate::mail::Attachment::new(name.clone(), guess_content_type(name), data.clone())
        })
        .collect();

    log::info!(
        "ISP: delivering inbound from={} to={} at={} subject='{}' type={}",
        from_call,
        to,
        at_bbs,
        email.subject,
        routing.msg_type,
    );

    let Some(fwd) = forward else {
        log::warn!("ISP: inbound message received but forwarding is disabled");
        return;
    };

    let delivery = crate::mail::Delivery {
        msg_type: routing.msg_type,
        from: from_call,
        to,
        at_bbs,
        bid,
        subject: email.subject.clone(),
        body: bytes::Bytes::copy_from_slice(email.body.as_bytes()),
        attachments,
    };
    match fwd.receive_message(delivery).await {
        Ok(msg_id) => {
            log::info!("ISP: delivered inbound message #{msg_id}");
        }
        Err(reason) => {
            log::warn!("ISP: inbound message rejected: {reason}");
        }
    }
}

/// Build the well-known `station::Id` used as the ISP remote in the send queue.
fn isp_remote_id() -> station::Id {
    // SMTP is a valid 4-character callsign for use as a virtual remote.
    station::Id::parse("SMTP").expect("SMTP is a valid station ID")
}

/// Scan for email-routable messages and enqueue any that lack queue entries.
///
/// This runs once per poll cycle to discover new messages that need SMTP
/// delivery. Messages already in the queue are skipped (INSERT OR IGNORE).
async fn enqueue_isp_messages(
    messages: &crate::store::message::Handle,
    config: &IspConfig,
    isp_id: &station::Id,
) {
    let mut to_enqueue = Vec::new();

    let headers = match messages.all_headers() {
        Ok(v) => v,
        Err(e) => {
            log::error!("ISP store error: {e}");
            return;
        }
    };
    for header in headers {
        if header.forwarded_at.is_some() || header.killed || header.held {
            continue;
        }
        let dst = resolve_outbound_email(
            &header.to,
            &header.at,
            config.my_domain.as_deref(),
            config.remote_email.as_deref(),
        );
        if dst.is_some() {
            to_enqueue.push(header.id);
        }
    }

    for msg_id in to_enqueue {
        if let Err(e) = messages.enqueue_for_remotes(msg_id, vec![isp_id.clone()]) {
            log::error!("ISP enqueue_for_remotes({msg_id}): {e}");
        }
    }
}

/// Collect queued outbound messages for SMTP delivery.
///
/// Reads from the send queue for the ISP remote, then builds `IspOutbound`
/// structs with headers, bodies, and attachments for each pending message.
fn collect_queued_outbound(
    messages: &crate::store::message::Handle,
    config: &IspConfig,
    isp_id: &station::Id,
) -> Vec<IspOutbound> {
    let result: Result<Vec<IspOutbound>, StoreError> = (|| {
        let pending = messages.pending_for_remote(isp_id)?;
        let mut entries = Vec::new();

        for msg_id in pending {
            let header = match messages.get_header(msg_id) {
                Ok(Some(hdr)) => hdr,
                Ok(None) => continue,
                Err(e) => {
                    log::error!("ISP store error for message #{msg_id}: {e}");
                    continue;
                }
            };

            let Some(dst_email) = resolve_outbound_email(
                &header.to,
                &header.at,
                config.my_domain.as_deref(),
                config.remote_email.as_deref(),
            ) else {
                continue;
            };

            let body = match messages.read_body(header.id) {
                Ok(b) => b,
                Err(e) => {
                    log::error!("ISP store error reading body for message #{}: {e}", header.id);
                    continue;
                }
            };

            let attachments: Vec<(String, Vec<u8>)> = header
                .attachments
                .iter()
                .enumerate()
                .filter_map(|(i, att)| {
                    messages
                        .read_attachment(header.id, i)
                        .map(|data| (att.name.clone(), data))
                        .map_err(|e| {
                            log::error!(
                                "ISP store error reading attachment {} for message #{}: {e}",
                                att.name,
                                header.id,
                            );
                        })
                        .ok()
                })
                .collect();

            let from_email = format!(
                "{}@{}",
                header.from.to_ascii_lowercase(),
                config.my_domain.as_deref().unwrap_or("noded.local")
            );

            entries.push(IspOutbound {
                msg_id: header.id,
                email: OutboundEmail {
                    from: from_email,
                    to: dst_email,
                    subject: header.subject.clone(),
                    body,
                    attachments,
                },
            });
        }

        Ok(entries)
    })();

    match result {
        Ok(entries) => entries,
        Err(e) => {
            log::error!("ISP store error: {e}");
            Vec::new()
        }
    }
}

/// Confirm successful SMTP delivery via the send queue.
async fn confirm_isp_sent(
    forward: Option<&ForwardHandle>,
    msg_id: message::Id,
    isp_id: &station::Id,
) {
    let Some(fwd) = forward else {
        log::debug!("ISP: skipping confirmation for #{msg_id} (forwarding disabled)");
        return;
    };

    match fwd.confirm_sent(msg_id, isp_id.clone()).await {
        Ok(()) => log::info!("ISP: confirmed delivery of message #{msg_id}"),
        Err(e) => log::warn!("ISP: failed to confirm delivery of #{msg_id}: {e}"),
    }
}

/// Send an email via SMTP.
async fn send_smtp(
    smtp: &SmtpAccount,
    account: &Credentials,
    outbound: &IspOutbound,
    tls: &TlsConnector,
) -> Result<(), Error> {
    let mut framed = connect("SMTP", &smtp.host, smtp.port, smtp.security, tls).await?;
    let mut client = SmtpClient::new(smtp.clone(), account.clone(), outbound.email.clone());

    loop {
        let line = match framed.next().await {
            Some(Ok(l)) => l,
            Some(Err(source)) => return Err(Error::Read { what: "SMTP", source }),
            None => break,
        };

        let actions = client.process_line(&line);
        for action in actions {
            match action {
                SmtpAction::Send(cmd) => {
                    framed
                        .get_mut()
                        .write_all(cmd.as_bytes())
                        .await
                        .map_err(|source| Error::Write { what: "SMTP", source })?;
                }
                SmtpAction::StartTls => {
                    framed = start_tls("SMTP", framed, &smtp.host, tls).await?;
                }
                SmtpAction::Close => return Ok(()),
            }
        }

        if matches!(client.state(), SmtpState::Done | SmtpState::Error(_)) {
            break;
        }
    }

    Ok(())
}

/// An outbound message with its BBS message ID for tracking.
struct IspOutbound {
    msg_id: message::Id,
    email: OutboundEmail,
}

/// Resolve whether a message should be sent via ISP email.
///
/// Returns the destination email address, or `None` if not an email destination.
/// Messages addressed to the `remote_email` domain or with an `@` in the AT field
/// are candidates for ISP forwarding.
fn resolve_outbound_email(
    to: &str,
    at: &str,
    my_domain: Option<&str>,
    remote_email: Option<&str>,
) -> Option<String> {
    // If the AT field contains '@', it's already an email address
    if at.contains('@') {
        return Some(at.to_string());
    }

    // If configured remote_email matches the AT destination, build email
    if let Some(remote) = remote_email
        && at.eq_ignore_ascii_case(remote)
    {
        return Some(format!("{}@{remote}", to.to_ascii_lowercase()));
    }

    // If my_domain is set and AT matches, it's local — no ISP forwarding needed
    if my_domain.is_some_and(|domain| at.eq_ignore_ascii_case(domain)) {
        return None;
    }

    // If the TO itself contains '@', it's an email address
    to.contains('@').then(|| to.to_string())
}

/// Extract a callsign or identifier from an email From: header.
///
/// Handles formats like "N7LEM <n7lem@ampr.org>" or "n7lem@ampr.org".
fn extract_callsign_from_email(from: &str) -> String {
    // Check for "Name <email>" format
    if let Some(lt) = from.find('<')
        && let Some(gt) = from.find('>')
    {
        let email = &from[lt + 1..gt];
        return email.split('@').next().unwrap_or(email).to_ascii_uppercase();
    }
    // Plain email address
    from.split('@').next().unwrap_or(from).to_ascii_uppercase()
}

/// Generate a BID for an ISP-received message.
///
/// Uses a hash of the sender, subject and body to create a deterministic
/// BID for deduplication. Format: `ISP_XXXX` where XXXX is a hex hash.
fn isp_bid(email: &ReceivedEmail) -> String {
    let mut crc = crc32fast::Hasher::new();
    crc.update(email.from.as_bytes());
    crc.update(email.subject.as_bytes());
    crc.update(email.body.as_bytes());
    format!("ISP_{:08X}", crc.finalize())
}

/// Guess a MIME content type from a filename extension.
fn guess_content_type(name: &str) -> String {
    mime_guess::from_path(name).first_or_octet_stream().to_string()
}

/// Parsed routing information from an email address.
#[derive(Debug, Clone)]
pub struct EmailRouting {
    /// Destination callsign or BBS address.
    pub dst: String,
    pub msg_type: message::Type,
}

/// Parse email routing from the To: address.
///
/// Supports Gmail-mode `user+target|via` and prefix detection:
/// - `bull/` prefix → bulletin
/// - `nts/` prefix → NTS traffic
/// - Default → personal
pub fn parse_email_routing(to: &str, gmail_mode: bool) -> EmailRouting {
    // Extract local part (before @)
    let local = to.split('@').next().unwrap_or(to);

    if gmail_mode {
        // Gmail mode: user+target|via → target is the dst
        if let Some(plus_pos) = local.find('+') {
            let after_plus = &local[plus_pos + 1..];
            // Replace | with @ for hierarchical addressing
            let dst = after_plus.replace('|', "@");
            return EmailRouting {
                dst: dst.to_ascii_uppercase(),
                msg_type: message::Type::Personal,
            };
        }
    }

    // Check for type prefixes
    let lower = local.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("bull/") {
        return EmailRouting { dst: rest.to_ascii_uppercase(), msg_type: message::Type::Bulletin };
    }
    if let Some(rest) = lower.strip_prefix("nts/") {
        return EmailRouting { dst: rest.to_ascii_uppercase(), msg_type: message::Type::Traffic };
    }

    EmailRouting { dst: local.to_ascii_uppercase(), msg_type: message::Type::Personal }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::SinkExt;
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    enum Step {
        Say(&'static str),
        Expect(&'static str),
        Body,
        Tls,
    }
    use Step::*;

    async fn play(acceptor: TlsAcceptor, listener: TcpListener, script: Vec<Step>) {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut framed = lines(Box::new(tcp));
        for step in script {
            match step {
                Say(line) => framed.send(line).await.unwrap(),
                Expect(prefix) => {
                    let line = framed.next().await.unwrap().unwrap();
                    assert!(line.starts_with(prefix), "expected {prefix:?}, got {line:?}");
                }
                Body => while framed.next().await.unwrap().unwrap() != "." {},
                Tls => {
                    let parts = framed.into_parts();
                    assert!(parts.read_buf.is_empty(), "bytes before the handshake");
                    let secured = acceptor.accept(parts.io).await.unwrap();
                    framed = lines(Box::new(secured));
                }
            }
        }
    }

    async fn server(script: Vec<Step>) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor =
            crate::apps::tls::generate_self_signed("localhost").unwrap().acceptor().clone();
        (port, tokio::spawn(play(acceptor, listener, script)))
    }

    fn one_message_after_login() -> Vec<Step> {
        vec![
            Expect("USER user"),
            Say("+OK"),
            Expect("PASS pw"),
            Say("+OK"),
            Expect("STAT"),
            Say("+OK 1 40"),
            Expect("RETR 1"),
            Say("+OK"),
            Say("From: a@example.com"),
            Say("Subject: over tls"),
            Say(""),
            Say("hello"),
            Say("."),
            Expect("DELE 1"),
            Say("+OK"),
            Expect("QUIT"),
            Say("+OK bye"),
        ]
    }

    fn pop3(port: u16, security: Security) -> Pop3Account {
        Pop3Account { host: "127.0.0.1".into(), port, security }
    }

    fn account() -> Credentials {
        Credentials { name: "user".into(), password: "pw".into() }
    }

    #[tokio::test]
    async fn pop3_is_polled_over_tls_from_the_first_byte() {
        let mut script = vec![Tls, Say("+OK ready")];
        script.extend(one_message_after_login());
        let (port, served) = server(script).await;

        let emails = poll_pop3(
            &pop3(port, Security::Tls),
            &account(),
            &crate::apps::tls::testing::trust_anything(),
        )
        .await
        .unwrap();

        assert_eq!(emails.len(), 1);
        assert_eq!(emails[0].subject, "over tls");
        served.await.unwrap();
    }

    #[tokio::test]
    async fn pop3_upgrades_with_stls_before_sending_the_password() {
        let mut script = vec![Say("+OK ready"), Expect("STLS"), Say("+OK go ahead"), Tls];
        script.extend(one_message_after_login());
        let (port, served) = server(script).await;

        let emails = poll_pop3(
            &pop3(port, Security::StartTls),
            &account(),
            &crate::apps::tls::testing::trust_anything(),
        )
        .await
        .unwrap();

        assert_eq!(emails.len(), 1);
        served.await.unwrap();
    }

    #[tokio::test]
    async fn smtp_upgrades_with_starttls_before_authenticating() {
        let script = vec![
            Say("220 mail ready"),
            Expect("EHLO"),
            Say("250-mail"),
            Say("250 STARTTLS"),
            Expect("STARTTLS"),
            Say("220 go ahead"),
            Tls,
            Expect("EHLO"),
            Say("250 mail"),
            Expect("AUTH LOGIN"),
            Say("334 VXNlcm5hbWU6"),
            Expect("dXNlcg=="),
            Say("334 UGFzc3dvcmQ6"),
            Expect("cHc="),
            Say("235 ok"),
            Expect("MAIL FROM:<bbs@example.com>"),
            Say("250 ok"),
            Expect("RCPT TO:<someone@example.com>"),
            Say("250 ok"),
            Expect("DATA"),
            Say("354 go"),
            Body,
            Say("250 queued"),
            Expect("QUIT"),
        ];
        let (port, served) = server(script).await;
        let smtp = SmtpAccount {
            host: "127.0.0.1".into(),
            port,
            security: Security::StartTls,
            auth_needed: true,
            ehlo_name: None,
        };
        let outbound = IspOutbound {
            msg_id: message::Id(1),
            email: OutboundEmail {
                from: "bbs@example.com".into(),
                to: "someone@example.com".into(),
                subject: "over tls".into(),
                body: "hello".into(),
                attachments: Vec::new(),
            },
        };

        send_smtp(&smtp, &account(), &outbound, &crate::apps::tls::testing::trust_anything())
            .await
            .unwrap();

        served.await.unwrap();
    }

    #[test]
    fn parse_routing_simple() {
        let r = parse_email_routing("n7lem@ampr.org", false);
        assert_eq!(r.dst, "N7LEM");
        assert_eq!(r.msg_type, message::Type::Personal);
    }

    #[test]
    fn parse_routing_gmail_mode() {
        let r = parse_email_routing("sysop+n7lem@gmail.com", true);
        assert_eq!(r.dst, "N7LEM");
        assert_eq!(r.msg_type, message::Type::Personal);
    }

    #[test]
    fn parse_routing_gmail_with_via() {
        let r = parse_email_routing("sysop+n7lem|noam@gmail.com", true);
        assert_eq!(r.dst, "N7LEM@NOAM");
        assert_eq!(r.msg_type, message::Type::Personal);
    }

    #[test]
    fn parse_routing_bulletin_prefix() {
        let r = parse_email_routing("bull/allusa@ampr.org", false);
        assert_eq!(r.dst, "ALLUSA");
        assert_eq!(r.msg_type, message::Type::Bulletin);
    }

    #[test]
    fn parse_routing_nts_prefix() {
        let r = parse_email_routing("nts/w1aw@ampr.org", false);
        assert_eq!(r.dst, "W1AW");
        assert_eq!(r.msg_type, message::Type::Traffic);
    }

    #[test]
    fn parse_routing_no_at() {
        let r = parse_email_routing("N7LEM", false);
        assert_eq!(r.dst, "N7LEM");
        assert_eq!(r.msg_type, message::Type::Personal);
    }

    #[test]
    fn parse_routing_gmail_no_plus() {
        let r = parse_email_routing("user@gmail.com", true);
        assert_eq!(r.dst, "USER");
        assert_eq!(r.msg_type, message::Type::Personal);
    }

    #[test]
    fn extract_callsign_plain_email() {
        assert_eq!(extract_callsign_from_email("n7lem@ampr.org"), "N7LEM");
    }

    #[test]
    fn extract_callsign_angle_bracket() {
        assert_eq!(extract_callsign_from_email("John Doe <n7lem@ampr.org>"), "N7LEM");
    }

    #[test]
    fn extract_callsign_plain_call() {
        assert_eq!(extract_callsign_from_email("N7LEM"), "N7LEM");
    }

    fn received(from: &str, subject: &str, body: &str) -> ReceivedEmail {
        ReceivedEmail {
            from: from.into(),
            to: "n7lem@ampr.org".into(),
            subject: subject.into(),
            date: String::new(),
            body: body.into(),
            attachments: Vec::new(),
        }
    }

    #[test]
    fn the_bid_is_the_crc_of_sender_subject_and_body() {
        assert_eq!(isp_bid(&received("sender@test.com", "Hello World", "hello")), "ISP_EE82CB38");
        assert_eq!(
            isp_bid(&received("sender@test.com", "Hello World", "hello again")),
            "ISP_712DD764"
        );
    }

    #[test]
    fn resolve_outbound_at_has_email() {
        let result = resolve_outbound_email("N7LEM", "user@example.com", None, None);
        assert_eq!(result.as_deref(), Some("user@example.com"));
    }

    #[test]
    fn resolve_outbound_remote_email_match() {
        let result =
            resolve_outbound_email("N7LEM", "AMPR.ORG", Some("noded.local"), Some("ampr.org"));
        assert_eq!(result.as_deref(), Some("n7lem@ampr.org"));
    }

    #[test]
    fn resolve_outbound_local_domain_no_fwd() {
        let result = resolve_outbound_email("N7LEM", "noded.local", Some("noded.local"), None);
        assert_eq!(result, None);
    }

    #[test]
    fn resolve_outbound_to_contains_at() {
        let result = resolve_outbound_email("user@example.com", "", None, None);
        assert_eq!(result.as_deref(), Some("user@example.com"));
    }

    #[test]
    fn resolve_outbound_no_match() {
        let result = resolve_outbound_email("N7LEM", "NOAM", Some("noded.local"), Some("ampr.org"));
        assert_eq!(result, None);
    }

    #[test]
    fn guess_content_type_known() {
        assert_eq!(guess_content_type("photo.jpg"), "image/jpeg");
        assert_eq!(guess_content_type("doc.pdf"), "application/pdf");
        assert_eq!(guess_content_type("readme.txt"), "text/plain");
    }

    #[test]
    fn guess_content_type_unknown() {
        assert_eq!(guess_content_type("file.no-such-type"), "application/octet-stream");
    }
}
