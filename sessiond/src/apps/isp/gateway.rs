// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! ISP gateway runtime — spawns async tasks for POP3 polling and SMTP sending.
//!
//! Drives the POP3/SMTP state machines over real TCP connections, bridging
//! between internet email and the BBS message store.

use std::time::Duration;

use crate::core::services::forward::ForwardHandle;
use crate::store::StoreError;
use crate::types::config::IspConfig;
use crate::types::message;
use crate::types::station;
use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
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
) -> Option<JoinHandle<()>> {
    if !config.enabled {
        return None;
    }
    log::info!(
        "ISP gateway: starting (SMTP={}:{}, POP3={}:{}, poll={}s)",
        config.smtp_host,
        config.smtp_port,
        config.pop3_host,
        config.pop3_port,
        config.poll_interval_secs,
    );

    Some(tokio::spawn(async move {
        let interval = Duration::from_secs(config.poll_interval_secs.max(30));
        loop {
            // POP3 poll
            if !config.pop3_host.is_empty() {
                match poll_pop3(&config).await {
                    Ok(emails) => {
                        for email in emails {
                            deliver_inbound(forward.as_ref(), &email, &config).await;
                        }
                    }
                    Err(e) => log::warn!("ISP POP3 poll error: {e}"),
                }
            }

            // SMTP send
            if !config.smtp_host.is_empty() {
                let isp_id = isp_remote_id();
                enqueue_isp_messages(&messages, &config, &isp_id).await;
                let emails = collect_queued_outbound(&messages, &config, &isp_id);
                for email in &emails {
                    if let Err(e) = send_smtp(&config, email).await {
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
    }))
}

/// Maximum line length accepted from a POP3/SMTP server.
const MAX_ISP_LINE_LEN: usize = 4096;

/// Poll POP3 server and return received emails.
async fn poll_pop3(config: &IspConfig) -> Result<Vec<ReceivedEmail>, String> {
    let addr = format!("{}:{}", config.pop3_host, config.pop3_port);
    let stream =
        TcpStream::connect(&addr).await.map_err(|e| format!("POP3 connect {addr}: {e}"))?;

    let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(MAX_ISP_LINE_LEN));
    let mut client = Pop3Client::new(&config.account_name, &config.account_pass);
    let mut emails = Vec::new();

    loop {
        let line = match framed.next().await {
            Some(Ok(l)) => l,
            Some(Err(e)) => return Err(format!("POP3 read: {e}")),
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
                        .map_err(|e| format!("POP3 write: {e}"))?;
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
async fn deliver_inbound(
    forward: Option<&ForwardHandle>,
    email: &ReceivedEmail,
    config: &IspConfig,
) {
    let routing = parse_email_routing(&email.to, config.gmail_mode);

    let msg_type = match routing.msg_type {
        'B' => message::Type::Bulletin,
        'T' => message::Type::Traffic,
        _ => message::Type::Personal,
    };

    // Extract sender callsign from the From: header email address
    let from_call = extract_callsign_from_email(&email.from);

    // Split dst at '@' for hierarchical addressing (call@bbs)
    let (to, at_bbs) = if let Some(pos) = routing.dst.find('@') {
        (routing.dst[..pos].to_string(), routing.dst[pos + 1..].to_string())
    } else {
        (routing.dst.clone(), String::new())
    };

    // Generate a BID from the email's message-id or subject hash
    let bid = generate_isp_bid(&email.from, &email.subject);

    // Convert email attachments to the format expected by the forward engine:
    // Vec<(filename, content_type, data)>
    let attachments: Vec<(String, String, Vec<u8>)> = email
        .attachments
        .iter()
        .map(|(name, data)| (name.clone(), guess_content_type(name), data.clone()))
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

    match fwd
        .receive_message(
            msg_type,
            from_call,
            to,
            at_bbs,
            bid,
            email.subject.clone(),
            email.body.as_bytes().to_vec(),
            attachments,
        )
        .await
    {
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
    station::Id::parse("SMTP").expect("SMTP is a valid station::Id")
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
    let my_domain = config.my_domain.clone();
    let remote_email = config.remote_email.clone();
    let isp_id = isp_id.clone();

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
        let dst = resolve_outbound_email(&header.to, &header.at, &my_domain, &remote_email);
        if !dst.is_empty() {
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
    let my_domain = config.my_domain.clone();
    let remote_email = config.remote_email.clone();
    let isp_id = isp_id.clone();

    let messages = messages.clone();
    let result: Result<Vec<IspOutbound>, StoreError> = (|| {
        let pending = messages.pending_for_remote(&isp_id)?;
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

            let dst_email =
                resolve_outbound_email(&header.to, &header.at, &my_domain, &remote_email);
            if dst_email.is_empty() {
                continue;
            }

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

            let from_email = if my_domain.is_empty() {
                format!("{}@ubpq.local", header.from.to_ascii_lowercase())
            } else {
                format!("{}@{}", header.from.to_ascii_lowercase(), my_domain)
            };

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
async fn send_smtp(config: &IspConfig, outbound: &IspOutbound) -> Result<(), String> {
    let addr = format!("{}:{}", config.smtp_host, config.smtp_port);
    let stream =
        TcpStream::connect(&addr).await.map_err(|e| format!("SMTP connect {addr}: {e}"))?;

    let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(MAX_ISP_LINE_LEN));
    let mut client = SmtpClient::new(config.clone(), outbound.email.clone());

    loop {
        let line = match framed.next().await {
            Some(Ok(l)) => l,
            Some(Err(e)) => return Err(format!("SMTP read: {e}")),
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
                        .map_err(|e| format!("SMTP write: {e}"))?;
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
/// Returns the destination email address, or empty string if not an email destination.
/// Messages addressed to the `remote_email` domain or with an `@` in the AT field
/// are candidates for ISP forwarding.
fn resolve_outbound_email(to: &str, at: &str, my_domain: &str, remote_email: &str) -> String {
    // If the AT field contains '@', it's already an email address
    if at.contains('@') {
        return at.to_string();
    }

    // If configured remote_email matches the AT destination, build email
    if !remote_email.is_empty() && at.eq_ignore_ascii_case(remote_email) {
        return format!("{}@{}", to.to_ascii_lowercase(), remote_email);
    }

    // If my_domain is set and AT matches, it's local — no ISP forwarding needed
    if !my_domain.is_empty() && at.eq_ignore_ascii_case(my_domain) {
        return String::new();
    }

    // If the TO itself contains '@', it's an email address
    if to.contains('@') {
        return to.to_string();
    }

    String::new()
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
/// Uses a hash of the sender + subject to create a deterministic BID
/// for deduplication. Format: `ISP_XXXX` where XXXX is a hex hash.
fn generate_isp_bid(from: &str, subject: &str) -> String {
    let mut hash: u32 = 5381;
    for b in from.bytes().chain(subject.bytes()) {
        hash = hash.wrapping_mul(33).wrapping_add(u32::from(b));
    }
    format!("ISP_{hash:08X}")
}

/// Guess a MIME content type from a filename extension.
fn guess_content_type(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".txt") {
        "text/plain".into()
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg".into()
    } else if lower.ends_with(".png") {
        "image/png".into()
    } else if lower.ends_with(".gif") {
        "image/gif".into()
    } else if lower.ends_with(".pdf") {
        "application/pdf".into()
    } else if lower.ends_with(".zip") {
        "application/zip".into()
    } else {
        "application/octet-stream".into()
    }
}

/// Parsed routing information from an email address.
#[derive(Debug, Clone)]
pub struct EmailRouting {
    /// Destination callsign or BBS address.
    pub dst: String,
    /// Message type: 'P' personal, 'B' bulletin, 'T' traffic.
    pub msg_type: char,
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
            return EmailRouting { dst: dst.to_ascii_uppercase(), msg_type: 'P' };
        }
    }

    // Check for type prefixes
    let lower = local.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("bull/") {
        return EmailRouting { dst: rest.to_ascii_uppercase(), msg_type: 'B' };
    }
    if let Some(rest) = lower.strip_prefix("nts/") {
        return EmailRouting { dst: rest.to_ascii_uppercase(), msg_type: 'T' };
    }

    EmailRouting { dst: local.to_ascii_uppercase(), msg_type: 'P' }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_routing_simple() {
        let r = parse_email_routing("n7lem@ampr.org", false);
        assert_eq!(r.dst, "N7LEM");
        assert_eq!(r.msg_type, 'P');
    }

    #[test]
    fn parse_routing_gmail_mode() {
        let r = parse_email_routing("sysop+n7lem@gmail.com", true);
        assert_eq!(r.dst, "N7LEM");
        assert_eq!(r.msg_type, 'P');
    }

    #[test]
    fn parse_routing_gmail_with_via() {
        let r = parse_email_routing("sysop+n7lem|noam@gmail.com", true);
        assert_eq!(r.dst, "N7LEM@NOAM");
        assert_eq!(r.msg_type, 'P');
    }

    #[test]
    fn parse_routing_bulletin_prefix() {
        let r = parse_email_routing("bull/allusa@ampr.org", false);
        assert_eq!(r.dst, "ALLUSA");
        assert_eq!(r.msg_type, 'B');
    }

    #[test]
    fn parse_routing_nts_prefix() {
        let r = parse_email_routing("nts/w1aw@ampr.org", false);
        assert_eq!(r.dst, "W1AW");
        assert_eq!(r.msg_type, 'T');
    }

    #[test]
    fn parse_routing_no_at() {
        let r = parse_email_routing("N7LEM", false);
        assert_eq!(r.dst, "N7LEM");
        assert_eq!(r.msg_type, 'P');
    }

    #[test]
    fn parse_routing_gmail_no_plus() {
        let r = parse_email_routing("user@gmail.com", true);
        assert_eq!(r.dst, "USER");
        assert_eq!(r.msg_type, 'P');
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

    #[test]
    fn generate_bid_deterministic() {
        let bid1 = generate_isp_bid("sender@test.com", "Hello World");
        let bid2 = generate_isp_bid("sender@test.com", "Hello World");
        assert_eq!(bid1, bid2);
        assert!(bid1.starts_with("ISP_"));
    }

    #[test]
    fn generate_bid_different_inputs() {
        let bid1 = generate_isp_bid("a@b.com", "Subject A");
        let bid2 = generate_isp_bid("c@d.com", "Subject B");
        assert_ne!(bid1, bid2);
    }

    #[test]
    fn resolve_outbound_at_has_email() {
        let result = resolve_outbound_email("N7LEM", "user@example.com", "", "");
        assert_eq!(result, "user@example.com");
    }

    #[test]
    fn resolve_outbound_remote_email_match() {
        let result = resolve_outbound_email("N7LEM", "AMPR.ORG", "ubpq.local", "ampr.org");
        assert_eq!(result, "n7lem@ampr.org");
    }

    #[test]
    fn resolve_outbound_local_domain_no_fwd() {
        let result = resolve_outbound_email("N7LEM", "ubpq.local", "ubpq.local", "");
        assert_eq!(result, "");
    }

    #[test]
    fn resolve_outbound_to_contains_at() {
        let result = resolve_outbound_email("user@example.com", "", "", "");
        assert_eq!(result, "user@example.com");
    }

    #[test]
    fn resolve_outbound_no_match() {
        let result = resolve_outbound_email("N7LEM", "NOAM", "ubpq.local", "ampr.org");
        assert_eq!(result, "");
    }

    #[test]
    fn guess_content_type_known() {
        assert_eq!(guess_content_type("photo.jpg"), "image/jpeg");
        assert_eq!(guess_content_type("doc.pdf"), "application/pdf");
        assert_eq!(guess_content_type("readme.txt"), "text/plain");
    }

    #[test]
    fn guess_content_type_unknown() {
        assert_eq!(guess_content_type("file.xyz"), "application/octet-stream");
    }
}
