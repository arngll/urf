// SPDX-License-Identifier: ISC

//! IMAP4rev1 TCP server — async wiring for the `imap-next` state machine.
//!
//! Design: [services-config](/docs/stationd/design/services-config.md)

use std::borrow::Cow;
use std::num::NonZeroU32;
use std::ops::ControlFlow;
use std::time::Duration;

use imap_next::imap_types::IntoStatic;
use imap_next::imap_types::body::{
    BasicFields, Body, BodyStructure, Disposition, SinglePartExtensionData, SpecificFields,
};
use imap_next::imap_types::command::CommandBody;
use imap_next::imap_types::core::{
    AString, Atom, Charset, IString, Literal, NString, QuotedChar, Vec1,
};
use imap_next::imap_types::datetime::DateTime;
use imap_next::imap_types::envelope::{Address, Envelope};
use imap_next::imap_types::extensions::namespace::Namespace;
use imap_next::imap_types::fetch::{
    MacroOrMessageDataItemNames, MessageDataItem, MessageDataItemName, Part, Section,
};
use imap_next::imap_types::flag::{
    Flag, FlagFetch, FlagNameAttribute, FlagPerm, StoreResponse, StoreType,
};
use imap_next::imap_types::mailbox::{ListMailbox, Mailbox};
use imap_next::imap_types::response::{Capability, Code, Data, Greeting, Status};
use imap_next::imap_types::search::SearchKey;
use imap_next::imap_types::sequence::{SeqOrUid, Sequence, SequenceSet};
use imap_next::imap_types::status::{StatusDataItem, StatusDataItemName};
use imap_next::server::{self, Event, Options, ResponseHandle, Server};
use imap_next::stream::{self, Stream};
use internet_utils::rfc822::{self, FileName};
use tokio_util::either::Either;
use urf::silence::unless_silent;
use urf::station;
use urf_mail::message::{self, Area};

use internet_utils::serve;
use messagesd_client::Refusal;
use userd_client::{Checked, PasswordLogin, auth};

use super::mailbox::{self, Mailboxes};
use super::search;
use super::session::{self, Access, MailboxMessage, Session};

mod filing;

const SILENCE: Duration = Duration::from_secs(1800);

const LARGEST_LITERAL: u32 = 64 * 1024;
const LARGEST_COMMAND: u32 = 2 * LARGEST_LITERAL;

pub const UNAVAILABLE: &str = "* BYE Service not available";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Imap(#[from] stream::Error<server::Error>),
    #[error("greeting: {0}")]
    Greeting(#[from] imap_next::imap_types::error::ValidationError),
}

fn options() -> Options {
    let mut options = Options::default();
    options.max_literal_size = LARGEST_LITERAL;
    options.max_command_size = LARGEST_COMMAND;
    options
        .set_literal_reject_text(format!("A literal has at most {LARGEST_LITERAL} octets"))
        .expect("the text is one line of ASCII");
    options
}

pub async fn serve(
    connection: serve::Connection,
    auth: &auth::AuthService,
    home: &rfc822::Station,
    messages: &messagesd_client::message::Handle,
) -> Result<(), Error> {
    let mut stream = match connection {
        Either::Left(tcp) => Stream::insecure(tcp),
        Either::Right(secured) => Stream::tls(tokio_rustls::TlsStream::Server(secured)),
    };
    let greeting = Greeting::ok(None, &format!("{} IMAP4rev1 ready", home.id))?.into_static();
    let mut conn = Connection {
        clock: urf::time::Clock::system(),
        server: Server::new(options(), greeting),
        session: Session::new(),
        password_login: PasswordLogin::new(auth.clone(), "IMAP"),
        home,
        messages,
    };

    // Drive the protocol until greeting is sent.
    while !matches!(stream.next(&mut conn.server).await?, Event::GreetingSent { .. }) {}

    loop {
        let heard = unless_silent("the client", SILENCE, stream.next(&mut conn.server)).await;
        let Ok(event) = heard else {
            let silence = urf::duration::friendly(SILENCE);
            let bye = Status::bye(None, format!("Nothing received for {silence}")).unwrap();
            let last = conn.server.enqueue_status(bye);
            send_through(last, &mut stream, &mut conn.server).await;
            return Ok(());
        };
        let event = match event {
            Err(stream::Error::State(error)) => {
                conn.refuse_unreadable(&error);
                continue;
            }
            event => event?,
        };
        match event {
            Event::CommandReceived { command } => {
                let tag = command.tag;
                match command.body {
                    CommandBody::Capability => {
                        let capabilities =
                            vec![Capability::Imap4Rev1, Capability::Move, Capability::Namespace];
                        conn.server
                            .enqueue_data(Data::Capability(capabilities.try_into().unwrap()));
                        enqueue_ok(&mut conn.server, tag, "CAPABILITY completed");
                    }
                    CommandBody::Logout => {
                        conn.server
                            .enqueue_status(Status::bye(None, "Server logging out").unwrap());
                        let completed = Status::ok(Some(tag), None, "LOGOUT completed").unwrap();
                        let last = conn.server.enqueue_status(completed);
                        send_through(last, &mut stream, &mut conn.server).await;
                        return Ok(());
                    }
                    CommandBody::Login { username, password } => {
                        let password = password.declassify();
                        let answered = conn.login(tag, username.as_ref(), password.as_ref()).await;
                        if let ControlFlow::Break(last) = answered {
                            send_through(last, &mut stream, &mut conn.server).await;
                            return Ok(());
                        }
                    }
                    body => conn.mailbox_command(tag, body).await,
                }
            }
            Event::CommandAuthenticateReceived { command_authenticate } => {
                let _ = conn.server.authenticate_finish(
                    Status::no(Some(command_authenticate.tag), None, "Use LOGIN instead").unwrap(),
                );
            }
            Event::IdleCommandReceived { tag } => {
                let _ = conn
                    .server
                    .idle_reject(Status::no(Some(tag), None, "IDLE not supported").unwrap());
            }
            _ => {}
        }
    }
}

struct Connection<'a> {
    clock: urf::time::Clock,
    server: Server,
    session: Session,
    password_login: PasswordLogin,
    home: &'a rfc822::Station,
    messages: &'a messagesd_client::message::Handle,
}

type Tag = imap_next::imap_types::core::Tag<'static>;

struct Content {
    body: Vec<u8>,
    files: Vec<Vec<u8>>,
}

