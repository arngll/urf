// SPDX-License-Identifier: ISC

//! ISP gateway runtime — spawns async tasks for POP3 polling and SMTP sending.
//!
//! Drives the POP3/SMTP state machines over real TCP connections, bridging
//! between internet email and the BBS message store.
//!
//! Design: [email-address](/docs/stationd/design/email-address.md)

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use winnow::ascii::Caseless;
use winnow::combinator::{alt, preceded};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::{rest, take_till};

use futures_util::StreamExt;
use internet_utils::MOST_COPIES;
use messagesd_client::Refusal;
use messagesd_client::forward::{self, Rejection};
use messagesd_client::message::Requester;
use rustls_pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;
use tokio_util::codec::{AnyDelimiterCodec, AnyDelimiterCodecError, Framed};
use tokio_util::sync::CancellationToken;
use urf::station;
use urf_config::IspConfig;
use urf_config::Pop3Account;
use urf_config::Security;
use urf_config::SmtpAccount;
use urf_mail::email::Address;
use urf_mail::message;

use super::pop3_client::{
    Action as Pop3Action, Client as Pop3Client, ReceivedEmail, ServerCopy, State as Pop3State,
};
use super::smtp_client::{
    Action as SmtpAction, Client as SmtpClient, OutboundEmail, State as SmtpState,
};

const ANSWERS_WITHIN: Duration = Duration::from_secs(600);
const BLOCK: usize = 64 * 1024;

/// Start the ISP gateway background task.
///
/// Spawns a tokio task that periodically polls POP3 for inbound mail
/// and sends outbound mail via SMTP. Shuts down cleanly when `cancel`
/// is triggered.
pub fn start_isp_gateway(
    config: IspConfig,
    messages: messagesd_client::message::Handle,
    forward: forward::Handle,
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
            urf::duration::friendly(config.poll_interval),
        );
    }

    let interval = config.poll_interval;
    let mut gateway = Gateway::new(config, messages, forward);
    tokio::spawn(async move {
        loop {
            gateway.poll().await;

            tokio::select! {
                () = cancel.cancelled() => {
                    log::info!("ISP gateway: shutting down");
                    break;
                }
                () = tokio::time::sleep(interval) => {}
            }
        }
    })
}

struct Gateway {
    config: IspConfig,
    messages: messagesd_client::message::Handle,
    forward: forward::Handle,
    tls: TlsConnector,
    clock: urf::time::Clock,
    accepted: BTreeSet<message::Id>,
}

impl Gateway {
    fn new(
        config: IspConfig,
        messages: messagesd_client::message::Handle,
        forward: forward::Handle,
    ) -> Self {
        Self {
            config,
            messages,
            forward,
            tls: client_connector(),
            clock: urf::time::Clock::system(),
            accepted: BTreeSet::new(),
        }
    }

    async fn poll(&mut self) {
        let Self { config, messages, forward, tls, clock, accepted } = self;
        if let Some(pop3) = &config.pop3
            && let Err(e) = poll_pop3(pop3, tls, forward, config).await
        {
            log::warn!("ISP POP3 poll error: {e}");
        }

        if let Some(smtp) = &config.smtp {
            let isp_id = isp_remote_id();
            confirm_isp_sent(forward, accepted, &isp_id).await;
            enqueue_isp_messages(messages, config, &isp_id, clock.now()).await;
            for email in collect_queued_outbound(messages, config, &isp_id).await {
                if accepted.contains(&email.msg_id) {
                    continue;
                }
                if let Err(e) = send_smtp(smtp, &email, tls).await {
                    log::warn!("ISP SMTP send error for msg {}: {}", email.msg_id, e);
                } else {
                    accepted.insert(email.msg_id);
                    confirm_isp_sent(forward, accepted, &isp_id).await;
                }
            }
        }
    }
}

