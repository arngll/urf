// SPDX-License-Identifier: MIT

//! IMAP4rev1 TCP server — async wiring for the `imap-next` state machine.
//!
//! Design: [services-config](/docs/design/services-config.md)

use std::num::NonZeroU32;

use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::types::station;
use imap_next::imap_types::IntoStatic;
use imap_next::imap_types::command::CommandBody;
use imap_next::imap_types::core::{IString, Literal, NString, QuotedChar, Vec1};
use imap_next::imap_types::envelope::{Address, Envelope};
use imap_next::imap_types::fetch::{
    Macro as FetchMacro, MacroOrMessageDataItemNames, MessageDataItem, MessageDataItemName,
};
use imap_next::imap_types::flag::{Flag, FlagFetch, FlagPerm, StoreResponse, StoreType};
use imap_next::imap_types::mailbox::Mailbox;
use imap_next::imap_types::response::{Capability, Code, Data, Greeting, Status};
use imap_next::imap_types::sequence::{SeqOrUid, Sequence, SequenceSet};
use imap_next::imap_types::status::{StatusDataItem, StatusDataItemName};
use imap_next::server::{Event, Options, Server};
use imap_next::stream::Stream;

use crate::apps::auth;
use crate::apps::tls::TlsState;
use crate::apps::util;

use super::session::{self, MailboxMessage, Session};