impl Connection<'_> {
    fn refuse_unreadable(&mut self, error: &server::Error) {
        let (command, text) = match error {
            server::Error::LiteralTooLong { .. } => return,
            server::Error::MalformedMessage { discarded_bytes } => {
                (discarded_bytes, "Command is unknown or malformed".to_owned())
            }
            server::Error::ExpectedCrlfGotLf { discarded_bytes } => {
                (discarded_bytes, "A line ends with CR LF".to_owned())
            }
            server::Error::CommandTooLong { discarded_bytes } => {
                (discarded_bytes, format!("A command has at most {LARGEST_COMMAND} octets"))
            }
        };
        let tag = tag_of(command.declassify());
        self.server.enqueue_status(Status::bad(tag, None, text).unwrap());
    }

    async fn mailbox_command(&mut self, tag: Tag, body: CommandBody<'static>) {
        match body {
            CommandBody::Select { mailbox } => self.select(tag, &mailbox, Access::ReadWrite).await,
            CommandBody::Examine { mailbox } => self.select(tag, &mailbox, Access::ReadOnly).await,
            CommandBody::List { reference, mailbox_wildcard } => {
                self.list(tag, &pattern(&reference, &mailbox_wildcard), Listing::List).await;
            }
            CommandBody::Lsub { reference, mailbox_wildcard } => {
                self.list(tag, &pattern(&reference, &mailbox_wildcard), Listing::Lsub).await;
            }
            CommandBody::Status { mailbox, item_names } => {
                self.status(tag, mailbox, &item_names).await
            }
            CommandBody::Namespace => self.namespace(tag),
            CommandBody::Noop => {
                self.refresh().await;
                enqueue_ok(&mut self.server, tag, "NOOP completed");
            }
            CommandBody::Subscribe { mailbox } => self.subscribe(tag, &mailbox).await,
            CommandBody::Create { mailbox } => self.create(tag, &mailbox).await,
            CommandBody::Delete { mailbox } => self.delete(tag, &mailbox).await,
            body => self.message_command(tag, body).await,
        }
    }

    async fn message_command(&mut self, tag: Tag, body: CommandBody<'static>) {
        match body {
            CommandBody::Fetch { sequence_set, macro_or_item_names, uid } => {
                self.fetch(tag, &sequence_set, &macro_or_item_names, uid).await;
            }
            CommandBody::Search { charset, criteria, uid } => {
                self.search(tag, charset.as_ref(), criteria.as_ref(), uid).await;
            }
            CommandBody::Store { sequence_set, kind, response, flags, uid } => {
                self.store(tag, &sequence_set, kind, response, &flags, uid).await;
            }
            CommandBody::Copy { sequence_set, mailbox, uid } => {
                self.copy(tag, &sequence_set, &mailbox, uid).await;
            }
            CommandBody::Move { sequence_set, mailbox, uid } => {
                self.move_to(tag, &sequence_set, &mailbox, uid).await;
            }
            CommandBody::Check => self.check(tag).await,
            CommandBody::Close => self.close(tag).await,
            CommandBody::Expunge => self.expunge(tag).await,
            body => self.refuse(tag, &body),
        }
    }

    fn refuse(&mut self, tag: Tag, body: &CommandBody<'_>) {
        if self.authenticated(&tag).is_none() {
            return;
        }
        match body {
            CommandBody::Rename { .. } => {
                enqueue_no(&mut self.server, tag, "Mailboxes cannot be renamed");
            }
            CommandBody::Append { .. } => {
                enqueue_no(&mut self.server, tag, "Messages cannot be added to a mailbox");
            }
            CommandBody::Unsubscribe { .. } => {
                enqueue_no(&mut self.server, tag, "Every mailbox is subscribed to");
            }
            _ => enqueue_bad(&mut self.server, tag, "Command not supported"),
        }
    }

    async fn subscribe(&mut self, tag: Tag, mailbox: &Mailbox<'_>) {
        let Some(operator) = self.authenticated(&tag) else { return };
        if self.find_mailbox(&tag, &operator, mailbox).await.is_some() {
            enqueue_ok(&mut self.server, tag, "SUBSCRIBE completed");
        }
    }

    async fn find_mailbox(
        &mut self,
        tag: &Tag,
        operator: &station::Callsign,
        mailbox: &Mailbox<'_>,
    ) -> Option<Area> {
        let mailboxes = self.mailboxes(tag, operator).await?;
        let found = mailboxes.find(mailbox_name(mailbox));
        if found.is_none() {
            enqueue_no(&mut self.server, tag.clone(), "No such mailbox");
        }
        found
    }

    async fn mailboxes(&mut self, tag: &Tag, operator: &station::Callsign) -> Option<Mailboxes> {
        match Mailboxes::of(self.messages, operator).await {
            Ok(mailboxes) => Some(mailboxes),
            Err(e) => {
                log::error!("IMAP could not list the mailboxes: {e}");
                enqueue_no(&mut self.server, tag.clone(), "The mailboxes could not be read");
                None
            }
        }
    }

    fn authenticated(&mut self, tag: &Tag) -> Option<station::Callsign> {
        let operator = self.session.operator().cloned();
        if operator.is_none() {
            enqueue_bad(&mut self.server, tag.clone(), "Not authenticated");
        }
        operator
    }

    fn selected(&mut self, tag: &Tag) -> bool {
        let selected = self.session.is_selected();
        if !selected {
            enqueue_bad(&mut self.server, tag.clone(), "No mailbox selected");
        }
        selected
    }

    fn writable(&mut self, tag: &Tag) -> bool {
        if !self.selected(tag) {
            return false;
        }
        let writable = self.session.is_writable();
        if !writable {
            enqueue_no(&mut self.server, tag.clone(), "Mailbox is read-only");
        }
        writable
    }

    async fn login(
        &mut self,
        tag: Tag,
        username: &[u8],
        password: &[u8],
    ) -> ControlFlow<ResponseHandle> {
        if self.session.is_authenticated() {
            enqueue_bad(&mut self.server, tag, "Already authenticated");
            return ControlFlow::Continue(());
        }
        let user = std::str::from_utf8(username).unwrap_or("");
        let pass = std::str::from_utf8(password).unwrap_or("");
        let Ok(operator) = user.parse::<station::Callsign>() else {
            log::info!("IMAP: auth failed for {user}");
            let next = self.password_login.refuse().await;
            return self.refuse_login(tag, next);
        };
        match self.password_login.check(&operator, pass).await {
            Checked::LoggedIn(login) => {
                self.session.authenticate(operator, login);
                enqueue_ok(&mut self.server, tag, "LOGIN completed");
                ControlFlow::Continue(())
            }
            Checked::Refused(next) => self.refuse_login(tag, next),
            Checked::Unanswered => {
                let bye = Status::bye(None, "Service not available").unwrap();
                ControlFlow::Break(self.server.enqueue_status(bye))
            }
        }
    }

    fn refuse_login(&mut self, tag: Tag, next: ControlFlow<()>) -> ControlFlow<ResponseHandle> {
        enqueue_no(&mut self.server, tag, "LOGIN failed");
        next.map_break(|()| {
            let bye = Status::bye(None, "Too many failed logins").unwrap();
            self.server.enqueue_status(bye)
        })
    }

    async fn list(&mut self, tag: Tag, pattern: &[u8], listing: Listing) {
        let Some(operator) = self.authenticated(&tag) else { return };
        let Some(mailboxes) = self.mailboxes(&tag, &operator).await else { return };
        for name in mailboxes.matching(pattern) {
            if let Ok(mailbox) = Mailbox::try_from(name.text) {
                self.server.enqueue_data(listing.data(mailbox, name.selectable));
            }
        }
        let completed = match listing {
            Listing::List => "LIST completed",
            Listing::Lsub => "LSUB completed",
        };
        enqueue_ok(&mut self.server, tag, completed);
    }

    fn namespace(&mut self, tag: Tag) {
        if self.authenticated(&tag).is_none() {
            return;
        }
        let under = |prefix: String| {
            let prefix = IString::try_from(prefix).unwrap();
            vec![Namespace::new(prefix, Some(QuotedChar::try_from('/').unwrap()))]
        };
        self.server.enqueue_data(Data::Namespace {
            personal: under(String::new()),
            other: Vec::new(),
            shared: under(mailbox::bulletins_prefix()),
        });
        enqueue_ok(&mut self.server, tag, "NAMESPACE completed");
    }

    async fn refresh(&mut self) {
        let Some((operator, area)) = self.session.selection() else { return };
        let messages = match session::load_mailbox(self.messages, operator, area).await {
            Ok(mailbox) => mailbox.messages,
            Err(e) => {
                log::error!("IMAP refresh error: {e}");
                return;
            }
        };
        for seq in self.session.drop_missing(&messages) {
            self.server.enqueue_data(Data::Expunge(seq));
        }
        if self.session.add_new(messages) {
            self.server.enqueue_data(Data::Exists(self.session.max_value(false)));
        }
    }

    async fn check(&mut self, tag: Tag) {
        if !self.selected(&tag) {
            return;
        }
        self.refresh().await;
        enqueue_ok(&mut self.server, tag, "CHECK completed");
    }

    async fn select(&mut self, tag: Tag, mailbox: &Mailbox<'_>, access: Access) {
        let Some(operator) = self.authenticated(&tag) else { return };
        self.session.deselect();
        let Some(area) = self.find_mailbox(&tag, &operator, mailbox).await else { return };
        let loaded = session::load_mailbox(self.messages, &operator, &area).await;
        let session::Mailbox { uid_next, messages: msgs } = match loaded {
            Ok(mailbox) => mailbox,
            Err(e) => {
                log::error!("IMAP SELECT error: {e}");
                enqueue_no(&mut self.server, tag, "SELECT failed");
                return;
            }
        };
        let count = u32::try_from(msgs.len()).unwrap_or(u32::MAX);
        let unseen = session::first_unseen(&msgs);
        let permanent = permanent_flags(access, session::keeps_seen(&area, &operator));
        self.session.select(area, access, msgs);

        self.server.enqueue_data(Data::Exists(count));
        self.server.enqueue_data(Data::Recent(0));
        self.server.enqueue_data(Data::Flags(vec![Flag::Seen, Flag::Deleted]));
        let mut codes = vec![
            (Code::UidValidity(NonZeroU32::MIN), "UIDs valid"),
            (Code::UidNext(uid_next), "Predicted next UID"),
        ];
        if let Some(unseen) = unseen {
            codes.push((Code::Unseen(unseen), "Unseen messages"));
        }
        codes.push((Code::PermanentFlags(permanent), "Permanent flags"));
        for (code, text) in codes {
            self.server.enqueue_status(Status::ok(None, Some(code), text).unwrap());
        }
        let (code, text) = match access {
            Access::ReadWrite => (Code::ReadWrite, "SELECT completed"),
            Access::ReadOnly => (Code::ReadOnly, "EXAMINE completed"),
        };
        self.server.enqueue_status(Status::ok(Some(tag), Some(code), text).unwrap());
    }

    async fn fetch(
        &mut self,
        tag: Tag,
        sequence_set: &SequenceSet,
        names: &MacroOrMessageDataItemNames<'_>,
        uid: bool,
    ) {
        if !self.selected(&tag) {
            return;
        }
        let Ok(item_names) = expand_fetch_items(names) else {
            enqueue_bad(&mut self.server, tag, "FETCH item not supported");
            return;
        };
        let ranges = sequence_set_to_ranges(sequence_set, self.session.max_value(uid));
        let mut unreadable = false;
        for idx in self.session.resolve_set(&ranges, uid) {
            if let Err(e) = self.fetch_message(idx, &item_names, uid).await {
                log::error!("IMAP FETCH body error: {e}");
                unreadable = true;
            }
        }
        if unreadable {
            enqueue_no(&mut self.server, tag, "Some messages could not be read");
        } else {
            enqueue_ok(&mut self.server, tag, "FETCH completed");
        }
    }

    async fn fetch_message(
        &mut self,
        idx: usize,
        item_names: &[FetchItem],
        uid: bool,
    ) -> Result<(), messagesd_client::Error> {
        let content = self.content(&self.session.messages()[idx].header, item_names).await?;
        let newly_seen = item_names.iter().any(sets_seen)
            && self.session.is_writable()
            && self.store_seen(idx, true).await.unwrap_or_else(|e| {
                log::error!("IMAP FETCH \\Seen error: {e}");
                false
            });
        let msg = &self.session.messages()[idx];
        let mut items = build_fetch_response(msg, content.as_ref(), item_names, uid, self.home);
        if newly_seen && !item_names.contains(&FetchItem::Flags) {
            items.push(MessageDataItem::Flags(current_flags(msg)));
        }
        if let Ok(items) = Vec1::try_from(items) {
            self.server.enqueue_data(Data::Fetch { seq: session::seq(idx), items });
        }
        Ok(())
    }

    async fn content(
        &self,
        header: &message::Header,
        item_names: &[FetchItem],
    ) -> Result<Option<Content>, messagesd_client::Error> {
        if !item_names.iter().any(needs_body) {
            return Ok(None);
        }
        let body = self.body(header.id).await?;
        let files = if item_names.iter().any(needs_files) {
            self.messages.read_attachments(header, self.session.requester()).await?
        } else {
            Vec::new()
        };
        Ok(Some(Content { body, files }))
    }

    async fn body(&self, id: message::Id) -> Result<Vec<u8>, messagesd_client::Error> {
        self.messages
            .read_body(id, self.session.requester())
            .await
            .map(|body| internet_utils::wire::crlf(&body))
    }

    async fn search(
        &mut self,
        tag: Tag,
        charset: Option<&Charset<'_>>,
        criteria: &[SearchKey<'_>],
        uid: bool,
    ) {
        if !self.selected(&tag) {
            return;
        }
        if !charset.is_none_or(search::knows) {
            let allowed = ["US-ASCII", "UTF-8"]
                .map(|name| Charset::from(Atom::try_from(name).expect("the name is an atom")));
            let code = Code::BadCharset { allowed: allowed.into() };
            let text = "SEARCH charset not supported";
            self.server.enqueue_status(Status::no(Some(tag), Some(code), text).unwrap());
            return;
        }
        match self.found(criteria, uid).await {
            Ok(ids) => {
                self.server.enqueue_data(Data::Search(ids));
                enqueue_ok(&mut self.server, tag, "SEARCH completed");
            }
            Err(e) => {
                log::error!("IMAP SEARCH body error: {e}");
                enqueue_no(&mut self.server, tag, "SEARCH failed");
            }
        }
    }

    async fn found(
        &self,
        criteria: &[SearchKey<'_>],
        uid: bool,
    ) -> Result<Vec<NonZeroU32>, messagesd_client::Error> {
        let needs_body = criteria.iter().any(search::needs_body);
        let mut ids = Vec::new();
        for (idx, message) in self.session.messages().iter().enumerate() {
            let body = if needs_body { self.body(message.header.id).await? } else { Vec::new() };
            let seq = session::seq(idx);
            let candidate = search::Candidate {
                seq,
                last_seq: self.session.max_value(false),
                last_uid: self.session.max_value(true),
                message,
                body: &body,
                home: self.home,
            };
            if criteria.iter().all(|key| candidate.matches(key)) {
                ids.push(if uid { message.uid } else { seq });
            }
        }
        Ok(ids)
    }

    async fn store(
        &mut self,
        tag: Tag,
        sequence_set: &SequenceSet,
        kind: StoreType,
        response: StoreResponse,
        flags: &[Flag<'_>],
        uid: bool,
    ) {
        if !self.writable(&tag) {
            return;
        }
        let changes = FlagChanges::new(kind, flags);
        let ranges = sequence_set_to_ranges(sequence_set, self.session.max_value(uid));
        let mut unstored = false;
        for idx in self.session.resolve_set(&ranges, uid) {
            if let Err(e) = self.store_flags(idx, &changes).await {
                log::error!("IMAP STORE \\Seen error: {e}");
                unstored = true;
            }
            let msg = &self.session.messages()[idx];
            let items = build_fetch_response(msg, None, &[FetchItem::Flags], uid, self.home);
            if response == StoreResponse::Answer
                && let Ok(items) = Vec1::try_from(items)
            {
                self.server.enqueue_data(Data::Fetch { seq: session::seq(idx), items });
            }
        }
        if unstored {
            enqueue_no(&mut self.server, tag, "Some flags could not be stored");
        } else {
            enqueue_ok(&mut self.server, tag, "STORE completed");
        }
    }

    async fn store_flags(
        &mut self,
        idx: usize,
        changes: &FlagChanges,
    ) -> Result<(), messagesd_client::Error> {
        if let Some(deleted) = changes.deleted {
            self.session.set_deleted_at(idx, deleted);
        }
        if let Some(seen) = changes.seen {
            self.store_seen(idx, seen).await?;
        }
        Ok(())
    }

    async fn store_seen(
        &mut self,
        idx: usize,
        seen: bool,
    ) -> Result<bool, messagesd_client::Error> {
        let header = &self.session.messages()[idx].header;
        if header.read() == seen {
            return Ok(false);
        }
        let read_at = seen.then(|| self.clock.now());
        self.persist_seen(header, read_at).await?;
        self.session.set_read_at(idx, read_at);
        Ok(true)
    }

    async fn persist_seen(
        &self,
        header: &message::Header,
        read_at: Option<jiff::Timestamp>,
    ) -> Result<(), messagesd_client::Error> {
        let is_kept = self.session.selection().is_some_and(|(user, area)| {
            session::keeps_seen(area, user) && header.dst.names(user.as_str())
        });
        if !is_kept || header.msg_type != message::Type::Personal {
            return Ok(());
        }
        match read_at {
            Some(at) => self.messages.mark_read(header.id, at, self.session.requester()).await,
            None => self.messages.mark_unread(header.id, self.session.requester()).await,
        }
    }

    async fn close(&mut self, tag: Tag) {
        if !self.selected(&tag) {
            return;
        }
        self.discard_deleted().await;
        self.session.close();
        enqueue_ok(&mut self.server, tag, "CLOSE completed");
    }

    async fn expunge(&mut self, tag: Tag) {
        if !self.writable(&tag) {
            return;
        }
        let kept = self.discard_deleted().await;
        for (idx, _) in &kept {
            let flags = MessageDataItem::Flags(current_flags(&self.session.messages()[*idx]));
            let items = Vec1::from(flags);
            self.server.enqueue_data(Data::Fetch { seq: session::seq(*idx), items });
        }
        for (seq, _) in self.session.expunge() {
            self.server.enqueue_data(Data::Expunge(seq));
        }
        match kept.first() {
            Some((_, why)) => enqueue_no(&mut self.server, tag, why),
            None => enqueue_ok(&mut self.server, tag, "EXPUNGE completed"),
        }
    }

    async fn discard_deleted(&mut self) -> Vec<(usize, &'static str)> {
        let Some((_, area)) = self.session.selection() else { return Vec::new() };
        let area = area.clone();
        let requester = self.session.requester();
        let mut kept = Vec::new();
        for (idx, id) in self.session.deleted() {
            let why = match self.messages.discard(&area, &[id], requester).await {
                Ok(()) => continue,
                Err(messagesd_client::Error::Refused(Refusal::NotYours(_))) => {
                    "Only its sender, its recipient or the sysop may delete a message"
                }
                Err(e) => {
                    log::error!("IMAP discard error: {e}");
                    "Some messages could not be deleted"
                }
            };
            self.session.set_deleted_at(idx, false);
            kept.push((idx, why));
        }
        kept
    }

    async fn status(
        &mut self,
        tag: Tag,
        mailbox: Mailbox<'static>,
        item_names: &[StatusDataItemName],
    ) {
        let Some(operator) = self.authenticated(&tag) else { return };
        let Some(area) = self.find_mailbox(&tag, &operator, &mailbox).await else { return };
        let loaded = session::load_mailbox(self.messages, &operator, &area).await;
        let session::Mailbox { uid_next, messages: msgs } = match loaded {
            Ok(mailbox) => mailbox,
            Err(e) => {
                log::error!("IMAP STATUS load error: {e}");
                enqueue_no(&mut self.server, tag, "No such mailbox");
                return;
            }
        };
        let count = u32::try_from(msgs.len()).unwrap_or(u32::MAX);
        let unseen = session::unseen(&msgs);
        let items: Vec<StatusDataItem> = item_names
            .iter()
            .filter_map(|name| match name {
                StatusDataItemName::Messages => Some(StatusDataItem::Messages(count)),
                StatusDataItemName::Recent => Some(StatusDataItem::Recent(0)),
                StatusDataItemName::Unseen => Some(StatusDataItem::Unseen(unseen)),
                StatusDataItemName::UidNext => Some(StatusDataItem::UidNext(uid_next)),
                StatusDataItemName::UidValidity => {
                    Some(StatusDataItem::UidValidity(NonZeroU32::MIN))
                }
                StatusDataItemName::Deleted | StatusDataItemName::DeletedStorage => None,
            })
            .collect();
        self.server.enqueue_data(Data::Status { mailbox, items: items.into() });
        enqueue_ok(&mut self.server, tag, "STATUS completed");
    }
}

// ── Response helpers ────────────────────────────────────────────

fn enqueue_ok(
    server: &mut Server,
    tag: imap_next::imap_types::core::Tag<'static>,
    text: &'static str,
) {
    server.enqueue_status(Status::ok(Some(tag), None, text).unwrap().into_static());
}

fn enqueue_no(
    server: &mut Server,
    tag: imap_next::imap_types::core::Tag<'static>,
    text: &'static str,
) {
    server.enqueue_status(Status::no(Some(tag), None, text).unwrap().into_static());
}

fn enqueue_bad(
    server: &mut Server,
    tag: imap_next::imap_types::core::Tag<'static>,
    text: &'static str,
) {
    server.enqueue_status(Status::bad(Some(tag), None, text).unwrap().into_static());
}

fn tag_of(command: &[u8]) -> Option<Tag> {
    let space = command.iter().position(|octet| *octet == b' ')?;
    Tag::try_from(command[..space].to_vec()).ok()
}

async fn send_through(last: ResponseHandle, stream: &mut Stream, server: &mut Server) {
    loop {
        match stream.next(&mut *server).await {
            Ok(Event::ResponseSent { handle, .. }) if handle == last => break,
            Ok(_) => {}
            Err(_) => return,
        }
    }
    let _ = stream.flush().await;
}

// ── Mailbox helpers ─────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
enum Listing {
    List,
    Lsub,
}

impl Listing {
    fn data(self, mailbox: Mailbox<'static>, selectable: bool) -> Data<'static> {
        let items = if selectable { vec![] } else { vec![FlagNameAttribute::Noselect] };
        let delimiter = Some(QuotedChar::try_from('/').unwrap());
        match self {
            Self::List => Data::List { items, delimiter, mailbox },
            Self::Lsub => Data::Lsub { items, delimiter, mailbox },
        }
    }
}

fn pattern(reference: &Mailbox<'_>, wildcard: &ListMailbox<'_>) -> Vec<u8> {
    let wildcard = match wildcard {
        ListMailbox::Token(token) => token.as_ref(),
        ListMailbox::String(string) => string.as_ref(),
    };
    if wildcard.is_empty() {
        return Vec::new();
    }
    [mailbox_name(reference), wildcard].concat()
}

fn mailbox_name<'a>(mailbox: &'a Mailbox<'_>) -> &'a [u8] {
    match mailbox {
        Mailbox::Inbox => b"INBOX",
        Mailbox::Other(other) => other.as_ref(),
    }
}

// ── Sequence set helpers ────────────────────────────────────────

pub(crate) fn sequence_set_to_ranges(set: &SequenceSet, max: u32) -> Vec<(u32, u32)> {
    let mut ranges = Vec::new();
    for seq in set.0.as_ref() {
        match seq {
            Sequence::Single(sou) => {
                let v = seq_or_uid_value(*sou, max);
                ranges.push((v, v));
            }
            Sequence::Range(lo, hi) => {
                let lo = seq_or_uid_value(*lo, max);
                let hi = seq_or_uid_value(*hi, max);
                ranges.push((lo, hi));
            }
        }
    }
    ranges
}

fn seq_or_uid_value(sou: SeqOrUid, max: u32) -> u32 {
    match sou {
        SeqOrUid::Value(v) => v.get(),
        SeqOrUid::Asterisk => max,
    }
}

// ── FETCH helpers ───────────────────────────────────────────────

/// The kinds of FETCH item that the server can answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FetchItem {
    Flags,
    Envelope,
    InternalDate,
    Rfc822Size,
    Body(BodyItem),
    Uid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BodyItem {
    Structure,
    ExtensibleStructure,
    Rfc822,
    Rfc822Header,
    Rfc822Text,
    Section { section: Option<Section<'static>>, partial: Option<(u32, NonZeroU32)>, peek: bool },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unsupported;

pub(crate) fn expand_fetch_items(
    m: &MacroOrMessageDataItemNames<'_>,
) -> Result<Vec<FetchItem>, Unsupported> {
    match m {
        MacroOrMessageDataItemNames::Macro(mac) => mac.expand().iter().map(fetch_item).collect(),
        MacroOrMessageDataItemNames::MessageDataItemNames(names) => {
            names.iter().map(fetch_item).collect()
        }
    }
}

fn fetch_item(name: &MessageDataItemName<'_>) -> Result<FetchItem, Unsupported> {
    match name {
        MessageDataItemName::Flags => Ok(FetchItem::Flags),
        MessageDataItemName::Envelope => Ok(FetchItem::Envelope),
        MessageDataItemName::InternalDate => Ok(FetchItem::InternalDate),
        MessageDataItemName::Rfc822Size => Ok(FetchItem::Rfc822Size),
        MessageDataItemName::Uid => Ok(FetchItem::Uid),
        _ => body_item(name).map(FetchItem::Body),
    }
}

fn body_item(name: &MessageDataItemName<'_>) -> Result<BodyItem, Unsupported> {
    match name {
        MessageDataItemName::Body => Ok(BodyItem::Structure),
        MessageDataItemName::BodyStructure => Ok(BodyItem::ExtensibleStructure),
        MessageDataItemName::Rfc822 => Ok(BodyItem::Rfc822),
        MessageDataItemName::Rfc822Header => Ok(BodyItem::Rfc822Header),
        MessageDataItemName::Rfc822Text => Ok(BodyItem::Rfc822Text),
        MessageDataItemName::BodyExt { section, partial, peek } => Ok(BodyItem::Section {
            section: section.clone().map(IntoStatic::into_static),
            partial: *partial,
            peek: *peek,
        }),
        _ => Err(Unsupported),
    }
}

fn needs_body(item: &FetchItem) -> bool {
    matches!(item, FetchItem::Body(_) | FetchItem::Rfc822Size)
}

fn needs_files(item: &FetchItem) -> bool {
    match item {
        FetchItem::Body(BodyItem::Rfc822 | BodyItem::Rfc822Text) => true,
        FetchItem::Body(BodyItem::Section { section, .. }) => match section {
            None | Some(Section::Text(None)) => true,
            Some(Section::Part(part)) => part_index(part) != Some(0),
            Some(_) => false,
        },
        _ => false,
    }
}

fn sets_seen(item: &FetchItem) -> bool {
    matches!(
        item,
        FetchItem::Body(
            BodyItem::Rfc822 | BodyItem::Rfc822Text | BodyItem::Section { peek: false, .. }
        )
    )
}

fn build_body_item(
    item: &BodyItem,
    header: &message::Header,
    content: &Content,
    home: &rfc822::Station,
) -> MessageDataItem<'static> {
    let Content { body, files } = content;
    match item {
        BodyItem::Structure => MessageDataItem::Body(structure(header, body, home, |_| None)),
        BodyItem::ExtensibleStructure => {
            MessageDataItem::BodyStructure(structure(header, body, home, disposition))
        }
        BodyItem::Rfc822Header => {
            let headers = format!("{}\r\n", rfc822::headers(header, body, home));
            MessageDataItem::Rfc822Header(string_to_nstring(&headers))
        }
        BodyItem::Rfc822 => {
            let message = rfc822::render(header, body, files, home);
            MessageDataItem::Rfc822(octets_to_nstring(message.into()))
        }
        BodyItem::Rfc822Text => {
            let text = rfc822::text(header, body, files, home);
            MessageDataItem::Rfc822Text(octets_to_nstring(text.into()))
        }
        BodyItem::Section { section, partial, .. } => {
            let data = section_text(section.as_ref(), header, content, home)
                .map(|text| literal(octets(text, *partial)));
            MessageDataItem::BodyExt {
                section: section.clone(),
                origin: partial.map(|(origin, _)| origin),
                data: NString(data),
            }
        }
    }
}

fn structure(
    header: &message::Header,
    body: &[u8],
    home: &rfc822::Station,
    extension: impl Fn(&rfc822::Part) -> Option<SinglePartExtensionData<'static>>,
) -> BodyStructure<'static> {
    let parts = rfc822::parts(header, body, home);
    let mut bodies: Vec<BodyStructure<'static>> =
        parts.iter().map(|part| part_structure(part, extension(part))).collect();
    if header.attachments.is_empty() {
        return bodies.remove(0);
    }
    BodyStructure::Multi {
        bodies: Vec1::try_from(bodies).expect("a message has a text part"),
        subtype: istring("MIXED"),
        extension_data: None,
    }
}

fn part_structure(
    part: &rfc822::Part,
    extension_data: Option<SinglePartExtensionData<'static>>,
) -> BodyStructure<'static> {
    let upper = |text: &str| istring(&text.to_ascii_uppercase());
    let charset = part.charset.as_ref().map(|name| (istring("CHARSET"), upper(name)));
    let specific = if part.media_type == "text" {
        SpecificFields::Text {
            subtype: upper(&part.subtype),
            number_of_lines: u32::try_from(part.lines).unwrap_or(u32::MAX),
        }
    } else {
        SpecificFields::Basic { r#type: upper(&part.media_type), subtype: upper(&part.subtype) }
    };
    BodyStructure::Single {
        body: Body {
            basic: BasicFields {
                parameter_list: charset.into_iter().collect(),
                id: NString(None),
                description: NString(None),
                content_transfer_encoding: upper(part.transfer_encoding),
                size: u32::try_from(part.size).unwrap_or(u32::MAX),
            },
            specific,
        },
        extension_data,
    }
}

fn disposition(part: &rfc822::Part) -> Option<SinglePartExtensionData<'static>> {
    let file_name = match part.file_name.as_ref()? {
        FileName::Text(name) if name.is_ascii() => (istring("FILENAME"), istring(name)),
        FileName::Text(name) => (istring("FILENAME*"), istring(&rfc822::extended_value(name))),
        FileName::Extended(value) => (istring("FILENAME*"), istring(value)),
    };
    let disposition = Some((istring("ATTACHMENT"), vec![file_name]));
    let tail = Some(Disposition { disposition, tail: None });
    Some(SinglePartExtensionData { md5: NString(None), tail })
}

fn section_text(
    section: Option<&Section<'_>>,
    header: &message::Header,
    content: &Content,
    home: &rfc822::Station,
) -> Option<Vec<u8>> {
    let Content { body, files } = content;
    let headers = &rfc822::headers(header, body, home);
    match section {
        None => Some(rfc822::render(header, body, files, home).into()),
        Some(Section::Header(None)) => Some(format!("{headers}\r\n").into()),
        Some(Section::HeaderFields(None, names)) => {
            Some(header_fields(headers, |name| names_field(names, name)).into())
        }
        Some(Section::HeaderFieldsNot(None, names)) => {
            Some(header_fields(headers, |name| !names_field(names, name)).into())
        }
        Some(Section::Text(None)) => Some(rfc822::text(header, body, files, home).into()),
        Some(Section::Part(part)) => {
            rfc822::contents(body, files).nth(part_index(part)?).map(Cow::into_owned)
        }
        Some(Section::Mime(part)) if !header.attachments.is_empty() => {
            let parts = rfc822::parts(header, body, home);
            Some(format!("{}\r\n", parts.get(part_index(part)?)?.fields()).into())
        }
        Some(_) => None,
    }
}

fn part_index(part: &Part) -> Option<usize> {
    let [number] = part.0.as_ref() else { return None };
    usize::try_from(number.get() - 1).ok()
}

fn names_field(names: &Vec1<AString<'_>>, field: &str) -> bool {
    names.as_ref().iter().any(|name| name.as_ref().eq_ignore_ascii_case(field.as_bytes()))
}

fn header_fields(headers: &str, wanted: impl Fn(&str) -> bool) -> String {
    let mut kept = String::new();
    let mut keeping = false;
    for line in headers.split_inclusive("\r\n") {
        if !line.starts_with([' ', '\t']) {
            keeping = wanted(line.split_once(':').map_or(line, |(name, _)| name));
        }
        if keeping {
            kept.push_str(line);
        }
    }
    kept.push_str("\r\n");
    kept
}

fn octets(text: Vec<u8>, partial: Option<(u32, NonZeroU32)>) -> Vec<u8> {
    let Some((origin, count)) = partial else { return text };
    let origin = usize::try_from(origin).unwrap_or(usize::MAX);
    let count = usize::try_from(count.get()).unwrap_or(usize::MAX);
    text.into_iter().skip(origin).take(count).collect()
}

fn build_fetch_response(
    msg: &MailboxMessage,
    content: Option<&Content>,
    items: &[FetchItem],
    uid_mode: bool,
    home: &rfc822::Station,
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
                result.push(build_envelope(msg, home));
            }
            FetchItem::InternalDate => {
                result.extend(build_internal_date(msg));
            }
            FetchItem::Rfc822Size => {
                result.extend(content.map(|content| {
                    let size = rfc822::size(&msg.header, &content.body, home);
                    MessageDataItem::Rfc822Size(u32::try_from(size).unwrap_or(u32::MAX))
                }));
            }
            FetchItem::Body(item) => {
                result.extend(
                    content.map(|content| build_body_item(item, &msg.header, content, home)),
                );
            }
        }
    }

    // UID FETCH always includes UID.
    if uid_mode && !result.iter().any(|i| matches!(i, MessageDataItem::Uid(_))) {
        result.push(MessageDataItem::Uid(msg.uid));
    }

    result
}