fn client_connector() -> TlsConnector {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config = internet_utils::tls::client().with_root_certificates(roots).with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

trait Wire: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Wire for T {}

type Lines = Framed<Box<dyn Wire>, AnyDelimiterCodec>;

fn lines(io: Box<dyn Wire>) -> Lines {
    let codec = AnyDelimiterCodec::new_with_max_length(
        b"\n".to_vec(),
        b"\r\n".to_vec(),
        internet_utils::serve::MAX_LINE_LEN,
    );
    Framed::new(io, codec)
}

async fn unless_silent<T>(
    what: &'static str,
    host: &str,
    answer: impl Future<Output = T>,
) -> Result<T, Error> {
    tokio::time::timeout(ANSWERS_WITHIN, answer)
        .await
        .map_err(|_| Error::Silent { what, host: host.to_owned() })
}

async fn receive(framed: &mut Lines, what: &'static str, host: &str) -> Result<Vec<u8>, Error> {
    match unless_silent(what, host, framed.next()).await? {
        Some(Ok(line)) => Ok(line.strip_suffix(b"\r").unwrap_or(&line).to_vec()),
        Some(Err(source)) => Err(Error::Read { what, source }),
        None => Err(Error::Closed { what, host: host.to_owned() }),
    }
}

async fn send(
    framed: &mut Lines,
    what: &'static str,
    host: &str,
    command: &str,
) -> Result<(), Error> {
    let stream = framed.get_mut();
    for block in command.as_bytes().chunks(BLOCK) {
        unless_silent(what, host, stream.write_all(block))
            .await?
            .map_err(|source| Error::Write { what, source })?;
    }
    unless_silent(what, host, stream.flush()).await?.map_err(|source| Error::Write { what, source })
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("{what} connect {addr}: {source}")]
    Connect { what: &'static str, addr: String, source: std::io::Error },
    #[error("{what} {host}: bytes arrived before the TLS handshake")]
    EarlyBytes { what: &'static str, host: String },
    #[error("{what} {host}: {source}")]
    ServerName { what: &'static str, host: String, source: rustls_pki_types::InvalidDnsNameError },
    #[error("{what} TLS to {host}: {source}")]
    Tls { what: &'static str, host: String, source: std::io::Error },
    #[error("{what} read: {source}")]
    Read { what: &'static str, source: AnyDelimiterCodecError },
    #[error("{what} write: {source}")]
    Write { what: &'static str, source: std::io::Error },
    #[error("{what} {host}: {reason}")]
    Refused { what: &'static str, host: String, reason: String },
    #[error("{what} {host}: no answer within {}", urf::duration::friendly(ANSWERS_WITHIN))]
    Silent { what: &'static str, host: String },
    #[error("{what} {host}: the server closed the connection before the session was over")]
    Closed { what: &'static str, host: String },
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
    let secured = unless_silent(what, host, tls.connect(name, parts.io))
        .await?
        .map_err(|source| Error::Tls { what, host: host.to_owned(), source })?;
    Ok(lines(Box::new(secured)))
}

/// Poll POP3 server and deliver received emails.
async fn poll_pop3(
    pop3: &Pop3Account,
    tls: &TlsConnector,
    forward: &forward::Handle,
    config: &IspConfig,
) -> Result<(), Error> {
    let mut framed = connect("POP3", &pop3.host, pop3.port, pop3.security, tls).await?;
    let mut client = Pop3Client::new(
        &pop3.login.name,
        &pop3.login.password,
        pop3.security == Security::StartTls,
    );

    loop {
        let line = receive(&mut framed, "POP3", &pop3.host).await?;
        let mut actions = VecDeque::from(client.process_line(&line));
        while let Some(action) = actions.pop_front() {
            match action {
                Pop3Action::Send(cmd) => send(&mut framed, "POP3", &pop3.host, &cmd).await?,
                Pop3Action::StartTls => {
                    framed = start_tls("POP3", framed, &pop3.host, tls).await?;
                }
                Pop3Action::MessageReceived(email) => {
                    let copy = deliver_inbound(forward, &email, config, &pop3.login.name).await;
                    actions.extend(client.settle(copy));
                }
                Pop3Action::Close => {
                    let Pop3State::Error(reason) = client.state() else { return Ok(()) };
                    return Err(Error::Refused {
                        what: "POP3",
                        host: pop3.host.clone(),
                        reason: reason.clone(),
                    });
                }
            }
        }
    }
}

/// Deliver an inbound email to the BBS message store through the forward
/// handle.
///
/// The destination callsigns and the message types come from the To: and Cc:
/// addresses.  `receive_from_internet` handles BID dedup, filtering, and storage.
async fn deliver_inbound(
    forward: &forward::Handle,
    email: &ReceivedEmail,
    config: &IspConfig,
    account: &str,
) -> ServerCopy {
    let sender = match email.from.parse::<Address>() {
        Ok(sender) => sender,
        Err(e) => {
            log::warn!(
                "ISP: inbound message '{}' not stored, left on the POP3 server: its From {e}",
                email.subject,
            );
            return ServerCopy::Keep;
        }
    };

    let mut server_copy = ServerCopy::Delete;
    for StationCopy { bid, routing } in station_copies(email, config, account) {
        let message::Columns { to, at } = routing.dst.columns();
        log::info!(
            "ISP: delivering inbound from={sender} to={to} at={at} subject='{}' type={}",
            email.subject,
            routing.msg_type,
        );

        let delivery = urf_mail::Delivery {
            msg_type: routing.msg_type,
            from: message::Originator::Email(sender.clone()),
            dst: routing.dst,
            bid: Some(bid),
            subject: email.subject.clone(),
            body: bytes::Bytes::copy_from_slice(email.body.as_bytes()),
            attachments: email.attachments.clone(),
        };
        match forward.receive_from_internet(delivery).await {
            Ok(msg_id) => log::info!("ISP: delivered inbound message #{msg_id}"),
            Err(
                refusal @ (Rejection::Filtered | Rejection::NoGateway | Rejection::DuplicateBid(_)),
            ) => log::warn!("ISP: inbound message to {to} rejected: {refusal}"),
            Err(e) => {
                log::warn!("ISP: inbound message to {to} not stored, left on the POP3 server: {e}");
                server_copy = ServerCopy::Keep;
            }
        }
    }
    server_copy
}

struct StationCopy {
    bid: message::Bid,
    routing: EmailRouting,
}

fn station_copies(email: &ReceivedEmail, config: &IspConfig, account: &str) -> Vec<StationCopy> {
    let mut copies: Vec<StationCopy> = Vec::new();
    let mut left_out = 0;
    for address in email.recipients.iter().filter(|address| is_ours(address, config, account)) {
        let Some(routing) = parse_email_routing(address, config.gmail_mode) else {
            log::warn!("ISP: inbound message '{}': {address:?} is not an addressee", email.subject);
            continue;
        };
        if copies.iter().any(|copy| copy.routing == routing) {
            continue;
        }
        if copies.len() == MOST_COPIES {
            left_out += 1;
            continue;
        }
        copies.push(StationCopy { bid: isp_bid(email, address), routing });
    }
    if left_out > 0 {
        log::warn!(
            "ISP: inbound message '{}' has more than {MOST_COPIES} addressees here, the most that \
             get a copy; addresses left out: {left_out}",
            email.subject,
        );
    }
    if copies.is_empty() {
        let sysop = message::Recipient::sysop();
        copies.push(StationCopy {
            bid: isp_bid(email, &sysop),
            routing: EmailRouting {
                dst: message::Destination::Station { to: sysop, at: None },
                msg_type: message::Type::Personal,
            },
        });
    }
    copies
}

fn is_ours(address: &str, config: &IspConfig, account: &str) -> bool {
    let Some((local, domain)) = address.rsplit_once('@') else { return false };
    if !config.gmail_mode {
        return domain.eq_ignore_ascii_case(&config.my_domain);
    }
    let Some((name, _addressee)) = local.split_once('+') else { return false };
    match account.rsplit_once('@') {
        Some((account_name, account_domain)) => {
            name.eq_ignore_ascii_case(account_name) && domain.eq_ignore_ascii_case(account_domain)
        }
        None => name.eq_ignore_ascii_case(account),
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
    messages: &messagesd_client::message::Handle,
    config: &IspConfig,
    isp_id: &station::Id,
    now: jiff::Timestamp,
) {
    let relay = config.remote_email.as_deref().and_then(message::At::new);
    let to_enqueue = match messages.unforwarded_email(relay.as_ref()).await {
        Ok(ids) => ids,
        Err(e) => {
            log::error!("ISP store error: {e}");
            return;
        }
    };

    for msg_id in to_enqueue {
        if let Err(e) =
            messages.enqueue_for_remotes(msg_id, std::slice::from_ref(isp_id), now).await
        {
            log::error!("ISP enqueue_for_remotes({msg_id}): {e}");
        }
    }
}

/// Collect queued outbound messages for SMTP delivery.
///
/// Reads from the send queue for the ISP remote, then builds `IspOutbound`
/// structs with headers, bodies, and attachments for each pending message.
async fn collect_queued_outbound(
    messages: &messagesd_client::message::Handle,
    config: &IspConfig,
    isp_id: &station::Id,
) -> Vec<IspOutbound> {
    let result: Result<Vec<IspOutbound>, messagesd_client::Error> = async {
        let pending = messages.pending_for_remote(isp_id).await?;
        let mut entries = Vec::new();

        for msg_id in pending {
            let header = match messages.get_header(msg_id, Requester::Station).await {
                Ok(hdr) => hdr,
                Err(messagesd_client::Error::Refused(Refusal::NotFound(_))) => continue,
                Err(e) => {
                    log::error!("ISP store error for message #{msg_id}: {e}");
                    continue;
                }
            };

            let Some(dst_email) =
                resolve_outbound_email(&header.dst, config.remote_email.as_deref())
            else {
                continue;
            };

            let body = match messages.read_body(header.id, Requester::Station).await {
                Ok(b) => b,
                Err(e) => {
                    log::error!("ISP store error reading body for message #{}: {e}", header.id);
                    continue;
                }
            };

            let attachments = match attachments(messages, &header).await {
                Ok(attachments) => attachments,
                Err(e) => {
                    log::error!(
                        "ISP store error reading an attachment of message #{}, kept queued: {e}",
                        header.id,
                    );
                    continue;
                }
            };

            let domain = &config.my_domain;
            let from_email = from_email(&header.from, domain);

            entries.push(IspOutbound {
                msg_id: header.id,
                email: OutboundEmail {
                    from: from_email,
                    to: dst_email,
                    subject: header.subject.clone(),
                    body,
                    attachments,
                    message_id: format!("{}.{}@{domain}", header.id, header.created.as_second()),
                    date: header.created,
                },
            });
        }

        Ok(entries)
    }
    .await;

    match result {
        Ok(entries) => entries,
        Err(e) => {
            log::error!("ISP store error: {e}");
            Vec::new()
        }
    }
}

async fn attachments(
    messages: &messagesd_client::message::Handle,
    header: &message::Header,
) -> Result<Vec<urf_mail::Attachment>, messagesd_client::Error> {
    let files = messages.read_attachments(header, Requester::Station).await?;
    let attachments = header.attachments.iter().zip(files).map(|(described, data)| {
        urf_mail::Attachment::new(described.name.clone(), described.content_type.clone(), data)
    });
    Ok(attachments.collect())
}

/// Confirm successful SMTP delivery via the send queue.
async fn confirm_isp_sent(
    forward: &forward::Handle,
    accepted: &mut BTreeSet<message::Id>,
    isp_id: &station::Id,
) {
    for msg_id in std::mem::take(accepted) {
        match forward.confirm_sent(msg_id, *isp_id).await {
            Ok(()) => log::info!("ISP: confirmed delivery of message #{msg_id}"),
            Err(e) => {
                log::warn!("ISP: failed to confirm delivery of #{msg_id}: {e}");
                accepted.insert(msg_id);
            }
        }
    }
}

/// Send an email via SMTP.
async fn send_smtp(
    smtp: &SmtpAccount,
    outbound: &IspOutbound,
    tls: &TlsConnector,
) -> Result<(), Error> {
    let framed = connect("SMTP", &smtp.host, smtp.port, smtp.security, tls).await?;
    smtp_session(framed, smtp, outbound, tls).await
}

async fn smtp_session(
    mut framed: Lines,
    smtp: &SmtpAccount,
    outbound: &IspOutbound,
    tls: &TlsConnector,
) -> Result<(), Error> {
    let mut client = SmtpClient::new(smtp.clone(), outbound.email.clone());

    loop {
        let line = receive(&mut framed, "SMTP", &smtp.host).await?;
        let actions = client.process_line(&String::from_utf8_lossy(&line));
        for action in actions {
            match action {
                SmtpAction::Send(cmd) => {
                    let sent = send(&mut framed, "SMTP", &smtp.host, &cmd).await;
                    match sent {
                        Err(e) if *client.state() == SmtpState::Done => log::info!(
                            "ISP: the server accepted message #{}, but QUIT was not sent: {e}",
                            outbound.msg_id,
                        ),
                        sent => sent?,
                    }
                }
                SmtpAction::StartTls => {
                    framed = start_tls("SMTP", framed, &smtp.host, tls).await?;
                }
                SmtpAction::Close => {
                    let SmtpState::Error(reason) = client.state() else { return Ok(()) };
                    return Err(Error::Refused {
                        what: "SMTP",
                        host: smtp.host.clone(),
                        reason: reason.clone(),
                    });
                }
            }
        }
    }
}

/// An outbound message with its BBS message ID for tracking.
struct IspOutbound {
    msg_id: message::Id,
    email: OutboundEmail,
}

fn from_email(from: &message::Originator, domain: &str) -> String {
    match from {
        message::Originator::Station(sender) => format!("{}@{domain}", sender.to_ascii_lowercase()),
        message::Originator::Email(address) => address.to_string(),
    }
}

/// Resolve whether a message should be sent via ISP email.
///
/// Returns the destination email address, or `None` if not an email destination.
/// Messages addressed to the `remote_email` domain or with an `@` in the AT field
/// are candidates for ISP forwarding.
fn resolve_outbound_email(
    dst: &message::Destination,
    remote_email: Option<&str>,
) -> Option<String> {
    match dst {
        message::Destination::Email(address) => Some(address.to_string()),
        message::Destination::Station { to, at: Some(at) } => remote_email
            .filter(|remote| at.is_named(remote))
            .map(|remote| format!("{}@{remote}", to.to_ascii_lowercase())),
        message::Destination::Station { at: None, .. } => None,
    }
}

/// Generate a BID for an ISP-received message.
///
/// The BID contains a hash of `recipient` and every other field of the
/// email, so that the same email always gets the same BID and a duplicate
/// is recognized.
/// The format is `ISP_XXXXXXXX`, where the X's are the hash in base 32.
fn isp_bid(email: &ReceivedEmail, recipient: &str) -> message::Bid {
    let mut parts: Vec<&[u8]> = vec![
        email.message_id.as_deref().unwrap_or_default().as_bytes(),
        email.date.as_deref().unwrap_or_default().as_bytes(),
        email.from.as_bytes(),
        recipient.as_bytes(),
        email.subject.as_str().as_bytes(),
        email.body.as_bytes(),
    ];
    for attachment in &email.attachments {
        parts.extend([
            attachment.name.as_str().as_bytes(),
            attachment.content_type.as_bytes(),
            &attachment.data[..],
        ]);
    }
    message::Bid::hashed(message::Origin::Isp, &parts)
}

/// Parsed routing information from an email address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EmailRouting {
    pub dst: message::Destination,
    pub msg_type: message::Type,
}

/// Parse email routing from a To: or Cc: address.
///
/// Supports Gmail-mode `user+target|via` and prefix detection:
/// - `bull/` prefix → bulletin
/// - `nts/` prefix → NTS traffic
/// - Default → personal
pub(crate) fn parse_email_routing(to: &str, gmail_mode: bool) -> Option<EmailRouting> {
    let local = internet_utils::rfc822::local_part(to);
    let routed = |dst: &str, msg_type| {
        let (to, at) = message::parse_to_at(dst)?;
        let dst = message::Destination::Station { to, at };
        message::is_addressable(&dst).then_some(EmailRouting { dst, msg_type })
    };
    let mut input = local;
    if gmail_mode
        && let Ok(target) =
            preceded((take_till::<_, _, ContextError>(0.., '+'), '+'), rest).parse_next(&mut input)
    {
        return routed(&target.replace('|', "@"), message::Type::Personal);
    }
    let mut input = local;
    let (dst, msg_type) = alt((
        preceded(Caseless("bull/"), rest).map(|dst| (dst, message::Type::Bulletin)),
        preceded(Caseless("nts/"), rest).map(|dst| (dst, message::Type::Traffic)),
        rest::<_, ContextError>.map(|dst| (dst, message::Type::Personal)),
    ))
    .parse_next(&mut input)
    .unwrap_or((local, message::Type::Personal));
    routed(dst, msg_type)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::SinkExt;
    use messagesd::store::Stores;
    use messagesd::test_util::{Served, served};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;
    use urf_config::Credentials;
    use urf_mail::message::testing::{NOW, originator, station};

    #[tokio::test]
    async fn isp_queue_records_the_poll_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("messages.db");
        let Served { client, stores } =
            messagesd::test_util::served_in(dir.path(), &urf::station::testing::id("N7LEM"));
        let messages = client.messages;
        let mut header = urf_mail::message::testing::new_message(
            message::Type::Personal,
            "W1AW",
            "N7LEM",
            "Clock",
            jiff::Timestamp::UNIX_EPOCH,
        );
        header.dst = message::Destination::Email("operator@example.net".parse().unwrap());
        let id = stores.messages.create_message(header, "text").unwrap();
        let config = IspConfig {
            smtp: None,
            pop3: None,
            gmail_mode: false,
            my_domain: "example.org".into(),
            poll_interval: std::time::Duration::from_secs(60),
            remote_email: None,
        };
        enqueue_isp_messages(
            &messages,
            &config,
            &isp_remote_id(),
            jiff::Timestamp::constant(1_700_000_000, 0),
        )
        .await;
        assert_eq!(messages.pending_for_remote(&isp_remote_id()).await.unwrap(), vec![id]);
        let db = rusqlite::Connection::open(&path).unwrap();
        let created: String =
            db.query_row("SELECT created FROM send_queue", [], |row| row.get(0)).unwrap();
        assert_eq!(created, "2023-11-14T22:13:20.000000000Z");
    }

    #[tokio::test]
    async fn a_message_whose_attachment_cannot_be_read_stays_queued_and_is_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("messages.db");
        let Served { client, stores } =
            messagesd::test_util::served_in(dir.path(), &urf::station::testing::id("N7LEM"));
        let messages = client.messages;
        let map = urf_mail::Attachment::new("map.png".into(), "image/png".into(), vec![1, 2, 3]);
        let notes = urf_mail::Attachment::new("notes.txt".into(), "text/plain".into(), vec![4, 5]);
        let mut new = urf_mail::message::testing::new_message(
            message::Type::Personal,
            "W1AW",
            "N7LEM",
            "Map",
            jiff::Timestamp::UNIX_EPOCH,
        );
        new.dst = message::Destination::Email("operator@example.net".parse().unwrap());
        new.attachments = vec![map.clone(), notes.clone()];
        let id = stores.messages.create_message(new, "text").unwrap();
        let config = IspConfig {
            smtp: None,
            pop3: None,
            gmail_mode: false,
            my_domain: "example.org".into(),
            poll_interval: std::time::Duration::from_secs(60),
            remote_email: None,
        };
        let isp = isp_remote_id();
        enqueue_isp_messages(&messages, &config, &isp, jiff::Timestamp::UNIX_EPOCH).await;
        let to_send = async || -> Vec<(message::Id, Vec<urf_mail::Attachment>)> {
            collect_queued_outbound(&messages, &config, &isp)
                .await
                .into_iter()
                .map(|outbound| (outbound.msg_id, outbound.email.attachments))
                .collect()
        };
        assert_eq!(to_send().await, [(id, vec![map, notes])]);

        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute("DELETE FROM attachment_data", []).unwrap();

        assert!(to_send().await.is_empty());
        assert_eq!(messages.pending_for_remote(&isp).await.unwrap(), [id]);
    }

    enum Step {
        Say(&'static str),
        SayBytes(&'static [u8]),
        Expect(&'static str),
        Body,
        Tls,
    }
    use Step::*;

    async fn heard(framed: &mut Lines) -> String {
        String::from_utf8(receive(framed, "test", "client").await.unwrap()).unwrap()
    }

    async fn play(acceptor: TlsAcceptor, listener: TcpListener, script: Vec<Step>) {
        let (tcp, _) = listener.accept().await.unwrap();
        follow(acceptor, lines(Box::new(tcp)), script).await;
    }

    async fn follow(acceptor: TlsAcceptor, mut framed: Lines, script: Vec<Step>) {
        for step in script {
            match step {
                Say(line) => framed.send(line).await.unwrap(),
                SayBytes(line) => {
                    framed.get_mut().write_all(line).await.unwrap();
                    framed.get_mut().write_all(b"\r\n").await.unwrap();
                }
                Expect(prefix) => {
                    let line = heard(&mut framed).await;
                    assert!(line.starts_with(prefix), "expected {prefix:?}, got {line:?}");
                }
                Body => while heard(&mut framed).await != "." {},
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
        (port, tokio::spawn(play(acceptor(), listener, script)))
    }

    fn acceptor() -> TlsAcceptor {
        internet_utils::tls::testing::generate_self_signed("localhost").unwrap().acceptor().clone()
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
            Say("To: n7lem@example.org"),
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
        Pop3Account { host: "127.0.0.1".into(), port, security, login: account() }
    }

    fn config() -> IspConfig {
        IspConfig {
            smtp: None,
            pop3: None,
            gmail_mode: false,
            my_domain: "example.org".into(),
            poll_interval: std::time::Duration::from_secs(60),
            remote_email: None,
        }
    }

    fn account() -> Credentials {
        Credentials { name: "user".into(), password: "pw".into() }
    }

    fn over_tls() -> urf_mail::Delivery {
        urf_mail::Delivery {
            msg_type: message::Type::Personal,
            from: originator("SMTP:a@example.com"),
            dst: station("N7LEM", ""),
            bid: message::Bid::new("ISP_96AREG55"),
            subject: "over tls".into(),
            body: bytes::Bytes::from_static(b"hello"),
            attachments: Vec::new(),
        }
    }

    async fn polled(
        script: Vec<Step>,
        security: Security,
        messagesd: &Served,
    ) -> (Result<(), String>, Vec<urf_mail::Delivery>) {
        let (port, served) = server(script).await;
        let forward = messagesd.client.forward(&[]);
        let tls = internet_utils::tls::testing::trust_anything();

        let polled = poll_pop3(&pop3(port, security), &tls, &forward, &config()).await;

        served.await.unwrap();
        (polled.map_err(|e| e.to_string()), stored(&messagesd.stores))
    }

    fn stored(stores: &Stores) -> Vec<urf_mail::Delivery> {
        let headers = stores.messages.all_headers().unwrap();
        headers
            .into_iter()
            .map(|header| urf_mail::Delivery {
                msg_type: header.msg_type,
                from: header.from,
                dst: header.dst,
                bid: Some(header.bid),
                subject: header.subject,
                body: stores.messages.read_body(header.id).unwrap(),
                attachments: Vec::new(),
            })
            .collect()
    }

    #[tokio::test]
    async fn pop3_is_polled_over_tls_from_the_first_byte() {
        let mut script = vec![Tls, Say("+OK ready")];
        script.extend(one_message_after_login());

        let (polled, delivered) = polled(script, Security::Tls, &served()).await;

        assert_eq!(polled, Ok(()));
        assert_eq!(delivered, [over_tls()]);
    }

    #[tokio::test]
    async fn pop3_upgrades_with_stls_before_sending_the_password() {
        let mut script = vec![Say("+OK ready"), Expect("STLS"), Say("+OK go ahead"), Tls];
        script.extend(one_message_after_login());

        let (polled, delivered) = polled(script, Security::StartTls, &served()).await;

        assert_eq!(polled, Ok(()));
        assert_eq!(delivered, [over_tls()]);
    }

    #[tokio::test]
    async fn a_message_the_store_failed_to_take_stays_on_the_pop3_server() {
        let script = vec![
            Say("+OK ready"),
            Expect("USER user"),
            Say("+OK"),
            Expect("PASS pw"),
            Say("+OK"),
            Expect("STAT"),
            Say("+OK 1 40"),
            Expect("RETR 1"),
            Say("+OK"),
            Say("From: a@example.com"),
            Say("To: n7lem@example.org"),
            Say("Subject: over tls"),
            Say(""),
            Say("hello"),
            Say("."),
            Expect("QUIT"),
        ];

        let messagesd = served();
        messagesd.client.quiesce().await.unwrap();
        let (polled, delivered) = polled(script, Security::None, &messagesd).await;

        assert_eq!(polled, Ok(()));
        assert_eq!(delivered, []);
    }

    #[tokio::test]
    async fn a_message_already_in_the_store_is_deleted_from_the_pop3_server() {
        let mut script = vec![Say("+OK ready")];
        script.extend(one_message_after_login());

        let messagesd = served();
        messagesd.client.messages.submit(over_tls()).await.unwrap();
        let (polled, delivered) = polled(script, Security::None, &messagesd).await;

        assert_eq!(polled, Ok(()));
        assert_eq!(delivered, [over_tls()]);
    }

    #[tokio::test]
    async fn an_email_with_a_long_line_and_a_character_outside_utf_8_is_delivered() {
        let script = vec![
            Say("+OK ready"),
            Expect("USER user"),
            Say("+OK"),
            Expect("PASS pw"),
            Say("+OK"),
            Expect("STAT"),
            Say("+OK 1 5100"),
            Expect("RETR 1"),
            Say("+OK"),
            Say("From: a@example.com"),
            Say("To: n7lem@example.org"),
            Say("Subject: over tls"),
            Say("Content-Type: text/plain; charset=iso-8859-1"),
            Say(""),
            SayBytes(b"caf\xe9"),
            SayBytes(&[b'a'; 5000]),
            Say("."),
            Expect("DELE 1"),
            Say("+OK"),
            Expect("QUIT"),
        ];

        let (polled, delivered) = polled(script, Security::None, &served()).await;

        assert_eq!(polled, Ok(()));
        assert_eq!(
            delivered,
            [urf_mail::Delivery {
                bid: message::Bid::new("ISP_DQVRFZSA"),
                body: bytes::Bytes::from(format!("café\n{}", "a".repeat(5000))),
                ..over_tls()
            }]
        );
    }

    #[tokio::test]
    async fn a_command_is_flushed_to_the_server() {
        let (near, mut far) = tokio::io::duplex(64);
        let mut framed = lines(Box::new(tokio::io::BufStream::new(near)));
        send(&mut framed, "POP3", "client", "STAT\r\n").await.unwrap();
        drop(framed);
        let mut heard = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut far, &mut heard).await.unwrap();
        assert_eq!(heard, "STAT\r\n");
    }

    async fn within_an_hour<T>(waiting: impl Future<Output = T>) -> T {
        tokio::time::timeout(std::time::Duration::from_secs(3600), waiting)
            .await
            .expect("the gateway gives the server up")
    }

    async fn accepted_and_never_answered(listener: &TcpListener) -> TcpStream {
        let (server, _) = listener.accept().await.unwrap();
        tokio::time::pause();
        server
    }

    async fn polling_a_silent_server(security: Security) -> (String, std::time::Duration) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let account = pop3(listener.local_addr().unwrap().port(), security);
        let config = config();
        let forward = served().client.forward(&[]);
        let tls = internet_utils::tls::testing::trust_anything();
        let start = tokio::time::Instant::now();
        let (polled, _server) = within_an_hour(async {
            tokio::join!(
                poll_pop3(&account, &tls, &forward, &config),
                accepted_and_never_answered(&listener)
            )
        })
        .await;
        (polled.unwrap_err().to_string(), start.elapsed())
    }

    #[tokio::test]
    async fn a_pop3_server_that_does_not_greet_us_within_ten_minutes_is_given_up() {
        let (why, took) = polling_a_silent_server(Security::None).await;
        assert_eq!(why, "POP3 127.0.0.1: no answer within 10m");
        assert_eq!(took.as_secs(), 600);
    }

    #[tokio::test]
    async fn a_server_that_does_not_answer_the_tls_handshake_within_ten_minutes_is_given_up() {
        let (why, took) = polling_a_silent_server(Security::Tls).await;
        assert_eq!(why, "POP3 127.0.0.1: no answer within 10m");
        assert_eq!(took.as_secs(), 600);
    }

    #[tokio::test]
    async fn the_gateway_logs_that_a_server_is_silent_and_connects_again_at_the_next_poll() {
        use urf::telemetry::testing::{keep_warnings, warnings_about};
        keep_warnings();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = IspConfig {
            smtp: None,
            pop3: Some(pop3(listener.local_addr().unwrap().port(), Security::None)),
            gmail_mode: false,
            my_domain: "example.org".into(),
            poll_interval: std::time::Duration::from_secs(60),
            remote_email: None,
        };
        let messagesd = served().client;
        let forward = messagesd.forward(&[]);
        let start = tokio::time::Instant::now();
        let gateway =
            start_isp_gateway(config, messagesd.messages, forward, CancellationToken::new());
        let _silent = accepted_and_never_answered(&listener).await;
        let _again = within_an_hour(listener.accept()).await.unwrap();
        assert_eq!(start.elapsed().as_secs(), 660);
        assert_eq!(
            warnings_about("ISP POP3 poll error"),
            ["ISP POP3 poll error: POP3 127.0.0.1: no answer within 10m"]
        );
        gateway.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_takes_none_of_a_message_within_ten_minutes_is_given_up() {
        let (near, _far) = tokio::io::duplex(64);
        let mut framed = lines(Box::new(near));
        let start = tokio::time::Instant::now();
        let sent = within_an_hour(send(&mut framed, "SMTP", "mail", &"a".repeat(65))).await;
        assert_eq!(sent.unwrap_err().to_string(), "SMTP mail: no answer within 10m");
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(600));
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_that_the_server_takes_slowly_is_sent_to_the_end() {
        const EACH: usize = 65_536;
        let (near, mut far) = tokio::io::duplex(EACH);
        let mut framed = lines(Box::new(near));
        let message = "a".repeat(4 * EACH);
        let start = tokio::time::Instant::now();
        let server = async {
            let mut taken = vec![0; EACH];
            for _ in 0..4 {
                tokio::time::sleep(std::time::Duration::from_secs(540)).await;
                tokio::io::AsyncReadExt::read_exact(&mut far, &mut taken).await.unwrap();
            }
        };
        let (sent, ()) = tokio::join!(send(&mut framed, "SMTP", "mail", &message), server);
        sent.unwrap();
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(2160));
    }

    #[tokio::test]
    async fn a_refused_pop3_login_is_an_error() {
        let script = vec![
            Say("+OK ready"),
            Expect("USER user"),
            Say("+OK"),
            Expect("PASS pw"),
            Say("-ERR bad password"),
        ];

        let (polled, delivered) = polled(script, Security::None, &served()).await;

        assert_eq!(polled, Err("POP3 127.0.0.1: PASS rejected: -ERR bad password".to_owned()));
        assert!(delivered.is_empty(), "{delivered:?}");
    }

    #[tokio::test]
    async fn a_pop3_connection_closed_before_quit_is_an_error() {
        let script = vec![Say("+OK ready"), Expect("USER user")];

        let (polled, delivered) = polled(script, Security::None, &served()).await;

        assert_eq!(
            polled,
            Err("POP3 127.0.0.1: the server closed the connection before the session was over"
                .to_owned())
        );
        assert!(delivered.is_empty(), "{delivered:?}");
    }

    fn smtp_without_login(port: u16) -> SmtpAccount {
        SmtpAccount {
            host: "127.0.0.1".into(),
            port,
            security: Security::None,
            login: None,
            ehlo_name: "ubbnode".into(),
        }
    }

    fn email_to_the_operator() -> message::New {
        let mut header = urf_mail::message::testing::new_message(
            message::Type::Personal,
            "W1AW",
            "N7LEM",
            "Hello",
            jiff::Timestamp::UNIX_EPOCH,
        );
        header.dst = message::Destination::Email("operator@example.net".parse().unwrap());
        header
    }

    async fn confirmed_after(script: Vec<Step>) -> Option<jiff::Timestamp> {
        let (port, serving) = server(script).await;
        let Served { client, stores } = served();
        let sent = stores.messages.create_message(email_to_the_operator(), "text").unwrap();
        let config = IspConfig { smtp: Some(smtp_without_login(port)), ..config() };
        let forward = client.forward(&[]);
        let cancel = CancellationToken::new();

        let gateway = start_isp_gateway(config, client.messages, forward, cancel.clone());
        serving.await.unwrap();
        cancel.cancel();
        gateway.await.unwrap();

        let forwarded = stores.messages.get_header(sent).unwrap().unwrap().forwarded_at;
        let waiting = stores.messages.pending_for_remote(&isp_remote_id()).unwrap();
        assert_eq!(waiting.is_empty(), forwarded.is_some(), "{waiting:?} {forwarded:?}");
        forwarded
    }

    fn up_to_the_recipient() -> Vec<Step> {
        vec![
            Say("220 mail ready"),
            Expect("EHLO"),
            Say("250 mail"),
            Expect("MAIL FROM:<w1aw@example.org>"),
            Say("250 ok"),
            Expect("RCPT TO:<operator@example.net>"),
        ]
    }

    fn up_to_the_acceptance() -> Vec<Step> {
        let mut script = up_to_the_recipient();
        script.extend([Say("250 ok"), Expect("DATA"), Say("354 go"), Body, Say("250 queued")]);
        script
    }

    #[tokio::test]
    async fn a_message_the_smtp_server_took_is_confirmed() {
        let mut script = up_to_the_acceptance();
        script.push(Expect("QUIT"));
        assert_eq!(confirmed_after(script).await, Some(NOW));
    }

    #[tokio::test]
    async fn a_message_is_confirmed_if_the_smtp_server_hangs_up_after_accepting_it() {
        assert_eq!(confirmed_after(up_to_the_acceptance()).await, Some(NOW));
    }

    #[tokio::test]
    async fn a_message_the_smtp_server_accepted_is_sent_though_quit_cannot_be_written() {
        let (near, far) = tokio::io::duplex(4096);
        let smtp = smtp_without_login(25);
        let outbound = IspOutbound {
            msg_id: message::Id(1),
            email: OutboundEmail {
                from: "w1aw@example.org".into(),
                to: "operator@example.net".into(),
                subject: "Hello".into(),
                body: "text".into(),
                attachments: Vec::new(),
                message_id: "1.1700000000@example.org".into(),
                date: NOW,
            },
        };
        let tls = internet_utils::tls::testing::trust_anything();

        let (sent, ()) = tokio::join!(
            smtp_session(lines(Box::new(near)), &smtp, &outbound, &tls),
            follow(acceptor(), lines(Box::new(far)), up_to_the_acceptance()),
        );

        sent.unwrap();
    }

    #[tokio::test]
    async fn a_message_whose_confirmation_failed_is_confirmed_at_the_next_poll_and_not_sent_again()
    {
        let dir = tempfile::tempdir().unwrap();
        let Served { client, stores } =
            messagesd::test_util::served_in(dir.path(), &urf::station::testing::id("N7LEM"));
        let sent = stores.messages.create_message(email_to_the_operator(), "text").unwrap();
        let db = rusqlite::Connection::open(dir.path().join("messages.db")).unwrap();
        db.execute_batch(
            "CREATE TRIGGER no_confirmation BEFORE DELETE ON send_queue \
             BEGIN SELECT RAISE(ABORT, 'the disk is full'); END;",
        )
        .unwrap();
        let mut script = up_to_the_acceptance();
        script.push(Expect("QUIT"));
        let (port, serving) = server(script).await;
        let forward = client.forward(&[]);
        let config = IspConfig { smtp: Some(smtp_without_login(port)), ..config() };
        let mut gateway = Gateway::new(config, client.messages, forward);
        let confirmed = || {
            let forwarded = stores.messages.get_header(sent).unwrap().unwrap().forwarded_at;
            (forwarded, stores.messages.pending_for_remote(&isp_remote_id()).unwrap())
        };

        gateway.poll().await;
        serving.await.unwrap();
        assert_eq!(confirmed(), (None, vec![sent]));

        db.execute_batch("DROP TRIGGER no_confirmation;").unwrap();
        gateway.poll().await;
        assert_eq!(confirmed(), (Some(NOW), vec![]));
    }

    #[tokio::test]
    async fn a_message_whose_recipient_the_smtp_server_refused_is_not_confirmed() {
        let mut script = up_to_the_recipient();
        script.push(Say("550 no such user"));
        assert_eq!(confirmed_after(script).await, None);
    }

    #[tokio::test]
    async fn a_message_the_smtp_server_hung_up_on_is_not_confirmed() {
        let mut script = up_to_the_recipient();
        script.extend([Say("250 ok"), Expect("DATA"), Say("354 go"), Body]);
        assert_eq!(confirmed_after(script).await, None);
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
            login: Some(account()),
            ehlo_name: "ubbnode".into(),
        };
        let outbound = IspOutbound {
            msg_id: message::Id(1),
            email: OutboundEmail {
                from: "bbs@example.com".into(),
                to: "someone@example.com".into(),
                subject: "over tls".into(),
                body: "hello".into(),
                attachments: Vec::new(),
                message_id: "1.1700000000@example.com".into(),
                date: jiff::Timestamp::constant(1_700_000_000, 0),
            },
        };

        send_smtp(&smtp, &outbound, &internet_utils::tls::testing::trust_anything()).await.unwrap();

        served.await.unwrap();
    }

    fn routed(to: &str, at: &str, msg_type: message::Type) -> EmailRouting {
        EmailRouting { dst: station(to, at), msg_type }
    }

    #[test]
    fn parse_routing_simple() {
        assert_eq!(
            parse_email_routing("n7lem@ampr.org", false),
            Some(routed("N7LEM", "", message::Type::Personal))
        );
    }

    #[test]
    fn parse_routing_gmail_mode() {
        assert_eq!(
            parse_email_routing("sysop+n7lem@gmail.com", true),
            Some(routed("N7LEM", "", message::Type::Personal))
        );
    }

    #[test]
    fn parse_routing_gmail_with_via() {
        assert_eq!(
            parse_email_routing("sysop+n7lem|noam@gmail.com", true),
            Some(routed("N7LEM", "NOAM", message::Type::Personal))
        );
    }

    #[test]
    fn parse_routing_gmail_with_a_via_that_is_not_a_bbs() {
        assert_eq!(parse_email_routing("sysop+n7lem|no\u{1b}am@gmail.com", true), None);
    }

    #[test]
    fn parse_routing_bulletin_prefix() {
        assert_eq!(
            parse_email_routing("bull/allusa@ampr.org", false),
            Some(routed("ALLUSA", "", message::Type::Bulletin))
        );
    }

    #[test]
    fn parse_routing_nts_prefix() {
        assert_eq!(
            parse_email_routing("nts/w1aw@ampr.org", false),
            Some(routed("W1AW", "", message::Type::Traffic))
        );
    }

    #[test]
    fn parse_routing_no_at() {
        assert_eq!(
            parse_email_routing("N7LEM", false),
            Some(routed("N7LEM", "", message::Type::Personal))
        );
    }

    #[test]
    fn parse_routing_gmail_no_plus() {
        assert_eq!(
            parse_email_routing("user@gmail.com", true),
            Some(routed("USER", "", message::Type::Personal))
        );
    }

    #[test]
    fn parse_routing_a_name_that_no_message_may_be_addressed_to() {
        assert_eq!(parse_email_routing("wx/ne@ampr.org", false), None);
        assert_eq!(parse_email_routing("sent@ampr.org", false), None);
    }

    #[test]
    fn parse_routing_bracketed_address() {
        assert_eq!(
            parse_email_routing("<n7lem@ampr.org>", false),
            Some(routed("N7LEM", "", message::Type::Personal))
        );
    }

    fn received(from: &str, subject: &str, body: &str) -> ReceivedEmail {
        ReceivedEmail {
            message_id: None,
            date: None,
            from: from.into(),
            recipients: vec!["n7lem@example.org".into()],
            subject: subject.into(),
            body: body.into(),
            attachments: Vec::new(),
        }
    }

    #[tokio::test]
    async fn the_sender_of_an_email_is_its_address_as_written_and_a_reply_goes_to_it() {
        let messagesd = served();
        let forward = messagesd.client.forward(&[]);
        let email = received("John.Doe@Example.com", "Hello", "hello");
        assert_eq!(deliver_inbound(&forward, &email, &config(), "user").await, ServerCopy::Delete);
        let stored = stored(&messagesd.stores);
        let senders: Vec<String> = stored.iter().map(|d| d.from.to_string()).collect();
        assert_eq!(senders, ["SMTP:John.Doe@Example.com"]);
        let reply = message::Destination::from(&stored[0].from);
        assert_eq!(reply.to_string(), "SMTP:John.Doe@Example.com");
    }

    #[tokio::test]
    async fn an_email_whose_sender_is_not_an_address_stays_on_the_server_with_a_warning() {
        use urf::telemetry::testing::{keep_warnings, warnings_about};
        keep_warnings();
        let messagesd = served();
        let forward = messagesd.client.forward(&[]);
        let email = received("\"john doe\"@test.com", "From a name of two words", "hello");
        assert_eq!(deliver_inbound(&forward, &email, &config(), "user").await, ServerCopy::Keep);
        assert_eq!(stored(&messagesd.stores), []);
        assert_eq!(
            warnings_about("From a name of two words"),
            ["ISP: inbound message 'From a name of two words' not stored, left on the POP3 \
              server: its From \"\"john doe\"@test.com\" is not an email address"]
        );
    }

    #[tokio::test]
    async fn an_email_with_no_from_stays_on_the_pop3_server() {
        let script = vec![
            Say("+OK ready"),
            Expect("USER user"),
            Say("+OK"),
            Expect("PASS pw"),
            Say("+OK"),
            Expect("STAT"),
            Say("+OK 1 40"),
            Expect("RETR 1"),
            Say("+OK"),
            Say("To: n7lem@example.org"),
            Say("Subject: from nobody"),
            Say(""),
            Say("hello"),
            Say("."),
            Expect("QUIT"),
        ];

        let (polled, delivered) = polled(script, Security::None, &served()).await;

        assert_eq!(polled, Ok(()));
        assert_eq!(delivered, []);
    }

    fn net_tonight(recipients: &[&str]) -> ReceivedEmail {
        ReceivedEmail {
            recipients: recipients.iter().map(|&address| address.to_owned()).collect(),
            ..received("John.Doe@Example.com", "Net tonight", "8 pm")
        }
    }

    fn net_tonight_for(to: &str, bid: &str) -> urf_mail::Delivery {
        urf_mail::Delivery {
            msg_type: message::Type::Personal,
            from: originator("SMTP:John.Doe@Example.com"),
            dst: station(to, ""),
            bid: message::Bid::new(bid),
            subject: "Net tonight".into(),
            body: bytes::Bytes::from_static(b"8 pm"),
            attachments: Vec::new(),
        }
    }

    async fn delivered(
        email: &ReceivedEmail,
        config: &IspConfig,
        account: &str,
    ) -> (ServerCopy, Vec<urf_mail::Delivery>) {
        let messagesd = served();
        let forward = messagesd.client.forward(&[]);
        let copy = deliver_inbound(&forward, email, config, account).await;
        (copy, stored(&messagesd.stores))
    }

    #[tokio::test]
    async fn an_email_to_two_stations_here_is_stored_for_each_with_a_bid_of_its_own() {
        let email = net_tonight(&["k1abc@example.org", "n7lem@Example.ORG"]);
        let (copy, stored) = delivered(&email, &config(), "user").await;
        assert_eq!(copy, ServerCopy::Delete);
        assert_eq!(
            stored,
            [net_tonight_for("K1ABC", "ISP_E39PVNJ0"), net_tonight_for("N7LEM", "ISP_7PJXMHQS")]
        );
    }

    #[tokio::test]
    async fn an_email_to_a_station_is_not_held() {
        let Served { client, stores } = served();
        let email = net_tonight(&["k1abc@example.org"]);
        deliver_inbound(&client.forward(&[]), &email, &config(), "user").await;
        assert!(!stores.messages.get_header(message::Id(1)).unwrap().unwrap().held());
        assert_eq!(stored(&stores), [net_tonight_for("K1ABC", "ISP_E39PVNJ0")]);
    }

    #[tokio::test]
    async fn an_email_to_a_bulletin_category_is_held_and_the_sysop_is_told() {
        let Served { client, stores } = served();
        let email = net_tonight(&["bull/allusa@example.org"]);
        let copy = deliver_inbound(&client.forward(&[]), &email, &config(), "user").await;
        assert_eq!(copy, ServerCopy::Delete);
        let bulletin = stores.messages.get_header(message::Id(1)).unwrap().unwrap();
        assert_eq!(
            (bulletin.held(), bulletin.msg_type, bulletin.dst),
            (true, message::Type::Bulletin, station("ALLUSA", ""))
        );
        assert_eq!(
            stores.messages.read_body(message::Id(2)).unwrap(),
            "Held message /ALLUSA/1: it is a bulletin or traffic from the Internet\n\
             From SMTP:John.Doe@Example.com to ALLUSA: Net tonight\n"
        );
    }

    #[tokio::test]
    async fn an_email_of_nts_traffic_is_held_and_the_sysop_is_told() {
        let Served { client, stores } = served();
        let email = net_tonight(&["nts/w1aw@example.org"]);
        let copy = deliver_inbound(&client.forward(&[]), &email, &config(), "user").await;
        assert_eq!(copy, ServerCopy::Delete);
        let traffic = stores.messages.get_header(message::Id(1)).unwrap().unwrap();
        assert_eq!(
            (traffic.held(), traffic.msg_type, traffic.dst),
            (true, message::Type::Traffic, station("W1AW", ""))
        );
        assert_eq!(
            stores.messages.read_body(message::Id(2)).unwrap(),
            "Held message /W1AW/1: it is a bulletin or traffic from the Internet\n\
             From SMTP:John.Doe@Example.com to W1AW: Net tonight\n"
        );
    }

    #[tokio::test]
    async fn an_email_that_names_a_station_twice_is_stored_for_it_once() {
        let email = net_tonight(&["k1abc@example.org", "K1ABC@EXAMPLE.ORG"]);
        let (copy, stored) = delivered(&email, &config(), "user").await;
        assert_eq!(copy, ServerCopy::Delete);
        assert_eq!(stored, [net_tonight_for("K1ABC", "ISP_E39PVNJ0")]);
    }

    #[tokio::test]
    async fn an_address_in_another_domain_gets_no_copy() {
        let email = net_tonight(&["bob@example.com", "k1abc@example.org"]);
        let (copy, stored) = delivered(&email, &config(), "user").await;
        assert_eq!(copy, ServerCopy::Delete);
        assert_eq!(stored, [net_tonight_for("K1ABC", "ISP_E39PVNJ0")]);
    }

    #[tokio::test]
    async fn an_email_to_no_address_here_is_stored_for_the_sysop() {
        let email = net_tonight(&["bob@example.com"]);
        let (copy, stored) = delivered(&email, &config(), "user").await;
        assert_eq!(copy, ServerCopy::Delete);
        assert_eq!(stored, [net_tonight_for("SYSOP", "ISP_RRHJZ84Q")]);
    }

    #[tokio::test]
    async fn an_email_to_what_is_not_an_addressee_is_stored_for_the_sysop_and_logged() {
        use urf::telemetry::testing::{keep_warnings, warnings_about};
        keep_warnings();
        let email = net_tonight(&["\"all k\"@example.org", "wx/ne@example.org"]);
        let (copy, stored) = delivered(&email, &config(), "user").await;
        assert_eq!(copy, ServerCopy::Delete);
        assert_eq!(stored, [net_tonight_for("SYSOP", "ISP_RRHJZ84Q")]);
        assert_eq!(
            warnings_about("all k"),
            [
                "ISP: inbound message 'Net tonight': \"\\\"all k\\\"@example.org\" is not an addressee"
            ]
        );
        assert_eq!(
            warnings_about("wx/ne"),
            ["ISP: inbound message 'Net tonight': \"wx/ne@example.org\" is not an addressee"]
        );
    }

    fn gmail() -> IspConfig {
        IspConfig { gmail_mode: true, ..config() }
    }

    #[tokio::test]
    async fn in_gmail_mode_an_address_here_is_the_accounts_with_a_plus() {
        let account = "station@gmail.com";

        let email = net_tonight(&["station+n7lem@gmail.com", "bob+lists@example.com"]);
        let (copy, stored) = delivered(&email, &gmail(), account).await;
        assert_eq!(copy, ServerCopy::Delete);
        assert_eq!(stored, [net_tonight_for("N7LEM", "ISP_58H7HK29")]);

        let email = net_tonight(&["station@gmail.com", "bob+lists@example.com"]);
        let (copy, stored) = delivered(&email, &gmail(), account).await;
        assert_eq!(copy, ServerCopy::Delete);
        assert_eq!(stored, [net_tonight_for("SYSOP", "ISP_RRHJZ84Q")]);
    }

    #[test]
    fn in_gmail_mode_the_accounts_name_and_domain_are_compared_without_case() {
        let ours = |address| is_ours(address, &gmail(), "Station@gmail.com");
        assert!(ours("station+n7lem@gmail.com"));
        assert!(ours("STATION+n7lem@Gmail.Com"));
        assert!(!ours("bob+n7lem@gmail.com"));
        assert!(!ours("station+n7lem@example.com"));
        assert!(!ours("station@gmail.com"));
    }

    #[test]
    fn in_gmail_mode_an_account_without_a_domain_is_compared_by_its_name() {
        let ours = |address| is_ours(address, &gmail(), "station");
        assert!(ours("station+n7lem@gmail.com"));
        assert!(!ours("bob+n7lem@gmail.com"));
    }

    #[tokio::test]
    async fn an_email_to_101_addressees_here_is_stored_for_the_first_100_and_the_rest_logged() {
        use urf::telemetry::testing::{keep_warnings, warnings_about};
        keep_warnings();
        let email = ReceivedEmail {
            recipients: (1..=101).map(|number| format!("k{number}@example.org")).collect(),
            ..received("John.Doe@Example.com", "Net for everybody", "8 pm")
        };
        let (copy, stored) = delivered(&email, &config(), "user").await;
        assert_eq!(copy, ServerCopy::Delete);
        assert_eq!(stored.len(), 100);
        assert_eq!(stored[0].dst, station("K1", ""));
        assert_eq!(stored[99].dst, station("K100", ""));
        assert_eq!(
            warnings_about("Net for everybody"),
            [
                "ISP: inbound message 'Net for everybody' has more than 100 addressees here, the most \
              that get a copy; addresses left out: 1"
            ]
        );
    }

    #[tokio::test]
    async fn an_email_the_store_took_for_one_of_two_is_kept_and_then_stored_for_the_other() {
        let dir = tempfile::tempdir().unwrap();
        let Served { client, stores } =
            messagesd::test_util::served_in(dir.path(), &urf::station::testing::id("N7LEM"));
        let forward = client.forward(&[]);
        let email = net_tonight(&["k1abc@example.org", "n7lem@example.org"]);
        let db = rusqlite::Connection::open(dir.path().join("messages.db")).unwrap();
        db.execute_batch(
            "CREATE TRIGGER none_for_n7lem BEFORE INSERT ON message_headers \
             WHEN NEW.to_call = 'N7LEM' BEGIN SELECT RAISE(ABORT, 'the disk is full'); END;",
        )
        .unwrap();

        assert_eq!(deliver_inbound(&forward, &email, &config(), "user").await, ServerCopy::Keep);
        let for_k1abc = net_tonight_for("K1ABC", "ISP_E39PVNJ0");
        assert_eq!(stored(&stores), std::slice::from_ref(&for_k1abc));

        db.execute_batch("DROP TRIGGER none_for_n7lem;").unwrap();
        assert_eq!(deliver_inbound(&forward, &email, &config(), "user").await, ServerCopy::Delete);
        assert_eq!(stored(&stores), [for_k1abc, net_tonight_for("N7LEM", "ISP_KPXYKP6J")]);
    }

    fn polling_one(headers: [&'static str; 2]) -> Vec<Step> {
        let mut script = vec![
            Say("+OK ready"),
            Expect("USER user"),
            Say("+OK"),
            Expect("PASS pw"),
            Say("+OK"),
            Expect("STAT"),
            Say("+OK 1 40"),
            Expect("RETR 1"),
            Say("+OK"),
            Say("From: John.Doe@Example.com"),
        ];
        script.extend(headers.map(Say));
        script.extend([
            Say("Subject: Net tonight"),
            Say(""),
            Say("8 pm"),
            Say("."),
            Expect("DELE 1"),
            Say("+OK"),
            Expect("QUIT"),
        ]);
        script
    }

    #[tokio::test]
    async fn a_station_named_only_in_cc_gets_the_email() {
        let script = polling_one(["To: bob@example.com", "Cc: k1abc@example.org"]);

        let (polled, delivered) = polled(script, Security::None, &served()).await;

        assert_eq!(polled, Ok(()));
        assert_eq!(delivered, [net_tonight_for("K1ABC", "ISP_E39PVNJ0")]);
    }

    #[tokio::test]
    async fn an_email_to_undisclosed_recipients_is_stored_for_the_sysop() {
        let script = polling_one(["To: undisclosed-recipients:;", "MIME-Version: 1.0"]);

        let (polled, delivered) = polled(script, Security::None, &served()).await;

        assert_eq!(polled, Ok(()));
        assert_eq!(delivered, [net_tonight_for("SYSOP", "ISP_RRHJZ84Q")]);
    }

    #[test]
    fn emails_that_differ_in_any_field_have_different_bids() {
        let hello = || received("sender@test.com", "Hello World", "hello");
        let bid = |email: ReceivedEmail| isp_bid(&email, "n7lem@ampr.org").to_string();
        assert_eq!(bid(hello()), "ISP_RCNYZ1VW");
        assert_eq!(bid(ReceivedEmail { body: "hello again".into(), ..hello() }), "ISP_JV71C426");
        assert_eq!(isp_bid(&hello(), "w1aw@ampr.org").to_string(), "ISP_GKY5Y1NJ");
        assert_eq!(
            bid(ReceivedEmail { message_id: Some("one@test.com".into()), ..hello() }),
            "ISP_F2ZAJ7Q2"
        );
        assert_eq!(
            bid(ReceivedEmail { date: Some("2023-11-14T22:13:20Z".into()), ..hello() }),
            "ISP_0C7VGGTD"
        );
        let attachments = vec![urf_mail::Attachment::octet_stream("a.bin".into(), vec![1, 2, 3])];
        assert_eq!(bid(ReceivedEmail { attachments, ..hello() }), "ISP_TJYJ82KV");
    }

    fn resolve(to: &str, at: &str, remote_email: Option<&str>) -> Option<String> {
        let dst = message::Columns { to: to.into(), at: at.into() }.try_into().unwrap();
        resolve_outbound_email(&dst, remote_email)
    }

    #[test]
    fn resolve_outbound_at_has_email() {
        assert_eq!(resolve("N7LEM", "user@example.com", None).as_deref(), Some("user@example.com"));
    }

    #[test]
    fn resolve_outbound_remote_email_match() {
        assert_eq!(
            resolve("N7LEM", "AMPR.ORG", Some("ampr.org")).as_deref(),
            Some("n7lem@ampr.org")
        );
    }

    #[test]
    fn resolve_outbound_local_domain_no_fwd() {
        assert_eq!(resolve("N7LEM", "ubbnode.local", None), None);
    }

    #[test]
    fn resolve_outbound_to_contains_at() {
        assert_eq!(resolve("user@example.com", "", None).as_deref(), Some("user@example.com"));
    }

    #[test]
    fn resolve_outbound_no_match() {
        assert_eq!(resolve("N7LEM", "NOAM", Some("ampr.org")), None);
    }
}