/// Start the IMAP server as a background tokio task.
pub async fn start_imap_server(
    addr: std::net::SocketAddr,
    auth: auth::AuthService,
    node_id: station::Id,
    messages: crate::store::message::Handle,
    cancel: CancellationToken,
    tls: Option<TlsState>,
) -> Result<JoinHandle<()>, std::io::Error> {
    let listener = TcpListener::bind(addr).await?;
    let scheme = if tls.is_some() { "IMAPS" } else { "IMAP" };
    log::info!("{scheme} server listening on {}", listener.local_addr().unwrap_or(addr));

    let join = if let Some(tls) = tls {
        util::tls_accept_loop(listener, "IMAPS", cancel, tls, move |stream, addr, permit| {
            let auth = auth.clone();
            let node_id = node_id.clone();
            let messages = messages.clone();
            async move {
                log::info!("IMAPS: connection from {addr}");
                let tls_stream = tokio_rustls::TlsStream::Server(stream);
                let imap_stream = Stream::tls(tls_stream);
                if let Err(e) = run_imap_session(imap_stream, &auth, &node_id, &messages).await {
                    log::debug!("IMAPS {addr}: {e}");
                }
                log::info!("IMAPS: {addr} disconnected");
                drop(permit);
            }
        })
    } else {
        util::tcp_accept_loop(listener, "IMAP", cancel, move |stream, addr, permit| {
            let auth = auth.clone();
            let node_id = node_id.clone();
            let messages = messages.clone();
            async move {
                log::info!("IMAP: connection from {addr}");
                let imap_stream = Stream::insecure(stream);
                if let Err(e) = run_imap_session(imap_stream, &auth, &node_id, &messages).await {
                    log::debug!("IMAP {addr}: {e}");
                }
                log::info!("IMAP: {addr} disconnected");
                drop(permit);
            }
        })
    };

    Ok(join)
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Imap(#[from] imap_next::stream::Error<imap_next::server::Error>),
    #[error("greeting: {0}")]
    Greeting(#[from] imap_next::imap_types::error::ValidationError),
}

async fn run_imap_session(
    mut stream: Stream,
    auth: &auth::AuthService,
    node_id: &station::Id,
    messages: &crate::store::message::Handle,
) -> Result<(), Error> {
    let node_id_str = node_id.to_string();

    let greeting = {
        let text = format!("{node_id_str} IMAP4rev1 ready");
        let g = Greeting::ok(None, &text)?;
        g.into_static()
    };

    let mut server = Server::new(Options::default(), greeting);
    let mut session = Session::new();

    // Drive the protocol until greeting is sent.
    while !matches!(stream.next(&mut server).await?, Event::GreetingSent { .. }) {}

    // Command loop.
    loop {
        let event = stream.next(&mut server).await?;

        match event {
            Event::CommandReceived { command } => {
                let tag = command.tag.clone();

                match command.body {
                    CommandBody::Capability => {
                        server.enqueue_data(Data::Capability(Vec1::from(Capability::Imap4Rev1)));
                        enqueue_ok(&mut server, tag, "CAPABILITY completed");
                    }

                    CommandBody::Noop => {
                        enqueue_ok(&mut server, tag, "NOOP completed");
                    }

                    CommandBody::Logout => {
                        server.enqueue_status(Status::bye(None, "Server logging out").unwrap());
                        enqueue_ok(&mut server, tag, "LOGOUT completed");
                        drain_and_close(&mut stream, &mut server).await;
                        return Ok(());
                    }

                    CommandBody::Login { username, password } => {
                        if session.is_authenticated() {
                            enqueue_bad(&mut server, tag, "Already authenticated");
                            continue;
                        }

                        let user = std::str::from_utf8(username.as_ref())
                            .unwrap_or("")
                            .to_ascii_uppercase();
                        let pass_astring = password.declassify();
                        let pass = std::str::from_utf8(pass_astring.as_ref()).unwrap_or("");

                        let operator = crate::types::station::Callsign::new(&user);
                        let accepted = match &operator {
                            Err(_) => false,
                            Ok(operator) => matches!(
                                auth.verify_password(operator, pass).await,
                                crate::identity::Verified::Authenticated { .. }
                            ),
                        };

                        if accepted {
                            log::info!("IMAP: auth success for {user}");
                            session.authenticate(operator.expect("accepted means parsed"));
                            enqueue_ok(&mut server, tag, "LOGIN completed");
                        } else {
                            log::info!("IMAP: auth failed for {user}");
                            enqueue_no(&mut server, tag, "LOGIN failed");
                        }
                    }

                    CommandBody::List { .. } | CommandBody::Lsub { .. } => {
                        if !session.is_authenticated() {
                            enqueue_bad(&mut server, tag, "Not authenticated");
                            continue;
                        }

                        match session::list_mailboxes(messages) {
                            Ok(mailboxes) => {
                                let delim = Some(QuotedChar::try_from('/').unwrap());
                                for mb in &mailboxes {
                                    let mbox = if mb == "INBOX" {
                                        Mailbox::Inbox
                                    } else {
                                        Mailbox::try_from(mb.clone()).unwrap_or(Mailbox::Inbox)
                                    };
                                    server.enqueue_data(Data::List {
                                        items: vec![],
                                        delimiter: delim,
                                        mailbox: mbox.into_static(),
                                    });
                                }
                                enqueue_ok(&mut server, tag, "LIST completed");
                            }
                            Err(e) => {
                                log::error!("IMAP LIST error: {e}");
                                enqueue_no(&mut server, tag, "LIST failed");
                            }
                        }
                    }

                    CommandBody::Select { mailbox } | CommandBody::Examine { mailbox } => {
                        if !session.is_authenticated() {
                            enqueue_bad(&mut server, tag, "Not authenticated");
                            continue;
                        }

                        let name = mailbox_name(&mailbox);
                        let Some(operator) = session.operator().cloned() else {
                            enqueue_bad(&mut server, tag, "Not authenticated");
                            continue;
                        };

                        match session::load_mailbox(messages, &operator, &name) {
                            Ok(msgs) => {
                                let count = msgs.len() as u32;
                                let uid_next = msgs.last().map(|m| m.uid.get() + 1).unwrap_or(1);
                                let unseen = msgs.iter().filter(|m| !m.header.read).count() as u32;

                                session.select(name, msgs);

                                server.enqueue_data(Data::Exists(count));
                                server.enqueue_data(Data::Recent(0));
                                server.enqueue_data(Data::Flags(vec![Flag::Seen, Flag::Deleted]));
                                server.enqueue_status(
                                    Status::ok(
                                        None,
                                        Some(Code::UidValidity(NonZeroU32::new(1).unwrap())),
                                        "UIDs valid",
                                    )
                                    .unwrap(),
                                );
                                server.enqueue_status(
                                    Status::ok(
                                        None,
                                        Some(Code::UidNext(NonZeroU32::new(uid_next).unwrap())),
                                        "Predicted next UID",
                                    )
                                    .unwrap(),
                                );
                                if unseen > 0 {
                                    server.enqueue_status(
                                        Status::ok(
                                            None,
                                            Some(Code::Unseen(NonZeroU32::new(unseen).unwrap())),
                                            "Unseen messages",
                                        )
                                        .unwrap(),
                                    );
                                }
                                server.enqueue_status(
                                    Status::ok(
                                        None,
                                        Some(Code::PermanentFlags(vec![
                                            FlagPerm::Flag(Flag::Seen),
                                            FlagPerm::Flag(Flag::Deleted),
                                        ])),
                                        "Permanent flags",
                                    )
                                    .unwrap(),
                                );
                                enqueue_ok(&mut server, tag, "SELECT completed");
                            }
                            Err(e) => {
                                log::error!("IMAP SELECT error: {e}");
                                enqueue_no(&mut server, tag, "SELECT failed");
                            }
                        }
                    }

                    CommandBody::Fetch { sequence_set, macro_or_item_names, uid } => {
                        if !session.is_selected() {
                            enqueue_bad(&mut server, tag, "No mailbox selected");
                            continue;
                        }

                        let item_names = expand_fetch_items(&macro_or_item_names);
                        let ranges = sequence_set_to_ranges(&sequence_set, session.max_value(uid));
                        let indices = session.resolve_set(&ranges, uid);

                        let needs_body = item_names.iter().any(is_body_item);

                        for idx in indices {
                            let msg = &session.messages()[idx];
                            if needs_body {
                                match messages.read_body(msg.header.id) {
                                    Ok(body) => {
                                        let items = build_fetch_response(
                                            msg,
                                            Some(&body),
                                            &item_names,
                                            uid,
                                        );
                                        if let Ok(v) = Vec1::try_from(items) {
                                            server.enqueue_data(Data::Fetch {
                                                seq: msg.seq,
                                                items: v,
                                            });
                                        }
                                    }
                                    Err(e) => {
                                        log::error!(
                                            "IMAP FETCH body error for {}: {e}",
                                            msg.header.id,
                                        );
                                    }
                                }
                            } else {
                                let items = build_fetch_response(msg, None, &item_names, uid);
                                if let Ok(v) = Vec1::try_from(items) {
                                    server.enqueue_data(Data::Fetch { seq: msg.seq, items: v });
                                }
                            }
                        }
                        enqueue_ok(&mut server, tag, "FETCH completed");
                    }

                    CommandBody::Search { uid, .. } => {
                        if !session.is_selected() {
                            enqueue_bad(&mut server, tag, "No mailbox selected");
                            continue;
                        }

                        let ids: Vec<NonZeroU32> = session
                            .messages()
                            .iter()
                            .filter(|m| !m.deleted)
                            .map(|m| if uid { m.uid } else { m.seq })
                            .collect();

                        server.enqueue_data(Data::Search(ids));
                        enqueue_ok(&mut server, tag, "SEARCH completed");
                    }

                    CommandBody::Store { sequence_set, kind, response, flags, uid } => {
                        if !session.is_selected() {
                            enqueue_bad(&mut server, tag, "No mailbox selected");
                            continue;
                        }

                        let has_deleted = flags.iter().any(|f| matches!(f, Flag::Deleted));
                        let has_seen = flags.iter().any(|f| matches!(f, Flag::Seen));

                        let ranges = sequence_set_to_ranges(&sequence_set, session.max_value(uid));
                        let indices = session.resolve_set(&ranges, uid);

                        for idx in indices {
                            match kind {
                                StoreType::Add => {
                                    if has_deleted {
                                        session.set_deleted_at(idx, true);
                                    }
                                    if has_seen {
                                        let msg = &session.messages()[idx];
                                        if let Err(e) = messages.mark_read(msg.header.id) {
                                            log::error!("IMAP mark read error: {e}");
                                        }
                                    }
                                }
                                StoreType::Remove => {
                                    if has_deleted {
                                        session.set_deleted_at(idx, false);
                                    }
                                }
                                StoreType::Replace => {
                                    session.set_deleted_at(idx, has_deleted);
                                    if has_seen {
                                        let msg = &session.messages()[idx];
                                        if let Err(e) = messages.mark_read(msg.header.id) {
                                            log::error!("IMAP mark read error: {e}");
                                        }
                                    }
                                }
                            }

                            if response == StoreResponse::Answer {
                                let msg = &session.messages()[idx];
                                let flags = current_flags(msg);
                                if let Ok(v) = Vec1::try_from(vec![MessageDataItem::Flags(flags)]) {
                                    server.enqueue_data(Data::Fetch { seq: msg.seq, items: v });
                                }
                            }
                        }
                        enqueue_ok(&mut server, tag, "STORE completed");
                    }

                    CommandBody::Close => {
                        let killed = session.close();
                        if let Err(e) = messages.kill_by_ids(&killed) {
                            log::error!("IMAP CLOSE kill error: {e}");
                        }
                        enqueue_ok(&mut server, tag, "CLOSE completed");
                    }

                    CommandBody::Expunge => {
                        if !session.is_selected() {
                            enqueue_bad(&mut server, tag, "No mailbox selected");
                            continue;
                        }

                        let expunged = session.expunge();
                        let kill_ids: Vec<_> = expunged.iter().map(|(_, id)| *id).collect();

                        for (seq, _) in &expunged {
                            server.enqueue_data(Data::Expunge(*seq));
                        }
                        if let Err(e) = messages.kill_by_ids(&kill_ids) {
                            log::error!("IMAP EXPUNGE kill error: {e}");
                        }
                        enqueue_ok(&mut server, tag, "EXPUNGE completed");
                    }

                    CommandBody::Status { mailbox, item_names } => {
                        let Some(operator) = session.operator().cloned() else {
                            enqueue_bad(&mut server, tag, "Not authenticated");
                            continue;
                        };
                        let name = mailbox_name(&mailbox);
                        let msgs = match session::load_mailbox(messages, &operator, &name) {
                            Ok(msgs) => msgs,
                            Err(e) => {
                                log::error!("IMAP STATUS load error: {e}");
                                enqueue_no(&mut server, tag, "No such mailbox");
                                continue;
                            }
                        };
                        let count = msgs.len() as u32;
                        let uid_next = msgs.last().map(|m| m.uid.get() + 1).unwrap_or(1);
                        let unseen = msgs.iter().filter(|m| !m.header.read).count() as u32;
                        let items: Vec<StatusDataItem> = item_names
                            .iter()
                            .filter_map(|name| match name {
                                StatusDataItemName::Messages => {
                                    Some(StatusDataItem::Messages(count))
                                }
                                StatusDataItemName::Recent => Some(StatusDataItem::Recent(0)),
                                StatusDataItemName::Unseen => Some(StatusDataItem::Unseen(unseen)),
                                StatusDataItemName::UidNext => Some(StatusDataItem::UidNext(
                                    NonZeroU32::new(uid_next).unwrap(),
                                )),
                                StatusDataItemName::UidValidity => {
                                    Some(StatusDataItem::UidValidity(NonZeroU32::new(1).unwrap()))
                                }
                                StatusDataItemName::Deleted
                                | StatusDataItemName::DeletedStorage => None,
                            })
                            .collect();
                        server.enqueue_data(Data::Status { mailbox, items: items.into() });
                        enqueue_ok(&mut server, tag, "STATUS completed");
                    }

                    _ => {
                        enqueue_bad(&mut server, tag, "Command not supported");
                    }
                }
            }
            Event::ResponseSent { .. } => {}
            Event::CommandAuthenticateReceived { command_authenticate } => {
                let _ = server.authenticate_finish(
                    Status::no(Some(command_authenticate.tag), None, "Use LOGIN instead").unwrap(),
                );
            }
            Event::IdleCommandReceived { tag } => {
                let _ =
                    server.idle_reject(Status::no(Some(tag), None, "IDLE not supported").unwrap());
            }
            _ => {}
        }
    }
}

// ── Response helpers ────────────────────────────────────────────

fn enqueue_ok(server: &mut Server, tag: imap_next::imap_types::core::Tag<'static>, text: &str) {
    server.enqueue_status(Status::ok(Some(tag), None, text).unwrap().into_static());
}

fn enqueue_no(server: &mut Server, tag: imap_next::imap_types::core::Tag<'static>, text: &str) {
    server.enqueue_status(Status::no(Some(tag), None, text).unwrap().into_static());
}

fn enqueue_bad(server: &mut Server, tag: imap_next::imap_types::core::Tag<'static>, text: &str) {
    server.enqueue_status(Status::bad(Some(tag), None, text).unwrap().into_static());
}

async fn drain_and_close(stream: &mut Stream, server: &mut Server) {
    while let Ok(Event::ResponseSent { .. }) = stream.next(&mut *server).await {}
}

// ── Mailbox helpers ─────────────────────────────────────────────

fn mailbox_name(mailbox: &Mailbox<'_>) -> String {
    match mailbox {
        Mailbox::Inbox => "INBOX".to_string(),
        Mailbox::Other(other) => String::from_utf8_lossy(other.as_ref()).to_string(),
    }
}

// ── Sequence set helpers ────────────────────────────────────────

fn sequence_set_to_ranges(set: &SequenceSet, max: u32) -> Vec<(u32, u32)> {
    let mut ranges = Vec::new();
    for seq in set.0.as_ref() {
        match seq {
            Sequence::Single(sou) => {
                let v = seq_or_uid_value(sou, max);
                ranges.push((v, v));
            }
            Sequence::Range(lo, hi) => {
                let lo = seq_or_uid_value(lo, max);
                let hi = seq_or_uid_value(hi, max);
                ranges.push((lo, hi));
            }
        }
    }
    ranges
}

fn seq_or_uid_value(sou: &SeqOrUid, max: u32) -> u32 {
    match sou {
        SeqOrUid::Value(v) => v.get(),
        SeqOrUid::Asterisk => max,
    }
}

// ── FETCH helpers ───────────────────────────────────────────────

/// Simplified fetch item categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FetchItem {
    Flags,
    Envelope,
    InternalDate,
    Rfc822Size,
    Rfc822,
    Body,
    Uid,
}

fn expand_fetch_items(m: &MacroOrMessageDataItemNames<'_>) -> Vec<FetchItem> {
    match m {
        MacroOrMessageDataItemNames::Macro(mac) => match mac {
            FetchMacro::All => vec![
                FetchItem::Flags,
                FetchItem::InternalDate,
                FetchItem::Rfc822Size,
                FetchItem::Envelope,
            ],
            FetchMacro::Fast => {
                vec![FetchItem::Flags, FetchItem::InternalDate, FetchItem::Rfc822Size]
            }
            FetchMacro::Full => vec![
                FetchItem::Flags,
                FetchItem::InternalDate,
                FetchItem::Rfc822Size,
                FetchItem::Envelope,
                FetchItem::Body,
            ],
            _ => vec![FetchItem::Flags, FetchItem::Uid],
        },
        MacroOrMessageDataItemNames::MessageDataItemNames(names) => {
            let slice: &[MessageDataItemName<'_>] = names.as_ref();
            slice
                .iter()
                .map(|n| match n {
                    MessageDataItemName::Flags => FetchItem::Flags,
                    MessageDataItemName::Envelope => FetchItem::Envelope,
                    MessageDataItemName::InternalDate => FetchItem::InternalDate,
                    MessageDataItemName::Rfc822Size => FetchItem::Rfc822Size,
                    MessageDataItemName::Rfc822 | MessageDataItemName::Rfc822Text => {
                        FetchItem::Rfc822
                    }
                    MessageDataItemName::Body => FetchItem::Body,
                    MessageDataItemName::BodyExt { .. } => FetchItem::Body,
                    MessageDataItemName::Uid => FetchItem::Uid,
                    _ => FetchItem::Uid,
                })
                .collect()
        }
    }
}

fn is_body_item(item: &FetchItem) -> bool {
    matches!(item, FetchItem::Body | FetchItem::Rfc822)
}

fn build_fetch_response(
    msg: &MailboxMessage,
    body: Option<&str>,
    items: &[FetchItem],
    uid_mode: bool,
) -> Vec<MessageDataItem<'static>> {
    let mut result = Vec::new();

    for item in items {
        match item {
            FetchItem::Uid => {
                result.push(MessageDataItem::Uid(msg.uid));
            }
            FetchItem::Flags => {
                result.push(MessageDataItem::Flags(current_flags(msg)));
            }
            FetchItem::Envelope => {
                result.push(build_envelope(msg));
            }
            FetchItem::InternalDate => {
                result.push(build_internal_date(msg));
            }
            FetchItem::Rfc822Size => {
                let size = body
                    .map(|b| format_rfc822(msg, b).len() as u32)
                    .unwrap_or(msg.header.body_length as u32);
                result.push(MessageDataItem::Rfc822Size(size));
            }
            FetchItem::Rfc822 | FetchItem::Body => {
                if let Some(b) = body {
                    let rfc822 = format_rfc822(msg, b);
                    let nstring = string_to_nstring(&rfc822);
                    result.push(MessageDataItem::Rfc822(nstring));
                }
            }
        }
    }

    // UID FETCH always includes UID.
    if uid_mode && !result.iter().any(|i| matches!(i, MessageDataItem::Uid(_))) {
        result.push(MessageDataItem::Uid(msg.uid));
    }

    result
}

fn current_flags(msg: &MailboxMessage) -> Vec<FlagFetch<'static>> {
    let mut flags = Vec::new();
    if msg.header.read {
        flags.push(FlagFetch::Flag(Flag::Seen));
    }
    if msg.deleted {
        flags.push(FlagFetch::Flag(Flag::Deleted));
    }
    flags
}