fn permanent_flags(access: Access, keeps_seen: bool) -> Vec<FlagPerm<'static>> {
    match access {
        Access::ReadOnly => Vec::new(),
        Access::ReadWrite if keeps_seen => {
            vec![FlagPerm::Flag(Flag::Seen), FlagPerm::Flag(Flag::Deleted)]
        }
        Access::ReadWrite => vec![FlagPerm::Flag(Flag::Deleted)],
    }
}

struct FlagChanges {
    deleted: Option<bool>,
    seen: Option<bool>,
}

impl FlagChanges {
    fn new(kind: StoreType, flags: &[Flag<'_>]) -> Self {
        Self {
            deleted: stored(kind, flags.contains(&Flag::Deleted)),
            seen: stored(kind, flags.contains(&Flag::Seen)),
        }
    }
}

fn stored(kind: StoreType, named: bool) -> Option<bool> {
    match kind {
        StoreType::Add => named.then_some(true),
        StoreType::Remove => named.then_some(false),
        StoreType::Replace => Some(named),
    }
}

fn current_flags(msg: &MailboxMessage) -> Vec<FlagFetch<'static>> {
    let mut flags = Vec::new();
    if msg.header.read() {
        flags.push(FlagFetch::Flag(Flag::Seen));
    }
    if msg.deleted {
        flags.push(FlagFetch::Flag(Flag::Deleted));
    }
    flags
}

fn build_envelope(msg: &MailboxMessage, home: &rfc822::Station) -> MessageDataItem<'static> {
    let from_addr = envelope_from(&msg.header.from, &home.id);
    let to_addr = envelope_to(&msg.header.dst, &home.id);
    let date = string_to_nstring(&rfc822::date(msg.header.created));
    let subject = rfc822::subject(&msg.header.subject, &home.charset);
    let subject = string_to_nstring(&rfc822::field_value(&subject, "Subject"));
    let message_id = string_to_nstring(&rfc822::message_id(msg.header.id, &home.id));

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

fn build_internal_date(msg: &MailboxMessage) -> Option<MessageDataItem<'static>> {
    use serde::Deserialize;
    use serde::de::IntoDeserializer;
    use serde::de::value::{Error, StrDeserializer};
    let created = msg.header.created.strftime("%FT%TZ").to_string();
    let rfc3339: StrDeserializer<'_, Error> = created.as_str().into_deserializer();
    DateTime::deserialize(rfc3339).ok().map(MessageDataItem::InternalDate)
}

fn envelope_from(from: &message::Originator, node_id: &station::Id) -> Address<'static> {
    match from {
        message::Originator::Station(sender) => make_address(sender, node_id),
        message::Originator::Email(address) => mailbox(address.local(), address.domain()),
    }
}

fn envelope_to(dst: &message::Destination, node_id: &station::Id) -> Address<'static> {
    match dst {
        message::Destination::Station { to, .. } => make_address(to, node_id),
        message::Destination::Email(address) => mailbox(address.local(), address.domain()),
    }
}

fn make_address(word: &[u8], node_id: &station::Id) -> Address<'static> {
    mailbox(&rfc822::local_part_for(word), &node_id.to_string().to_ascii_lowercase())
}

fn mailbox(local: &str, host: &str) -> Address<'static> {
    Address {
        name: NString(None),
        adl: NString(None),
        mailbox: string_to_nstring(local),
        host: string_to_nstring(host),
    }
}

/// Convert a string into an IMAP NString.
fn string_to_nstring(s: &str) -> NString<'static> {
    NString(Some(istring(s)))
}

fn octets_to_nstring(octets: Vec<u8>) -> NString<'static> {
    let text = String::from_utf8(octets);
    NString(Some(text.map_or_else(|e| literal(e.into_bytes()), |text| istring(&text))))
}

fn istring(text: &str) -> IString<'static> {
    IString::try_from(text.to_owned()).unwrap_or_else(|_| {
        // Fall back to literal for strings that can't be quoted.
        literal(text.as_bytes().to_vec())
    })
}