fn build_envelope(msg: &MailboxMessage) -> MessageDataItem<'static> {
    let from_addr = make_address(&msg.header.from);
    let to_addr = make_address(&msg.header.to);
    let date = string_to_nstring(
        &msg.header
            .created
            .to_zoned(jiff::tz::TimeZone::UTC)
            .strftime("%d-%b-%Y %H:%M:%S +0000")
            .to_string(),
    );
    let subject = string_to_nstring(&msg.header.subject);
    let message_id = string_to_nstring(&format!("<{}@bbs.local>", msg.header.id));

    MessageDataItem::Envelope(Envelope {
        date,
        subject,
        from: vec![from_addr.clone()],
        sender: vec![from_addr.clone()],
        reply_to: vec![from_addr],
        to: vec![to_addr],
        cc: vec![],
        bcc: vec![],
        in_reply_to: NString(None),
        message_id,
    })
}

fn build_internal_date(msg: &MailboxMessage) -> MessageDataItem<'static> {
    let secs = msg.header.created.as_second();
    let chrono_dt = chrono::DateTime::from_timestamp(secs, 0)
        .unwrap_or(chrono::DateTime::UNIX_EPOCH)
        .with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
    MessageDataItem::InternalDate(
        imap_next::imap_types::datetime::DateTime::try_from(chrono_dt).unwrap_or_else(|_| {
            let epoch = chrono::DateTime::UNIX_EPOCH
                .with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
            imap_next::imap_types::datetime::DateTime::try_from(epoch).unwrap()
        }),
    )
}