fn literal(mut octets: Vec<u8>) -> IString<'static> {
    for octet in &mut octets {
        if *octet == b'\0' {
            *octet = b' ';
        }
    }
    IString::Literal(Literal::try_from(octets).expect("the octets have no NUL"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bstr::{BString, ByteSlice as _};
    use imap_next::imap_types::fetch::Macro as FetchMacro;
    use imap_next::{Interrupt, Io, State as _};
    use messagesd_client::message::Requester;
    use urf_mail::message;
    use userd_client::auth::{Login, Role};

    mod filing;

    const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_700_000_000, 500_000_000);
    const EARLIER: jiff::Timestamp = jiff::Timestamp::constant(1_600_000_000, 0);

    async fn connection(ts: &testkit::messagesd::TestStation) -> Connection<'_> {
        connection_as(ts, "W1AW", Login::default()).await
    }

    async fn connection_as<'a>(
        ts: &'a testkit::messagesd::TestStation,
        call: &str,
        login: Login,
    ) -> Connection<'a> {
        let mut conn = Connection {
            clock: urf::time::Clock::fixed(NOW),
            server: Server::new(options(), Greeting::ok(None, "ready").unwrap()),
            session: Session::new(),
            password_login: PasswordLogin::new(ts.users.auth.clone(), "IMAP"),
            home: &ts.home,
            messages: &ts.messagesd.messages,
        };
        conn.session.authenticate(urf::station::testing::who(call), login);
        conn.select("A1".try_into().unwrap(), &Mailbox::Inbox, Access::ReadWrite).await;
        conn
    }

    async fn store_first(conn: &mut Connection<'_>, kind: StoreType, flags: &[Flag<'_>]) {
        conn.store(
            "A2".try_into().unwrap(),
            &SequenceSet::from(NonZeroU32::MIN),
            kind,
            StoreResponse::Answer,
            flags,
            false,
        )
        .await;
    }

    fn selected_flags(conn: &Connection<'_>) -> Vec<FlagFetch<'static>> {
        current_flags(&conn.session.messages()[0])
    }

    async fn reselected_flags(conn: &mut Connection<'_>) -> Vec<FlagFetch<'static>> {
        conn.select("A3".try_into().unwrap(), &Mailbox::Inbox, Access::ReadWrite).await;
        selected_flags(conn)
    }

    fn create_message(ts: &testkit::messagesd::TestStation) -> message::Id {
        create(ts, ("N7LEM", "W1AW"), "Clock", 1_700_000_000, "text")
    }

    fn create(
        ts: &testkit::messagesd::TestStation,
        (from, to): (&str, &str),
        subject: &str,
        second: i64,
        body: &str,
    ) -> message::Id {
        let created = jiff::Timestamp::from_second(second).unwrap();
        let new = urf_mail::message::testing::new_message(
            message::Type::Personal,
            from,
            to,
            subject,
            created,
        );
        ts.store.messages.create_message(new, body).unwrap()
    }

    fn create_with_a_file(ts: &testkit::messagesd::TestStation, name: &str, content_type: &str) {
        let created = jiff::Timestamp::constant(1_700_000_000, 0);
        let mut new = urf_mail::message::testing::new_message(
            message::Type::Personal,
            "N7LEM",
            "W1AW",
            "Clock",
            created,
        );
        new.attachments =
            vec![urf_mail::Attachment::new(name.into(), content_type.to_owned(), vec![1, 2])];
        ts.store.messages.create_message(new, "text").unwrap();
    }

    async fn read_at(
        ts: &testkit::messagesd::TestStation,
        id: message::Id,
    ) -> Option<jiff::Timestamp> {
        ts.messagesd.messages.get_header(id, Requester::Station).await.unwrap().read_at
    }

    #[tokio::test]
    async fn a_login_that_userd_does_not_answer_within_five_seconds_is_answered_with_bye() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use urf::telemetry::testing::{keep_warnings, warnings_about};
        keep_warnings();
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (users, mut logins) = userd::test_util::client_withholding(&["LogIn"]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let mut client = tokio::net::TcpStream::connect(at).await.unwrap();
        let (near, _) = listener.accept().await.unwrap();
        client.write_all(b"a LOGIN G4KLX hunter2\r\n").await.unwrap();
        let served = serve(Either::Left(near), &users.auth, &ts.home, &ts.messagesd.messages);
        let reaches_userd = async {
            assert_eq!(logins.recv().await.as_deref(), Some("LogIn"));
            tokio::time::pause();
        };
        let start = tokio::time::Instant::now();
        let (served, ()) = tokio::join!(served, reaches_userd);
        served.unwrap();
        assert_eq!(start.elapsed().as_secs(), 5);
        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        assert_eq!(said, "* OK N7LEM IMAP4rev1 ready\r\n* BYE Service not available\r\n");
        assert_eq!(
            warnings_about("G4KLX"),
            ["G4KLX cannot be checked: userd did not answer within 5s"]
        );
    }

    #[tokio::test]
    async fn a_client_silent_for_thirty_minutes_is_told_bye_and_the_connection_closes() {
        use tokio::io::AsyncReadExt;
        const READY: &str = "* OK N7LEM IMAP4rev1 ready\r\n";
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let mut client = tokio::net::TcpStream::connect(at).await.unwrap();
        let (near, _) = listener.accept().await.unwrap();
        let start = tokio::time::Instant::now();
        let served = serve(Either::Left(near), &ts.users.auth, &ts.home, &ts.messagesd.messages);
        let falls_silent = async {
            let mut greeting = [0u8; READY.len()];
            client.read_exact(&mut greeting).await.unwrap();
            assert_eq!(&greeting, READY.as_bytes());
            tokio::time::pause();
        };
        let conversation = async { tokio::join!(served, falls_silent) };
        let (served, ()) = tokio::time::timeout(std::time::Duration::from_secs(3600), conversation)
            .await
            .expect("the server gives the client up");
        served.unwrap();
        assert_eq!(start.elapsed().as_secs(), 1800);
        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        assert_eq!(said, "* BYE Nothing received for 30m\r\n");
    }

    async fn wrong_passwords(count: usize, then: &str) -> (String, std::time::Duration) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let operator = urf::station::testing::who("K1ABC");
        ts.users.auth.set_password(&operator, "hunter2").await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let mut client = tokio::net::TcpStream::connect(at).await.unwrap();
        let (near, _) = listener.accept().await.unwrap();
        let typed = "a LOGIN K1ABC wrong\r\n".repeat(count) + then;
        client.write_all(typed.as_bytes()).await.unwrap();
        let start = tokio::time::Instant::now();
        serve(Either::Left(near), &ts.users.auth, &ts.home, &ts.messagesd.messages).await.unwrap();
        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        (said, start.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn the_fourth_wrong_password_is_answered_after_five_seconds() {
        let (said, took) = wrong_passwords(4, "b LOGOUT\r\n").await;
        let refused = "a NO LOGIN failed\r\n".repeat(4);
        assert_eq!(
            said,
            format!(
                "* OK N7LEM IMAP4rev1 ready\r\n{refused}\
                 * BYE Server logging out\r\nb OK LOGOUT completed\r\n"
            )
        );
        assert_eq!(took, std::time::Duration::from_secs(5));
    }

    #[tokio::test(start_paused = true)]
    async fn the_tenth_wrong_password_is_answered_and_bye_closes_the_connection() {
        let (said, took) = wrong_passwords(10, "").await;
        let refused = "a NO LOGIN failed\r\n".repeat(10);
        assert_eq!(
            said,
            format!("* OK N7LEM IMAP4rev1 ready\r\n{refused}* BYE Too many failed logins\r\n")
        );
        assert_eq!(took, std::time::Duration::from_secs(105));
    }

    #[tokio::test]
    async fn a_login_while_userd_does_not_answer_is_answered_with_bye_and_the_connection_closes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
        let away = userd_client::Client::at(&nowhere).auth;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let mut client = tokio::net::TcpStream::connect(at).await.unwrap();
        let (near, _) = listener.accept().await.unwrap();
        client.write_all(b"a LOGIN K1ABC hunter2\r\n").await.unwrap();
        let served = serve(Either::Left(near), &away, &ts.home, &ts.messagesd.messages);
        tokio::time::timeout(std::time::Duration::from_secs(10), served)
            .await
            .expect("the server hangs up")
            .unwrap();
        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        assert_eq!(said, "* OK N7LEM IMAP4rev1 ready\r\n* BYE Service not available\r\n");
    }

    #[tokio::test]
    async fn imap_records_read_at_the_connection_time() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_message(&ts);
        let mut conn = connection(&ts).await;
        conn.store(
            "A2".try_into().unwrap(),
            &SequenceSet::from(NonZeroU32::MIN),
            StoreType::Add,
            StoreResponse::Silent,
            &[Flag::Seen],
            false,
        )
        .await;
        assert_eq!(read_at(&ts, id).await, Some(NOW));
    }

    #[tokio::test]
    async fn store_add_seen_reports_seen() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_message(&ts);
        let mut conn = connection(&ts).await;
        store_first(&mut conn, StoreType::Add, &[Flag::Seen]).await;
        assert_eq!(selected_flags(&conn), vec![FlagFetch::Flag(Flag::Seen)]);
        assert_eq!(read_at(&ts, id).await, Some(NOW));
        assert_eq!(reselected_flags(&mut conn).await, vec![FlagFetch::Flag(Flag::Seen)]);
    }

    #[tokio::test]
    async fn store_add_seen_keeps_the_first_read_time() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_message(&ts);
        ts.messagesd.messages.mark_read(id, EARLIER, Requester::Station).await.unwrap();
        let mut conn = connection(&ts).await;
        store_first(&mut conn, StoreType::Add, &[Flag::Seen]).await;
        assert_eq!(selected_flags(&conn), vec![FlagFetch::Flag(Flag::Seen)]);
        assert_eq!(read_at(&ts, id).await, Some(EARLIER));
        assert_eq!(reselected_flags(&mut conn).await, vec![FlagFetch::Flag(Flag::Seen)]);
    }

    #[tokio::test]
    async fn store_remove_seen_marks_unread() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_message(&ts);
        ts.messagesd.messages.mark_read(id, EARLIER, Requester::Station).await.unwrap();
        let mut conn = connection(&ts).await;
        store_first(&mut conn, StoreType::Remove, &[Flag::Seen]).await;
        assert_eq!(selected_flags(&conn), vec![]);
        assert_eq!(read_at(&ts, id).await, None);
        assert_eq!(reselected_flags(&mut conn).await, vec![]);
    }

    #[tokio::test]
    async fn store_replace_without_seen_marks_unread() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_message(&ts);
        ts.messagesd.messages.mark_read(id, EARLIER, Requester::Station).await.unwrap();
        let mut conn = connection(&ts).await;
        store_first(&mut conn, StoreType::Replace, &[Flag::Deleted]).await;
        assert_eq!(selected_flags(&conn), vec![FlagFetch::Flag(Flag::Deleted)]);
        assert_eq!(read_at(&ts, id).await, None);
        assert_eq!(reselected_flags(&mut conn).await, vec![]);
    }

    #[tokio::test]
    async fn store_replace_with_seen_marks_read() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_message(&ts);
        let mut conn = connection(&ts).await;
        store_first(&mut conn, StoreType::Replace, &[Flag::Seen]).await;
        assert_eq!(selected_flags(&conn), vec![FlagFetch::Flag(Flag::Seen)]);
        assert_eq!(read_at(&ts, id).await, Some(NOW));
        assert_eq!(reselected_flags(&mut conn).await, vec![FlagFetch::Flag(Flag::Seen)]);
    }

    async fn sent(conn: &mut Connection<'_>) -> String {
        String::from_utf8(sent_in_octets(conn).await.into()).unwrap()
    }

    async fn sent_in_octets(conn: &mut Connection<'_>) -> BString {
        let mut sent = Vec::new();
        loop {
            match conn.server.next() {
                Ok(Event::CommandReceived { command }) => {
                    conn.mailbox_command(command.tag, command.body).await;
                }
                Ok(_) => {}
                Err(Interrupt::Io(Io::Output(bytes))) => sent.extend(bytes),
                Err(Interrupt::Io(Io::NeedMoreInput)) => return sent.into(),
                Err(Interrupt::Error(e)) => panic!("{e}"),
            }
        }
    }

    async fn answer(conn: &mut Connection<'_>, command: &str) -> String {
        sent(conn).await;
        conn.server.enqueue_input(format!("{command}\r\n").as_bytes());
        sent(conn).await
    }

    async fn answer_in_octets(conn: &mut Connection<'_>, command: &str) -> BString {
        sent(conn).await;
        conn.server.enqueue_input(format!("{command}\r\n").as_bytes());
        sent_in_octets(conn).await
    }

    #[tokio::test]
    async fn select_answers_that_the_mailbox_is_read_write() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_message(&ts);
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 SELECT INBOX").await,
            "* 1 EXISTS\r\n\
             * 0 RECENT\r\n\
             * FLAGS (\\Seen \\Deleted)\r\n\
             * OK [UIDVALIDITY 1] UIDs valid\r\n\
             * OK [UIDNEXT 2] Predicted next UID\r\n\
             * OK [UNSEEN 1] Unseen messages\r\n\
             * OK [PERMANENTFLAGS (\\Seen \\Deleted)] Permanent flags\r\n\
             A2 OK [READ-WRITE] SELECT completed\r\n"
        );
    }

    #[tokio::test]
    async fn a_mailbox_opened_with_examine_cannot_be_changed() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_message(&ts);
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 EXAMINE INBOX").await,
            "* 1 EXISTS\r\n\
             * 0 RECENT\r\n\
             * FLAGS (\\Seen \\Deleted)\r\n\
             * OK [UIDVALIDITY 1] UIDs valid\r\n\
             * OK [UIDNEXT 2] Predicted next UID\r\n\
             * OK [UNSEEN 1] Unseen messages\r\n\
             * OK [PERMANENTFLAGS ()] Permanent flags\r\n\
             A2 OK [READ-ONLY] EXAMINE completed\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A3 STORE 1 +FLAGS (\\Seen \\Deleted)").await,
            "A3 NO Mailbox is read-only\r\n"
        );
        assert_eq!(answer(&mut conn, "A4 EXPUNGE").await, "A4 NO Mailbox is read-only\r\n");
        assert_eq!(answer(&mut conn, "A5 CLOSE").await, "A5 OK CLOSE completed\r\n");
        let header = ts.messagesd.messages.get_header(id, Requester::Station).await.unwrap();
        assert_eq!((header.read_at, header.killed), (None, false));
    }

    fn create_bulletin(ts: &testkit::messagesd::TestStation) -> message::Id {
        create_of_type(ts, message::Type::Bulletin, "WX")
    }

    fn create_of_type(
        ts: &testkit::messagesd::TestStation,
        msg_type: message::Type,
        to: &str,
    ) -> message::Id {
        let new = urf_mail::message::testing::new_message(
            msg_type,
            "N7LEM",
            to,
            "Forecast",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        ts.store.messages.create_message(new, "Sunny").unwrap()
    }

    #[tokio::test]
    async fn list_and_lsub_give_the_mailboxes_that_the_pattern_matches() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_bulletin(&ts);
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 LIST \"\" *").await,
            "* LIST () \"/\" INBOX\r\n\
             * LIST () \"/\" SENT\r\n\
             * LIST (\\Noselect) \"/\" #bbs\r\n\
             * LIST () \"/\" #bbs/WX\r\n\
             A2 OK LIST completed\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A3 LIST \"\" %").await,
            "* LIST () \"/\" INBOX\r\n\
             * LIST () \"/\" SENT\r\n\
             * LIST (\\Noselect) \"/\" #bbs\r\n\
             A3 OK LIST completed\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A4 LIST Se %").await,
            "* LIST () \"/\" SENT\r\nA4 OK LIST completed\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A5 LIST \"\" inbox").await,
            "* LIST () \"/\" INBOX\r\nA5 OK LIST completed\r\n"
        );
        assert_eq!(answer(&mut conn, "A6 LIST \"\" Drafts").await, "A6 OK LIST completed\r\n");
        for command in ["LIST #bbs/ %", "LIST \"\" #bbs/%", "LIST \"\" #bbs/*"] {
            assert_eq!(
                answer(&mut conn, &format!("A6 {command}")).await,
                "* LIST () \"/\" #bbs/WX\r\nA6 OK LIST completed\r\n",
                "{command}"
            );
        }
        assert_eq!(
            answer(&mut conn, "A7 LSUB \"\" *").await,
            "* LSUB () \"/\" INBOX\r\n\
             * LSUB () \"/\" SENT\r\n\
             * LSUB (\\Noselect) \"/\" #bbs\r\n\
             * LSUB () \"/\" #bbs/WX\r\n\
             A7 OK LSUB completed\r\n"
        );
    }

    #[tokio::test]
    async fn a_bulletin_to_the_users_callsign_is_in_the_inbox_and_not_in_a_mailbox_of_its_own() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_message(&ts);
        create_of_type(&ts, message::Type::Bulletin, "W1AW");
        create_message(&ts);
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 LIST \"\" *").await,
            "* LIST () \"/\" INBOX\r\n\
             * LIST () \"/\" SENT\r\n\
             A2 OK LIST completed\r\n"
        );
        let selected = "* 3 EXISTS\r\n\
                        * 0 RECENT\r\n\
                        * FLAGS (\\Seen \\Deleted)\r\n\
                        * OK [UIDVALIDITY 1] UIDs valid\r\n\
                        * OK [UIDNEXT 4] Predicted next UID\r\n\
                        * OK [UNSEEN 1] Unseen messages\r\n\
                        * OK [PERMANENTFLAGS (\\Seen \\Deleted)] Permanent flags\r\n";
        assert_eq!(
            answer(&mut conn, "A3 SELECT INBOX").await,
            format!("{selected}A3 OK [READ-WRITE] SELECT completed\r\n")
        );
        assert_eq!(
            answer(&mut conn, "A4 FETCH 1:* (UID BODY.PEEK[TEXT])").await,
            "* 1 FETCH (UID 1 BODY[TEXT] {4}\r\ntext)\r\n\
             * 2 FETCH (UID 2 BODY[TEXT] {5}\r\nSunny)\r\n\
             * 3 FETCH (UID 3 BODY[TEXT] {4}\r\ntext)\r\n\
             A4 OK FETCH completed\r\n"
        );
    }

    #[tokio::test]
    async fn a_bulletin_in_the_inbox_is_seen_only_in_the_session_that_read_it() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_of_type(&ts, message::Type::Bulletin, "W1AW");
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 STORE 1 +FLAGS (\\Seen)").await,
            "* 1 FETCH (FLAGS (\\Seen))\r\nA2 OK STORE completed\r\n"
        );
        assert_eq!(read_at(&ts, id).await, None);
    }

    #[tokio::test]
    async fn what_a_sender_reads_in_a_bulletin_area_is_not_marked_read() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_bulletin(&ts);
        let id = create(&ts, ("N7LEM", "WX"), "To the forecaster", 1_700_000_000, "text");
        let mut conn = connection_as(&ts, "N7LEM", Login::default()).await;
        answer(&mut conn, "A2 SELECT #bbs/WX").await;
        assert_eq!(
            answer(&mut conn, "A3 STORE 2 +FLAGS (\\Seen)").await,
            "* 2 FETCH (FLAGS (\\Seen))\r\nA3 OK STORE completed\r\n"
        );
        assert_eq!(read_at(&ts, id).await, None);
    }

    #[tokio::test]
    async fn list_with_an_empty_pattern_gives_the_hierarchy_delimiter() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 LIST \"\" \"\"").await,
            "* LIST (\\Noselect) \"/\" \"\"\r\nA2 OK LIST completed\r\n"
        );
    }

    #[tokio::test]
    async fn noop_and_check_tell_of_mail_that_came_and_messages_that_went() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let first = create_message(&ts);
        create_message(&ts);
        let mut conn = connection(&ts).await;
        assert_eq!(answer(&mut conn, "A2 NOOP").await, "A2 OK NOOP completed\r\n");
        answer(&mut conn, "A3 STORE 2 +FLAGS (\\Deleted)").await;
        create_message(&ts);
        assert_eq!(answer(&mut conn, "A4 NOOP").await, "* 3 EXISTS\r\nA4 OK NOOP completed\r\n");
        ts.messagesd.messages.kill_message(first, Requester::Station).await.unwrap();
        assert_eq!(answer(&mut conn, "A5 CHECK").await, "* 1 EXPUNGE\r\nA5 OK CHECK completed\r\n");
        assert_eq!(
            answer(&mut conn, "A6 FETCH 1:* (UID FLAGS)").await,
            "* 1 FETCH (UID 2 FLAGS (\\Deleted))\r\n\
             * 2 FETCH (UID 3 FLAGS ())\r\n\
             A6 OK FETCH completed\r\n"
        );
    }

    #[tokio::test]
    async fn check_and_close_need_a_mailbox_and_noop_does_not() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let mut conn = connection(&ts).await;
        assert_eq!(answer(&mut conn, "A2 CLOSE").await, "A2 OK CLOSE completed\r\n");
        assert_eq!(answer(&mut conn, "A3 CLOSE").await, "A3 BAD No mailbox selected\r\n");
        assert_eq!(answer(&mut conn, "A4 CHECK").await, "A4 BAD No mailbox selected\r\n");
        assert_eq!(answer(&mut conn, "A5 NOOP").await, "A5 OK NOOP completed\r\n");
    }

    #[tokio::test]
    async fn a_select_that_fails_leaves_no_mailbox_selected() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_message(&ts);
        let mut conn = connection(&ts).await;
        assert_eq!(answer(&mut conn, "A2 SELECT Drafts").await, "A2 NO No such mailbox\r\n");
        assert_eq!(answer(&mut conn, "A3 FETCH 1 FLAGS").await, "A3 BAD No mailbox selected\r\n");
    }

    #[tokio::test]
    async fn a_bulletin_area_with_no_message_is_no_mailbox() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_bulletin(&ts);
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 STATUS #bbs/wx (MESSAGES)").await,
            "* STATUS #bbs/wx (MESSAGES 1)\r\nA2 OK STATUS completed\r\n"
        );
        for command in
            ["SELECT #bbs/DX", "EXAMINE #bbs/DX", "STATUS #bbs/DX (MESSAGES)", "SUBSCRIBE #bbs/DX"]
        {
            assert_eq!(
                answer(&mut conn, &format!("A3 {command}")).await,
                "A3 NO No such mailbox\r\n",
                "{command}"
            );
        }
    }

    #[tokio::test]
    async fn what_a_client_asks_that_this_server_does_not_do_is_no() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_message(&ts);
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 RENAME INBOX/SENT INBOX/Old").await,
            "A2 NO Mailboxes cannot be renamed\r\n"
        );
        assert_eq!(answer(&mut conn, "A3 SUBSCRIBE INBOX").await, "A3 OK SUBSCRIBE completed\r\n");
        assert_eq!(answer(&mut conn, "A4 SUBSCRIBE Drafts").await, "A4 NO No such mailbox\r\n");
        assert_eq!(
            answer(&mut conn, "A5 UNSUBSCRIBE INBOX").await,
            "A5 NO Every mailbox is subscribed to\r\n"
        );
    }

    #[tokio::test]
    async fn append_reads_its_message_and_is_no() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let mut conn = connection(&ts).await;
        assert_eq!(answer(&mut conn, "A2 APPEND INBOX {4}").await, "+ ...\r\n");
        assert_eq!(
            answer(&mut conn, "text").await,
            "A2 NO Messages cannot be added to a mailbox\r\n"
        );
    }

    async fn conversation(typed: &[u8]) -> (Result<(), Error>, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let operator = urf::station::testing::who("K1ABC");
        ts.users.auth.set_password(&operator, "hunter2").await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let mut client = tokio::net::TcpStream::connect(at).await.unwrap();
        let (near, _) = listener.accept().await.unwrap();
        let served = serve(Either::Left(near), &ts.users.auth, &ts.home, &ts.messagesd.messages);
        let client = async move {
            client.write_all(typed).await.unwrap();
            let mut said = String::new();
            client.read_to_string(&mut said).await.unwrap();
            said
        };
        tokio::join!(served, client)
    }

    #[tokio::test]
    async fn a_login_with_a_literal_over_64_kib_is_bad_before_the_literal_is_sent() {
        let (served, said) =
            conversation(b"a LOGIN K1ABC {65537}\r\nb LOGIN K1ABC hunter2\r\nc LOGOUT\r\n").await;
        served.unwrap();
        assert_eq!(
            said,
            "* OK N7LEM IMAP4rev1 ready\r\n\
             a BAD A literal has at most 65536 octets\r\n\
             b OK LOGIN completed\r\n\
             * BYE Server logging out\r\n\
             c OK LOGOUT completed\r\n"
        );
    }

    #[tokio::test]
    async fn a_literal_of_64_kib_is_read() {
        let password = "x".repeat(65536);
        let typed = format!("a LOGIN K1ABC {{65536}}\r\n{password}\r\nb LOGOUT\r\n");
        let (served, said) = conversation(typed.as_bytes()).await;
        served.unwrap();
        assert_eq!(
            said,
            "* OK N7LEM IMAP4rev1 ready\r\n\
             + ...\r\n\
             a NO LOGIN failed\r\n\
             * BYE Server logging out\r\n\
             b OK LOGOUT completed\r\n"
        );
    }

    #[tokio::test]
    async fn an_append_over_64_kib_is_bad_and_the_connection_goes_on() {
        let (served, said) = conversation(
            b"a LOGIN K1ABC hunter2\r\nb APPEND INBOX {65537}\r\nc NOOP\r\nd LOGOUT\r\n",
        )
        .await;
        served.unwrap();
        assert_eq!(
            said,
            "* OK N7LEM IMAP4rev1 ready\r\n\
             a OK LOGIN completed\r\n\
             b BAD A literal has at most 65536 octets\r\n\
             c OK NOOP completed\r\n\
             * BYE Server logging out\r\n\
             d OK LOGOUT completed\r\n"
        );
    }

    #[tokio::test]
    async fn a_literal_over_64_kib_sent_without_waiting_is_bad_and_the_connection_goes_on() {
        let password = "x".repeat(65537);
        let typed = format!("a LOGIN K1ABC {{65537+}}\r\n{password}\r\nb NOOP\r\nc LOGOUT\r\n");
        let (served, said) = conversation(typed.as_bytes()).await;
        served.unwrap();
        assert_eq!(
            said,
            "* OK N7LEM IMAP4rev1 ready\r\n\
             a BAD Command is unknown or malformed\r\n\
             b OK NOOP completed\r\n\
             * BYE Server logging out\r\n\
             c OK LOGOUT completed\r\n"
        );
    }

    #[tokio::test]
    async fn a_command_over_128_kib_is_bad_and_no_line_of_its_literal_is_a_command() {
        let message = "x NOOP\r\n".repeat(25_000);
        let typed = format!("a APPEND INBOX {{200000+}}\r\n{message}\r\nb NOOP\r\nc LOGOUT\r\n");
        let (served, said) = conversation(typed.as_bytes()).await;
        served.unwrap();
        assert_eq!(
            said,
            "* OK N7LEM IMAP4rev1 ready\r\n\
             a BAD A command has at most 131072 octets\r\n\
             b OK NOOP completed\r\n\
             * BYE Server logging out\r\n\
             c OK LOGOUT completed\r\n"
        );
    }

    #[tokio::test]
    async fn an_unknown_command_is_bad_and_the_connection_goes_on() {
        let (served, said) = conversation(b"a FOO\r\nb NOOP\r\nc LOGOUT\r\n").await;
        served.unwrap();
        assert_eq!(
            said,
            "* OK N7LEM IMAP4rev1 ready\r\n\
             a BAD Command is unknown or malformed\r\n\
             b OK NOOP completed\r\n\
             * BYE Server logging out\r\n\
             c OK LOGOUT completed\r\n"
        );
    }

    #[tokio::test]
    async fn a_line_without_a_tag_is_answered_with_an_untagged_bad() {
        let (served, said) = conversation(b"NOOP\r\n\r\n+ NOOP\r\na LOGOUT\r\n").await;
        served.unwrap();
        assert_eq!(
            said,
            "* OK N7LEM IMAP4rev1 ready\r\n\
             * BAD Command is unknown or malformed\r\n\
             * BAD Command is unknown or malformed\r\n\
             * BAD Command is unknown or malformed\r\n\
             * BYE Server logging out\r\n\
             a OK LOGOUT completed\r\n"
        );
    }

    #[tokio::test]
    async fn a_line_that_ends_with_a_bare_lf_is_bad_and_the_connection_goes_on() {
        let (served, said) = conversation(b"a NOOP\nb NOOP\r\nc LOGOUT\r\n").await;
        served.unwrap();
        assert_eq!(
            said,
            "* OK N7LEM IMAP4rev1 ready\r\n\
             a BAD A line ends with CR LF\r\n\
             b OK NOOP completed\r\n\
             * BYE Server logging out\r\n\
             c OK LOGOUT completed\r\n"
        );
    }

    #[tokio::test]
    async fn uid_store_answers_with_the_uid() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create(&ts, ("N7LEM", "KZ2X"), "Elsewhere", 1_700_000_000, "text");
        create_message(&ts);
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 UID STORE 1 +FLAGS (\\Seen)").await,
            "* 1 FETCH (FLAGS (\\Seen) UID 1)\r\nA2 OK STORE completed\r\n"
        );
    }

    #[tokio::test]
    async fn an_envelope_has_the_subject_as_the_header_writes_it() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create(&ts, ("N7LEM", "W1AW"), "Übung", 1_700_000_000, "text");
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 FETCH 1 ENVELOPE").await,
            "* 1 FETCH (ENVELOPE (\"Tue, 14 Nov 2023 22:13:20 +0000\" \
             \"=?utf-8?B?w5xidW5n?=\" \
             ((NIL NIL \"n7lem\" \"n7lem\")) \
             ((NIL NIL \"n7lem\" \"n7lem\")) \
             ((NIL NIL \"n7lem\" \"n7lem\")) \
             ((NIL NIL \"w1aw\" \"n7lem\")) \
             NIL NIL NIL \"<1@n7lem>\"))\r\n\
             A2 OK FETCH completed\r\n"
        );
    }

    #[tokio::test]
    async fn an_operator_cannot_delete_a_bulletin_another_sent() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_bulletin(&ts);
        let mut conn = connection(&ts).await;
        answer(&mut conn, "A2 SELECT #bbs/WX").await;
        assert_eq!(
            answer(&mut conn, "A3 STORE 1 +FLAGS (\\Deleted)").await,
            "* 1 FETCH (FLAGS (\\Deleted))\r\nA3 OK STORE completed\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A4 EXPUNGE").await,
            "* 1 FETCH (FLAGS ())\r\n\
             A4 NO Only its sender, its recipient or the sysop may delete a message\r\n"
        );
        assert_eq!(answer(&mut conn, "A5 EXPUNGE").await, "A5 OK EXPUNGE completed\r\n");
        assert!(!killed(&ts, id).await);
    }

    async fn killed(ts: &testkit::messagesd::TestStation, id: message::Id) -> bool {
        ts.messagesd.messages.get_header(id, Requester::Station).await.unwrap().killed
    }

    fn a_bulletin_of_anothers_and_one_of_w1aws(
        ts: &testkit::messagesd::TestStation,
    ) -> (message::Id, message::Id) {
        let theirs = create_bulletin(ts);
        let own = urf_mail::message::testing::new_message(
            message::Type::Bulletin,
            "W1AW",
            "WX",
            "Rain",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        (theirs, ts.store.messages.create_message(own, "Wet").unwrap())
    }

    #[tokio::test]
    async fn an_expunge_deletes_the_users_own_bulletin_and_keeps_anothers() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (theirs, own) = a_bulletin_of_anothers_and_one_of_w1aws(&ts);
        let mut conn = connection(&ts).await;
        answer(&mut conn, "A2 SELECT #bbs/WX").await;
        answer(&mut conn, "A3 STORE 1:2 +FLAGS (\\Deleted)").await;
        assert_eq!(
            answer(&mut conn, "A4 EXPUNGE").await,
            "* 1 FETCH (FLAGS ())\r\n\
             * 2 EXPUNGE\r\n\
             A4 NO Only its sender, its recipient or the sysop may delete a message\r\n"
        );
        assert!(!killed(&ts, theirs).await);
        assert!(killed(&ts, own).await);
    }

    #[tokio::test]
    async fn a_close_deletes_the_users_own_bulletin_and_keeps_anothers() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let (theirs, own) = a_bulletin_of_anothers_and_one_of_w1aws(&ts);
        let mut conn = connection(&ts).await;
        answer(&mut conn, "A2 SELECT #bbs/WX").await;
        answer(&mut conn, "A3 STORE 1:2 +FLAGS (\\Deleted)").await;
        assert_eq!(answer(&mut conn, "A4 CLOSE").await, "A4 OK CLOSE completed\r\n");
        assert!(!killed(&ts, theirs).await);
        assert!(killed(&ts, own).await);
    }

    #[tokio::test]
    async fn a_message_of_anothers_is_not_fetched_by_number() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create(&ts, ("N7LEM", "K1ABC"), "Theirs", 1_700_000_000, "secret");
        let mut conn = connection(&ts).await;
        let theirs = session::MailboxMessage {
            uid: NonZeroU32::MIN,
            header: ts.messagesd.messages.get_header(id, Requester::Station).await.unwrap(),
            deleted: false,
        };
        conn.session.select(message::testing::area("/W1AW"), Access::ReadWrite, vec![theirs]);
        assert_eq!(
            answer(&mut conn, "A2 FETCH 1 BODY[TEXT]").await,
            "A2 NO Some messages could not be read\r\n"
        );
        assert_eq!(read_at(&ts, id).await, None);
    }

    #[tokio::test]
    async fn the_sysop_deletes_a_bulletin_another_sent() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_bulletin(&ts);
        let mut conn = connection_as(&ts, "W1AW", Login { roles: Role::Sysop.into() }).await;
        answer(&mut conn, "A2 SELECT #bbs/WX").await;
        assert_eq!(
            answer(&mut conn, "A3 STORE 1 +FLAGS (\\Deleted)").await,
            "* 1 FETCH (FLAGS (\\Deleted))\r\nA3 OK STORE completed\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A4 EXPUNGE").await,
            "* 1 EXPUNGE\r\nA4 OK EXPUNGE completed\r\n"
        );
        assert!(ts.messagesd.messages.get_header(id, Requester::Station).await.unwrap().killed);
    }

    fn test_header(id: u32, from: &str, to: &str, subject: &str) -> message::Header {
        urf_mail::message::testing::header(
            id,
            message::Type::Personal,
            from,
            to,
            subject,
            jiff::Timestamp::constant(1_700_000_000, 0),
        )
    }

    fn home() -> rfc822::Station {
        rfc822::Station {
            id: "N7LEM".parse().unwrap(),
            charset: urf_mail::charset::Charset::default(),
        }
    }

    fn test_msg(id: u32) -> MailboxMessage {
        MailboxMessage {
            uid: NonZeroU32::new(id).unwrap(),
            header: test_header(id, "N7LEM", "W1AW", "Test subject"),
            deleted: false,
        }
    }

    // ── mailbox_name ─────────────────────────────────────────

    #[test]
    fn mailbox_name_inbox() {
        assert_eq!(mailbox_name(&Mailbox::Inbox), b"INBOX");
    }

    #[test]
    fn mailbox_name_other() {
        let mbox = Mailbox::try_from("INBOX/SENT".to_string()).unwrap();
        assert_eq!(mailbox_name(&mbox), b"INBOX/SENT");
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
        let seq = Sequence::Range(SeqOrUid::Value(NonZeroU32::MIN), SeqOrUid::Asterisk);
        let set = SequenceSet::from(seq);
        assert_eq!(sequence_set_to_ranges(&set, 7), vec![(1, 7)]);
    }

    // ── expand_fetch_items ───────────────────────────────────

    #[test]
    fn expand_fetch_all() {
        let items = expand_fetch_items(&MacroOrMessageDataItemNames::Macro(FetchMacro::All));
        assert_eq!(
            items.unwrap(),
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
        assert_eq!(
            items.unwrap(),
            vec![FetchItem::Flags, FetchItem::InternalDate, FetchItem::Rfc822Size]
        );
    }

    #[test]
    fn expand_fetch_full() {
        let items = expand_fetch_items(&MacroOrMessageDataItemNames::Macro(FetchMacro::Full));
        assert_eq!(
            items.unwrap(),
            vec![
                FetchItem::Flags,
                FetchItem::InternalDate,
                FetchItem::Rfc822Size,
                FetchItem::Envelope,
                FetchItem::Body(BodyItem::Structure),
            ]
        );
    }

    #[test]
    fn expand_fetch_individual_flags() {
        let names = MacroOrMessageDataItemNames::from(vec![MessageDataItemName::Flags]);
        let items = expand_fetch_items(&names);
        assert_eq!(items.unwrap(), vec![FetchItem::Flags]);
    }

    #[test]
    fn expand_fetch_refuses_items_it_does_not_serve() {
        for name in [
            MessageDataItemName::Binary { section: vec![], partial: None, peek: false },
            MessageDataItemName::BinarySize { section: vec![] },
        ] {
            let names = MacroOrMessageDataItemNames::from(vec![MessageDataItemName::Flags, name]);
            assert_eq!(expand_fetch_items(&names), Err(Unsupported));
        }
    }

    // ── current_flags ────────────────────────────────────────

    #[test]
    fn current_flags_unread_undeleted() {
        let msg = test_msg(10);
        let flags = current_flags(&msg);
        assert!(flags.is_empty());
    }

    #[test]
    fn current_flags_read() {
        let mut msg = test_msg(10);
        msg.header.read_at = Some(jiff::Timestamp::UNIX_EPOCH);
        let flags = current_flags(&msg);
        assert_eq!(flags, vec![FlagFetch::Flag(Flag::Seen)]);
    }

    #[test]
    fn current_flags_deleted() {
        let mut msg = test_msg(10);
        msg.deleted = true;
        let flags = current_flags(&msg);
        assert_eq!(flags, vec![FlagFetch::Flag(Flag::Deleted)]);
    }

    #[test]
    fn current_flags_read_and_deleted() {
        let mut msg = test_msg(10);
        msg.header.read_at = Some(jiff::Timestamp::UNIX_EPOCH);
        msg.deleted = true;
        let flags = current_flags(&msg);
        assert_eq!(flags, vec![FlagFetch::Flag(Flag::Seen), FlagFetch::Flag(Flag::Deleted)]);
    }

    // ── string_to_nstring ────────────────────────────────────

    fn quoted(text: &'static str) -> NString<'static> {
        NString(Some(IString::Quoted(imap_next::imap_types::core::Quoted::try_from(text).unwrap())))
    }

    #[test]
    fn nstring_from_ascii() {
        assert_eq!(string_to_nstring("hello"), quoted("hello"));
    }

    #[test]
    fn nstring_from_empty() {
        // Empty string should still produce Some.
        assert_eq!(string_to_nstring(""), quoted(""));
    }

    // ── build_fetch_response ─────────────────────────────────

    #[test]
    fn build_fetch_uid_only() {
        let msg = test_msg(42);
        let items = build_fetch_response(&msg, None, &[FetchItem::Uid], false, &home());
        assert_eq!(items, vec![MessageDataItem::Uid(NonZeroU32::new(42).unwrap())]);
    }

    #[test]
    fn build_fetch_flags() {
        let msg = test_msg(10);
        let items = build_fetch_response(&msg, None, &[FetchItem::Flags], false, &home());
        assert_eq!(items, vec![MessageDataItem::Flags(vec![])]);
    }

    #[test]
    fn build_fetch_internal_date_is_when_the_message_was_made_to_the_second() {
        let dated = |created: &str| {
            let mut msg = test_msg(10);
            msg.header.created = created.parse().unwrap();
            let items =
                build_fetch_response(&msg, None, &[FetchItem::InternalDate], false, &home());
            format!("{items:?}")
        };
        assert_eq!(dated("2026-12-17T01:34:05.678Z"), "[InternalDate(2026-12-17T01:34:05+00:00)]");
        assert_eq!(dated("1970-01-01T00:00:00Z"), "[InternalDate(1970-01-01T00:00:00+00:00)]");
    }

    #[test]
    fn build_fetch_uid_mode_always_includes_uid() {
        let msg = test_msg(42);
        // Request only flags, but uid_mode=true should append UID.
        let items = build_fetch_response(&msg, None, &[FetchItem::Flags], true, &home());
        assert_eq!(
            items,
            vec![
                MessageDataItem::Flags(vec![]),
                MessageDataItem::Uid(NonZeroU32::new(42).unwrap())
            ]
        );
    }

    #[test]
    fn build_fetch_envelope_fields() {
        let msg = test_msg(10);
        let items = build_fetch_response(&msg, None, &[FetchItem::Envelope], false, &home());
        let address = |mailbox| Address {
            name: NString(None),
            adl: NString(None),
            mailbox: quoted(mailbox),
            host: quoted("n7lem"),
        };
        assert_eq!(
            items,
            vec![MessageDataItem::Envelope(Envelope {
                date: quoted("Tue, 14 Nov 2023 22:13:20 +0000"),
                subject: quoted("Test subject"),
                from: vec![address("n7lem")],
                sender: vec![address("n7lem")],
                reply_to: vec![address("n7lem")],
                to: vec![address("w1aw")],
                cc: vec![],
                bcc: vec![],
                in_reply_to: NString(None),
                message_id: quoted("<10@n7lem>"),
            })]
        );
    }

    async fn assert_fetched(items: &str, expected: &str) {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_message(&ts);
        assert_first_fetched(&ts, items, expected).await;
    }

    async fn assert_fetched_with_a_file(
        (name, content_type): (&str, &str),
        items: &str,
        expected: &str,
    ) {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_with_a_file(&ts, name, content_type);
        assert_first_fetched(&ts, items, expected).await;
    }

    async fn assert_first_fetched(
        ts: &testkit::messagesd::TestStation,
        items: &str,
        expected: &str,
    ) {
        let mut conn = connection(ts).await;
        assert_eq!(
            answer(&mut conn, &format!("A2 FETCH 1 {items}")).await,
            format!("* 1 FETCH ({expected})\r\nA2 OK FETCH completed\r\n")
        );
    }

    #[tokio::test]
    async fn fetch_body_with_an_empty_section_is_the_whole_message() {
        assert_fetched(
            "BODY.PEEK[]",
            "BODY[] {123}\r\n\
             From: <n7lem@n7lem>\r\n\
             To: <w1aw@n7lem>\r\n\
             Subject: Clock\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <1@n7lem>\r\n\
             \r\n\
             text",
        )
        .await;
    }

    #[tokio::test]
    async fn fetch_body_header_is_the_header_and_its_blank_line() {
        assert_fetched(
            "BODY.PEEK[HEADER]",
            "BODY[HEADER] {119}\r\n\
             From: <n7lem@n7lem>\r\n\
             To: <w1aw@n7lem>\r\n\
             Subject: Clock\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <1@n7lem>\r\n\
             \r\n",
        )
        .await;
    }

    #[tokio::test]
    async fn the_header_and_the_size_count_the_charset_of_a_body_beyond_ascii() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create(&ts, ("N7LEM", "W1AW"), "Clock", 1_700_000_000, "Grüße");
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 FETCH 1 (RFC822.SIZE BODY.PEEK[HEADER])").await,
            "* 1 FETCH (RFC822.SIZE 219 BODY[HEADER] {212}\r\n\
             From: <n7lem@n7lem>\r\n\
             To: <w1aw@n7lem>\r\n\
             Subject: Clock\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <1@n7lem>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             Content-Transfer-Encoding: 8bit\r\n\
             \r\n)\r\n\
             A2 OK FETCH completed\r\n"
        );
    }

    fn create_in_latin_1(ts: &testkit::messagesd::TestStation) {
        let mut new = urf_mail::message::testing::new_message(
            message::Type::Personal,
            "N7LEM",
            "W1AW",
            "",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        new.from = urf_mail::message::testing::originator(b"M\xDCLLER");
        new.subject = b"Tr\xE8s bien".into();
        new.attachments =
            vec![urf_mail::Attachment::octet_stream(b"\xE9t\xE9.bin".into(), vec![1, 2])];
        ts.store.messages.create_message(new, b"\xC7a va ?").unwrap();
    }

    #[tokio::test]
    async fn text_that_is_not_utf_8_is_sent_as_its_octets_in_the_configured_character_set() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_in_latin_1(&ts);
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 FETCH 1 (ENVELOPE BODY.PEEK[HEADER.FIELDS (SUBJECT)])").await,
            "* 1 FETCH (ENVELOPE (\"Tue, 14 Nov 2023 22:13:20 +0000\" \
             \"=?iso-8859-1?Q?Tr=E8s_bien?=\" \
             ((NIL NIL \"m%DCller\" \"n7lem\")) ((NIL NIL \"m%DCller\" \"n7lem\")) \
             ((NIL NIL \"m%DCller\" \"n7lem\")) ((NIL NIL \"w1aw\" \"n7lem\")) \
             NIL NIL NIL \"<1@n7lem>\") BODY[HEADER.FIELDS (SUBJECT)] {41}\r\n\
             Subject: =?iso-8859-1?Q?Tr=E8s_bien?=\r\n\r\n)\r\n\
             A2 OK FETCH completed\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A3 FETCH 1 BODYSTRUCTURE").await,
            "* 1 FETCH (BODYSTRUCTURE (\
             (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"ISO-8859-1\") NIL NIL \"8BIT\" 7 1)\
             (\"APPLICATION\" \"OCTET-STREAM\" NIL NIL NIL \"BASE64\" 6 NIL \
             (\"ATTACHMENT\" (\"FILENAME*\" \"iso-8859-1''%E9t%E9.bin\"))) \"MIXED\"))\r\n\
             A3 OK FETCH completed\r\n"
        );
        assert_eq!(
            answer_in_octets(&mut conn, "A4 FETCH 1 BODY.PEEK[1]").await,
            b"* 1 FETCH (BODY[1] {7}\r\n\xC7a va ?)\r\nA4 OK FETCH completed\r\n".as_bstr()
        );
    }

    #[tokio::test]
    async fn search_finds_text_in_the_character_set_it_is_shown_in() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_in_latin_1(&ts);
        let encoded = "=?utf-8?B?VHLDqHMgYmllbg==?=";
        create(&ts, ("N7LEM", "W1AW"), encoded, 1_700_000_000, "Ça va ?");
        create(&ts, ("N7LEM", "W1AW"), "Tres bien", 1_700_000_000, "Ca va ?");
        let mut conn = connection(&ts).await;
        for (key, wanted, found) in [
            ("SUBJECT", "TRÈS", " 1 2"),
            ("BODY", "ça", " 1 2"),
            ("TEXT", "très", " 1 2"),
            ("SUBJECT", "\u{fffd}", ""),
        ] {
            let command = format!("A2 SEARCH CHARSET UTF-8 {key} {{{}+}}", wanted.len());
            sent(&mut conn).await;
            conn.server.enqueue_input(format!("{command}\r\n{wanted}\r\n").as_bytes());
            assert_eq!(
                sent(&mut conn).await,
                format!("* SEARCH{found}\r\nA2 OK SEARCH completed\r\n"),
                "{key} {wanted}"
            );
        }
        conn.server.enqueue_input(b"A3 SEARCH BODY {1+}\r\n\xC7\r\n");
        assert_eq!(sent(&mut conn).await, "* SEARCH\r\nA3 OK SEARCH completed\r\n");
    }

    #[tokio::test]
    async fn fetch_body_header_fields_is_the_fields_named_in_any_case() {
        assert_fetched(
            "BODY.PEEK[HEADER.FIELDS (SUBJECT from X-Mailer)]",
            "BODY[HEADER.FIELDS (SUBJECT from X-Mailer)] {39}\r\n\
             From: <n7lem@n7lem>\r\n\
             Subject: Clock\r\n\
             \r\n",
        )
        .await;
    }

    #[tokio::test]
    async fn fetch_body_header_fields_not_is_the_other_fields() {
        assert_fetched(
            "BODY.PEEK[HEADER.FIELDS.NOT (Date Message-ID To)]",
            "BODY[HEADER.FIELDS.NOT (Date Message-ID To)] {39}\r\n\
             From: <n7lem@n7lem>\r\n\
             Subject: Clock\r\n\
             \r\n",
        )
        .await;
    }

    #[tokio::test]
    async fn fetch_body_text_and_part_one_are_the_body() {
        assert_fetched("BODY.PEEK[TEXT]", "BODY[TEXT] {4}\r\ntext").await;
        assert_fetched("BODY.PEEK[1]", "BODY[1] {4}\r\ntext").await;
    }

    #[tokio::test]
    async fn fetch_of_a_part_the_message_does_not_have_is_nil() {
        assert_fetched("BODY.PEEK[2]", "BODY[2] NIL").await;
        assert_fetched("BODY.PEEK[1.HEADER]", "BODY[1.HEADER] NIL").await;
    }

    #[tokio::test]
    async fn fetch_of_a_partial_body_names_the_octet_it_starts_at() {
        assert_fetched("BODY.PEEK[TEXT]<1.2>", "BODY[TEXT]<1> {2}\r\nex").await;
        assert_fetched("BODY.PEEK[TEXT]<2.100>", "BODY[TEXT]<2> {2}\r\nxt").await;
        assert_fetched("BODY.PEEK[TEXT]<9.1>", "BODY[TEXT]<9> {0}\r\n").await;
    }

    #[tokio::test]
    async fn fetch_rfc822_text_is_the_body_under_its_own_name() {
        assert_fetched("RFC822.TEXT", "RFC822.TEXT \"text\" FLAGS (\\Seen)").await;
    }

    #[tokio::test]
    async fn fetch_rfc822_header_is_the_header_and_its_blank_line() {
        assert_fetched(
            "RFC822.HEADER",
            "RFC822.HEADER {119}\r\n\
             From: <n7lem@n7lem>\r\n\
             To: <w1aw@n7lem>\r\n\
             Subject: Clock\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <1@n7lem>\r\n\
             \r\n",
        )
        .await;
    }

    #[tokio::test]
    async fn fetch_rfc822_size_is_the_size_of_the_whole_message() {
        assert_fetched("RFC822.SIZE", "RFC822.SIZE 123").await;
    }

    #[tokio::test]
    async fn fetch_bodystructure_is_the_structure_of_the_message() {
        assert_fetched(
            "BODYSTRUCTURE",
            "BODYSTRUCTURE (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"US-ASCII\") NIL NIL \"7BIT\" 4 1)",
        )
        .await;
    }

    const MAP: (&str, &str) = ("map.bin", "application/octet-stream");

    #[tokio::test]
    async fn fetch_of_a_message_with_an_attachment_is_the_whole_message_with_the_file() {
        assert_fetched_with_a_file(
            MAP,
            "(RFC822.SIZE BODY.PEEK[])",
            "RFC822.SIZE 488 BODY[] {488}\r\n\
             From: <n7lem@n7lem>\r\n\
             To: <w1aw@n7lem>\r\n\
             Subject: Clock\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <1@n7lem>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=\"=_1_n7lem\"\r\n\
             Content-Transfer-Encoding: 7bit\r\n\
             \r\n\
             --=_1_n7lem\r\n\
             Content-Type: text/plain; charset=us-ascii\r\n\
             Content-Transfer-Encoding: 7bit\r\n\
             \r\n\
             text\r\n\
             --=_1_n7lem\r\n\
             Content-Type: application/octet-stream\r\n\
             Content-Disposition: attachment; filename=\"map.bin\"\r\n\
             Content-Transfer-Encoding: base64\r\n\
             \r\n\
             AQI=\r\n\
             \r\n\
             --=_1_n7lem--\r\n",
        )
        .await;
    }

    #[tokio::test]
    async fn fetch_body_text_of_a_message_with_an_attachment_has_both_parts() {
        assert_fetched_with_a_file(
            MAP,
            "BODY.PEEK[TEXT]",
            "BODY[TEXT] {264}\r\n\
             --=_1_n7lem\r\n\
             Content-Type: text/plain; charset=us-ascii\r\n\
             Content-Transfer-Encoding: 7bit\r\n\
             \r\n\
             text\r\n\
             --=_1_n7lem\r\n\
             Content-Type: application/octet-stream\r\n\
             Content-Disposition: attachment; filename=\"map.bin\"\r\n\
             Content-Transfer-Encoding: base64\r\n\
             \r\n\
             AQI=\r\n\
             \r\n\
             --=_1_n7lem--\r\n",
        )
        .await;
    }

    #[tokio::test]
    async fn fetch_of_a_numbered_part_is_the_text_or_the_file_in_base64() {
        assert_fetched_with_a_file(MAP, "BODY.PEEK[1]", "BODY[1] {4}\r\ntext").await;
        assert_fetched_with_a_file(MAP, "BODY.PEEK[2]", "BODY[2] {6}\r\nAQI=\r\n").await;
        assert_fetched_with_a_file(MAP, "BODY.PEEK[3]", "BODY[3] NIL").await;
        assert_fetched_with_a_file(MAP, "BODY.PEEK[2.1]", "BODY[2.1] NIL").await;
    }

    #[tokio::test]
    async fn fetch_of_the_mime_header_of_a_part_is_its_fields_and_a_blank_line() {
        assert_fetched_with_a_file(
            MAP,
            "BODY.PEEK[1.MIME]",
            "BODY[1.MIME] {79}\r\n\
             Content-Type: text/plain; charset=us-ascii\r\n\
             Content-Transfer-Encoding: 7bit\r\n\
             \r\n",
        )
        .await;
        assert_fetched_with_a_file(
            MAP,
            "BODY.PEEK[2.MIME]",
            "BODY[2.MIME] {130}\r\n\
             Content-Type: application/octet-stream\r\n\
             Content-Disposition: attachment; filename=\"map.bin\"\r\n\
             Content-Transfer-Encoding: base64\r\n\
             \r\n",
        )
        .await;
        assert_fetched("BODY.PEEK[1.MIME]", "BODY[1.MIME] NIL").await;
    }

    #[tokio::test]
    async fn fetch_bodystructure_of_a_message_with_an_attachment_has_both_parts() {
        assert_fetched_with_a_file(
            MAP,
            "BODYSTRUCTURE",
            "BODYSTRUCTURE (\
             (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"US-ASCII\") NIL NIL \"7BIT\" 4 1)\
             (\"APPLICATION\" \"OCTET-STREAM\" NIL NIL NIL \"BASE64\" 6 \
             NIL (\"ATTACHMENT\" (\"FILENAME\" \"map.bin\"))) \
             \"MIXED\")",
        )
        .await;
    }

    #[tokio::test]
    async fn fetch_body_of_a_message_with_an_attachment_is_its_structure_without_extensions() {
        assert_fetched_with_a_file(
            MAP,
            "BODY",
            "BODY (\
             (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"US-ASCII\") NIL NIL \"7BIT\" 4 1)\
             (\"APPLICATION\" \"OCTET-STREAM\" NIL NIL NIL \"BASE64\" 6) \
             \"MIXED\")",
        )
        .await;
    }

    #[tokio::test]
    async fn the_structure_of_a_text_file_counts_its_lines_and_has_its_name_as_the_part_does() {
        assert_fetched_with_a_file(
            ("Grüße.txt", "text/plain"),
            "BODYSTRUCTURE",
            "BODYSTRUCTURE (\
             (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"US-ASCII\") NIL NIL \"7BIT\" 4 1)\
             (\"TEXT\" \"PLAIN\" NIL NIL NIL \"BASE64\" 6 1 \
             NIL (\"ATTACHMENT\" (\"FILENAME*\" \"UTF-8''Gr%C3%BC%C3%9Fe.txt\"))) \
             \"MIXED\")",
        )
        .await;
    }

    #[tokio::test]
    async fn search_by_size_counts_the_attachments() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_with_a_file(&ts, "map.bin", "application/octet-stream");
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 SEARCH LARGER 487").await,
            "* SEARCH 1\r\nA2 OK SEARCH completed\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A3 SEARCH LARGER 488").await,
            "* SEARCH\r\nA3 OK SEARCH completed\r\n"
        );
    }

    #[tokio::test]
    async fn a_body_is_sent_and_counted_with_crlf_at_the_end_of_each_line() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create(&ts, ("N7LEM", "W1AW"), "Lines", 1_700_000_000, "one\ntwo\r\n");
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 FETCH 1 (RFC822.SIZE BODY BODY.PEEK[TEXT])").await,
            "* 1 FETCH (RFC822.SIZE 129 \
             BODY (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"US-ASCII\") NIL NIL \"7BIT\" 10 2) \
             BODY[TEXT] {10}\r\none\r\ntwo\r\n)\r\n\
             A2 OK FETCH completed\r\n"
        );
    }

    #[tokio::test]
    async fn a_nul_in_a_body_is_sent_as_a_space() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create(&ts, ("N7LEM", "W1AW"), "Clock", 1_700_000_000, "a\0b");
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 FETCH 1 (RFC822.SIZE BODY.PEEK[])").await,
            "* 1 FETCH (RFC822.SIZE 122 BODY[] {122}\r\n\
             From: <n7lem@n7lem>\r\n\
             To: <w1aw@n7lem>\r\n\
             Subject: Clock\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <1@n7lem>\r\n\
             \r\n\
             a b)\r\n\
             A2 OK FETCH completed\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A3 FETCH 1 (BODY.PEEK[TEXT] RFC822.TEXT)").await,
            "* 1 FETCH (BODY[TEXT] {3}\r\na b RFC822.TEXT {3}\r\na b FLAGS (\\Seen))\r\n\
             A3 OK FETCH completed\r\n"
        );
    }

    #[tokio::test]
    async fn fetching_a_body_without_peek_sets_seen() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_message(&ts);
        let mut conn = connection(&ts).await;
        answer(&mut conn, "A2 FETCH 1 (BODY.PEEK[] RFC822.HEADER RFC822.SIZE BODY BODYSTRUCTURE)")
            .await;
        assert_eq!(read_at(&ts, id).await, None);
        assert_eq!(
            answer(&mut conn, "A3 FETCH 1 (FLAGS BODY[TEXT])").await,
            "* 1 FETCH (FLAGS (\\Seen) BODY[TEXT] {4}\r\ntext)\r\nA3 OK FETCH completed\r\n"
        );
        assert_eq!(read_at(&ts, id).await, Some(NOW));
        assert_eq!(
            answer(&mut conn, "A4 FETCH 1 BODY[TEXT]").await,
            "* 1 FETCH (BODY[TEXT] {4}\r\ntext)\r\nA4 OK FETCH completed\r\n"
        );
    }

    #[tokio::test]
    async fn fetching_a_body_from_a_mailbox_opened_with_examine_leaves_it_unseen() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_message(&ts);
        let mut conn = connection(&ts).await;
        answer(&mut conn, "A2 EXAMINE INBOX").await;
        assert_eq!(
            answer(&mut conn, "A3 FETCH 1 BODY[TEXT]").await,
            "* 1 FETCH (BODY[TEXT] {4}\r\ntext)\r\nA3 OK FETCH completed\r\n"
        );
        assert_eq!(read_at(&ts, id).await, None);
    }

    #[tokio::test]
    async fn a_bulletin_is_seen_only_in_the_session_that_read_it() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_bulletin(&ts);
        let mut conn = connection(&ts).await;
        let selected = "* 1 EXISTS\r\n\
                        * 0 RECENT\r\n\
                        * FLAGS (\\Seen \\Deleted)\r\n\
                        * OK [UIDVALIDITY 1] UIDs valid\r\n\
                        * OK [UIDNEXT 2] Predicted next UID\r\n\
                        * OK [UNSEEN 1] Unseen messages\r\n\
                        * OK [PERMANENTFLAGS (\\Deleted)] Permanent flags\r\n";
        assert_eq!(
            answer(&mut conn, "A2 SELECT #bbs/WX").await,
            format!("{selected}A2 OK [READ-WRITE] SELECT completed\r\n")
        );
        assert_eq!(
            answer(&mut conn, "A3 FETCH 1 BODY[TEXT]").await,
            "* 1 FETCH (BODY[TEXT] {5}\r\nSunny FLAGS (\\Seen))\r\nA3 OK FETCH completed\r\n"
        );
        assert_eq!(read_at(&ts, id).await, None);
    }

    #[tokio::test]
    async fn what_a_sender_does_in_the_sent_mailbox_does_not_mark_the_message_read() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create(&ts, ("K1ABC", "W1AW"), "Another", 1_700_000_000, "other");
        let id = create_message(&ts);
        let mut conn = connection_as(&ts, "N7LEM", Login::default()).await;
        assert_eq!(
            answer(&mut conn, "A2 SELECT INBOX/SENT").await,
            "* 1 EXISTS\r\n\
             * 0 RECENT\r\n\
             * FLAGS (\\Seen \\Deleted)\r\n\
             * OK [UIDVALIDITY 1] UIDs valid\r\n\
             * OK [UIDNEXT 2] Predicted next UID\r\n\
             * OK [PERMANENTFLAGS (\\Deleted)] Permanent flags\r\n\
             A2 OK [READ-WRITE] SELECT completed\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A3 FETCH 1 (UID FLAGS BODY[TEXT])").await,
            "* 1 FETCH (UID 1 FLAGS (\\Seen) BODY[TEXT] {4}\r\ntext)\r\n\
             A3 OK FETCH completed\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A4 STORE 1 -FLAGS (\\Seen)").await,
            "* 1 FETCH (FLAGS ())\r\nA4 OK STORE completed\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A5 STORE 1 +FLAGS (\\Seen)").await,
            "* 1 FETCH (FLAGS (\\Seen))\r\nA5 OK STORE completed\r\n"
        );
        assert_eq!(read_at(&ts, id).await, None);
    }

    #[tokio::test]
    async fn a_sender_does_not_make_a_message_unread_from_the_sent_mailbox() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_message(&ts);
        ts.messagesd.messages.mark_read(id, EARLIER, Requester::Station).await.unwrap();
        let mut conn = connection_as(&ts, "N7LEM", Login::default()).await;
        answer(&mut conn, "A2 SELECT INBOX/SENT").await;
        assert_eq!(
            answer(&mut conn, "A3 STORE 1 -FLAGS (\\Seen)").await,
            "* 1 FETCH (FLAGS ())\r\nA3 OK STORE completed\r\n"
        );
        assert_eq!(read_at(&ts, id).await, Some(EARLIER));
    }

    #[tokio::test]
    async fn a_message_expunged_from_the_sent_mailbox_is_killed() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_message(&ts);
        let mut conn = connection_as(&ts, "N7LEM", Login::default()).await;
        answer(&mut conn, "A2 SELECT INBOX/SENT").await;
        answer(&mut conn, "A3 STORE 1 +FLAGS (\\Deleted)").await;
        assert_eq!(
            answer(&mut conn, "A4 EXPUNGE").await,
            "* 1 EXPUNGE\r\nA4 OK EXPUNGE completed\r\n"
        );
        assert!(ts.messagesd.messages.get_header(id, Requester::Station).await.unwrap().killed);
    }

    #[tokio::test]
    async fn a_fetch_that_could_not_read_a_message_is_no() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        let id = create_message(&ts);
        create_message(&ts);
        ts.store.messages.drop_body_for_tests(id).unwrap();
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 FETCH 1:2 RFC822.SIZE").await,
            "* 2 FETCH (RFC822.SIZE 123)\r\nA2 NO Some messages could not be read\r\n"
        );
    }

    #[tokio::test]
    async fn a_store_whose_seen_flag_is_not_stored_is_no() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_message(&ts);
        create_message(&ts);
        let nowhere = urf::dial::Address::Unix("/nonexistent/messagesd.sock".into());
        let away = messagesd_client::Client::at(&nowhere).messages;
        let mut conn = connection(&ts).await;
        conn.messages = &away;
        assert_eq!(
            answer(&mut conn, "A2 STORE 1:2 +FLAGS.SILENT (\\Seen)").await,
            "A2 NO Some flags could not be stored\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A3 STORE 1 +FLAGS (\\Seen \\Deleted)").await,
            "* 1 FETCH (FLAGS (\\Deleted))\r\nA3 NO Some flags could not be stored\r\n"
        );
    }

    #[tokio::test]
    async fn search_answers_with_the_messages_that_match_every_key() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create(&ts, ("N7LEM", "KZ2X"), "Elsewhere", 1_700_000_000, "text");
        create(&ts, ("N7LEM", "W1AW"), "Clock", 1_700_000_000, "text");
        let seen = create(&ts, ("VK2DOT", "W1AW"), "Übung", 1_700_172_800, "Guten Morgen\nund Tag");
        create(&ts, ("N7LEM", "W1AW"), "Lunch", 1_700_518_400, "At noon");
        ts.messagesd.messages.mark_read(seen, EARLIER, Requester::Station).await.unwrap();
        let mut conn = connection(&ts).await;
        answer(&mut conn, "A2 STORE 3 +FLAGS (\\Deleted)").await;
        for (keys, found) in [
            ("ALL", " 1 2 3"),
            ("SEEN", " 2"),
            ("UNSEEN", " 1 3"),
            ("DELETED", " 3"),
            ("UNSEEN UNDELETED", " 1"),
            ("ANSWERED", ""),
            ("UNANSWERED", " 1 2 3"),
            ("NEW", ""),
            ("OLD", " 1 2 3"),
            ("FROM vk2DOT", " 2"),
            ("TO w1aw", " 1 2 3"),
            ("CC w1aw", ""),
            ("SUBJECT CLOCK", " 1"),
            ("SUBJECT bung", " 2"),
            ("HEADER Message-ID \"<4@\"", " 3"),
            ("HEADER X-Mailer \"\"", ""),
            ("BODY morgen", " 2"),
            ("BODY lunch", ""),
            ("TEXT lunch", " 3"),
            ("BEFORE 16-Nov-2023", " 1"),
            ("ON 16-Nov-2023", " 2"),
            ("SINCE 16-Nov-2023", " 2 3"),
            ("SENTSINCE 20-Nov-2023", " 3"),
            ("SMALLER 126", " 1"),
            ("LARGER 126", " 2"),
            ("NOT SEEN", " 1 3"),
            ("OR SEEN SUBJECT clock", " 1 2"),
            ("(SEEN SUBJECT clock)", ""),
            ("2:*", " 2 3"),
            ("UID 2", " 2"),
        ] {
            assert_eq!(
                answer(&mut conn, &format!("A3 SEARCH {keys}")).await,
                format!("* SEARCH{found}\r\nA3 OK SEARCH completed\r\n"),
                "{keys}"
            );
        }
        assert_eq!(
            answer(&mut conn, "A4 UID SEARCH UNSEEN").await,
            "* SEARCH 1 3\r\nA4 OK SEARCH completed\r\n"
        );
    }

    #[tokio::test]
    async fn search_in_a_charset_the_server_does_not_know_is_no() {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        create_message(&ts);
        let mut conn = connection(&ts).await;
        assert_eq!(
            answer(&mut conn, "A2 SEARCH CHARSET KOI8-R ALL").await,
            "A2 NO [BADCHARSET (US-ASCII UTF-8)] SEARCH charset not supported\r\n"
        );
        assert_eq!(
            answer(&mut conn, "A3 SEARCH CHARSET utf-8 ALL").await,
            "* SEARCH 1\r\nA3 OK SEARCH completed\r\n"
        );
    }

    #[tokio::test]
    async fn fetch_body_without_a_section_is_the_structure_of_the_message() {
        assert_fetched(
            "BODY",
            "BODY (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"US-ASCII\") NIL NIL \"7BIT\" 4 1)",
        )
        .await;
    }

    #[test]
    fn a_folded_header_field_is_kept_or_left_out_whole() {
        let headers = "Subject: one\r\n two\r\nTo: <w1aw@n7lem>\r\n";
        assert_eq!(
            header_fields(headers, |name| name.eq_ignore_ascii_case("subject")),
            "Subject: one\r\n two\r\n\r\n"
        );
        assert_eq!(
            header_fields(headers, |name| !name.eq_ignore_ascii_case("subject")),
            "To: <w1aw@n7lem>\r\n\r\n"
        );
    }

    // ── needs_body ─────────────────────────────────────────

    #[test]
    fn a_body_item_and_the_size_need_the_body() {
        assert!(needs_body(&FetchItem::Body(BodyItem::Structure)));
        assert!(needs_body(&FetchItem::Body(BodyItem::Rfc822)));
        assert!(!needs_body(&FetchItem::Flags));
        assert!(!needs_body(&FetchItem::Uid));
        assert!(!needs_body(&FetchItem::Envelope));
        assert!(!needs_body(&FetchItem::InternalDate));
        assert!(needs_body(&FetchItem::Rfc822Size));
    }
}