fn make_address(name: &str) -> Address<'static> {
    Address {
        name: NString(None),
        adl: NString(None),
        mailbox: string_to_nstring(name),
        host: string_to_nstring("bbs.local"),
    }
}

/// Convert a string into an IMAP NString.
fn string_to_nstring(s: &str) -> NString<'static> {
    if let Ok(istr) = IString::try_from(s.to_string()) {
        NString(Some(istr))
    } else {
        // Fall back to literal for strings that can't be quoted.
        NString(Some(IString::Literal(Literal::try_from(s.as_bytes().to_vec()).unwrap())))
    }
}

/// Format a BBS message as a minimal RFC 822 message.
fn format_rfc822(msg: &MailboxMessage, body: &str) -> String {
    let date = msg
        .header
        .created
        .to_zoned(jiff::tz::TimeZone::UTC)
        .strftime("%a, %d %b %Y %H:%M:%S +0000");
    format!(
        "From: {}@bbs.local\r\n\
         To: {}@bbs.local\r\n\
         Subject: {}\r\n\
         Date: {}\r\n\
         Message-ID: <{}@bbs.local>\r\n\
         \r\n\
         {}",
        msg.header.from, msg.header.to, msg.header.subject, date, msg.header.id, body,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message;

    fn test_header(id: u32, from: &str, to: &str, subject: &str) -> message::Header {
        message::Header {
            id: message::Id(id),
            msg_type: message::Type::Personal,
            from: from.to_string(),
            to: to.to_string(),
            at: String::new(),
            bid: String::new(),
            subject: subject.to_string(),
            body_length: 42,
            created: jiff::Timestamp::from_second(1_700_000_000).unwrap(),
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        }
    }

    fn test_msg(id: u32, seq: u32) -> MailboxMessage {
        MailboxMessage {
            seq: NonZeroU32::new(seq).unwrap(),
            uid: NonZeroU32::new(id).unwrap(),
            header: test_header(id, "N7LEM", "W1AW", "Test subject"),
            deleted: false,
        }
    }

    // ── mailbox_name ─────────────────────────────────────────

    #[test]
    fn mailbox_name_inbox() {
        assert_eq!(mailbox_name(&Mailbox::Inbox), "INBOX");
    }

    #[test]
    fn mailbox_name_other() {
        let mbox = Mailbox::try_from("Bulletins/WX".to_string()).unwrap();
        assert_eq!(mailbox_name(&mbox), "Bulletins/WX");
    }

    // ── sequence_set_to_ranges ───────────────────────────────

    #[test]
    fn sequence_set_single() {
        use imap_next::imap_types::sequence::SequenceSet;
        let set = SequenceSet::from(NonZeroU32::new(3).unwrap());
        assert_eq!(sequence_set_to_ranges(&set, 10), vec![(3, 3)]);
    }

    #[test]
    fn sequence_set_range() {
        use imap_next::imap_types::sequence::SequenceSet;
        let lo = NonZeroU32::new(2).unwrap();
        let hi = NonZeroU32::new(5).unwrap();
        let set = SequenceSet::from(lo..=hi);
        assert_eq!(sequence_set_to_ranges(&set, 10), vec![(2, 5)]);
    }

    #[test]
    fn sequence_set_asterisk() {
        use imap_next::imap_types::sequence::{SeqOrUid, Sequence, SequenceSet};
        let seq = Sequence::Range(SeqOrUid::Value(NonZeroU32::new(1).unwrap()), SeqOrUid::Asterisk);
        let set = SequenceSet::from(seq);
        assert_eq!(sequence_set_to_ranges(&set, 7), vec![(1, 7)]);
    }

    // ── expand_fetch_items ───────────────────────────────────

    #[test]
    fn expand_fetch_all() {
        let items = expand_fetch_items(&MacroOrMessageDataItemNames::Macro(FetchMacro::All));
        assert_eq!(
            items,
            vec![
                FetchItem::Flags,
                FetchItem::InternalDate,
                FetchItem::Rfc822Size,
                FetchItem::Envelope
            ]
        );
    }

    #[test]
    fn expand_fetch_fast() {
        let items = expand_fetch_items(&MacroOrMessageDataItemNames::Macro(FetchMacro::Fast));
        assert_eq!(items, vec![FetchItem::Flags, FetchItem::InternalDate, FetchItem::Rfc822Size]);
    }

    #[test]
    fn expand_fetch_full() {
        let items = expand_fetch_items(&MacroOrMessageDataItemNames::Macro(FetchMacro::Full));
        assert_eq!(
            items,
            vec![
                FetchItem::Flags,
                FetchItem::InternalDate,
                FetchItem::Rfc822Size,
                FetchItem::Envelope,
                FetchItem::Body,
            ]
        );
    }

    #[test]
    fn expand_fetch_individual_flags() {
        let names = MacroOrMessageDataItemNames::from(vec![MessageDataItemName::Flags]);
        let items = expand_fetch_items(&names);
        assert_eq!(items, vec![FetchItem::Flags]);
    }

    // ── current_flags ────────────────────────────────────────

    #[test]
    fn current_flags_unread_undeleted() {
        let msg = test_msg(10, 1);
        let flags = current_flags(&msg);
        assert!(flags.is_empty());
    }

    #[test]
    fn current_flags_read() {
        let mut msg = test_msg(10, 1);
        msg.header.read = true;
        let flags = current_flags(&msg);
        assert_eq!(flags, vec![FlagFetch::Flag(Flag::Seen)]);
    }

    #[test]
    fn current_flags_deleted() {
        let mut msg = test_msg(10, 1);
        msg.deleted = true;
        let flags = current_flags(&msg);
        assert_eq!(flags, vec![FlagFetch::Flag(Flag::Deleted)]);
    }

    #[test]
    fn current_flags_read_and_deleted() {
        let mut msg = test_msg(10, 1);
        msg.header.read = true;
        msg.deleted = true;
        let flags = current_flags(&msg);
        assert_eq!(flags, vec![FlagFetch::Flag(Flag::Seen), FlagFetch::Flag(Flag::Deleted)]);
    }

    // ── string_to_nstring ────────────────────────────────────

    #[test]
    fn nstring_from_ascii() {
        let ns = string_to_nstring("hello");
        assert!(ns.0.is_some());
    }

    #[test]
    fn nstring_from_empty() {
        let ns = string_to_nstring("");
        // Empty string should still produce Some.
        assert!(ns.0.is_some());
    }

    // ── format_rfc822 ────────────────────────────────────────

    #[test]
    fn format_rfc822_structure() {
        let msg = test_msg(42, 1);
        let rfc822 = format_rfc822(&msg, "Hello world");

        assert!(rfc822.contains("From: N7LEM@bbs.local\r\n"));
        assert!(rfc822.contains("To: W1AW@bbs.local\r\n"));
        assert!(rfc822.contains("Subject: Test subject\r\n"));
        assert!(rfc822.contains("Message-ID: <42@bbs.local>\r\n"));
        assert!(rfc822.contains("\r\n\r\n")); // header/body separator
        assert!(rfc822.ends_with("Hello world"));
    }

    #[test]
    fn format_rfc822_date_is_rfc2822() {
        let msg = test_msg(1, 1);
        let rfc822 = format_rfc822(&msg, "");

        // Timestamp 1_700_000_000 = 2023-11-14 22:13:20 UTC
        assert!(rfc822.contains("Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n"));
    }

    // ── build_fetch_response ─────────────────────────────────

    #[test]
    fn build_fetch_uid_only() {
        let msg = test_msg(42, 1);
        let items = build_fetch_response(&msg, None, &[FetchItem::Uid], false);
        assert_eq!(items.len(), 1);
        assert!(matches!(items[0], MessageDataItem::Uid(uid) if uid.get() == 42));
    }

    #[test]
    fn build_fetch_flags() {
        let msg = test_msg(10, 1);
        let items = build_fetch_response(&msg, None, &[FetchItem::Flags], false);
        assert_eq!(items.len(), 1);
        assert!(matches!(&items[0], MessageDataItem::Flags(f) if f.is_empty()));
    }

    #[test]
    fn build_fetch_uid_mode_always_includes_uid() {
        let msg = test_msg(42, 1);
        // Request only flags, but uid_mode=true should append UID.
        let items = build_fetch_response(&msg, None, &[FetchItem::Flags], true);
        assert_eq!(items.len(), 2);
        assert!(items.iter().any(|i| matches!(i, MessageDataItem::Uid(uid) if uid.get() == 42)));
    }

    #[test]
    fn build_fetch_rfc822_size_without_body() {
        let msg = test_msg(10, 1);
        // Without body, should fall back to header.body_length.
        let items = build_fetch_response(&msg, None, &[FetchItem::Rfc822Size], false);
        assert_eq!(items.len(), 1);
        assert!(matches!(items[0], MessageDataItem::Rfc822Size(42)));
    }

    #[test]
    fn build_fetch_envelope_fields() {
        let msg = test_msg(10, 1);
        let items = build_fetch_response(&msg, None, &[FetchItem::Envelope], false);
        assert_eq!(items.len(), 1);
        match &items[0] {
            MessageDataItem::Envelope(env) => {
                // From field should contain N7LEM.
                assert_eq!(env.from.len(), 1);
                // To field should contain W1AW.
                assert_eq!(env.to.len(), 1);
            }
            other => panic!("expected Envelope, got {other:?}"),
        }
    }

    // ── is_body_item ─────────────────────────────────────────

    #[test]
    fn is_body_item_checks() {
        assert!(is_body_item(&FetchItem::Body));
        assert!(is_body_item(&FetchItem::Rfc822));
        assert!(!is_body_item(&FetchItem::Flags));
        assert!(!is_body_item(&FetchItem::Uid));
        assert!(!is_body_item(&FetchItem::Envelope));
        assert!(!is_body_item(&FetchItem::InternalDate));
        assert!(!is_body_item(&FetchItem::Rfc822Size));
    }
}
