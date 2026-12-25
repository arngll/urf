// SPDX-License-Identifier: ISC

use std::collections::HashSet;

use jiff::{SignedDuration, Timestamp};
use messages_api::v1;
use messages_api::v1::list_headers_request::Which as Headers;
use messages_api::v1::list_request::Which;
use messages_api::v1::mark_request::Mark;
use messages_api::v1::messages_client::MessagesClient;
use messages_api::v1::queue_client::QueueClient;
use messages_api::v1::queue_list_request::Which as Waiting;
use tonic::transport::Channel;
use tonic::{Status, Streaming};
use urf::calls::Calls;
use urf::mail::Delivery;
use urf::store::StoreError;
use urf::types::{message, station};

use crate::delivery::Accepted;
use crate::forward::Rejection;
use crate::wire;

/// The most messages one listing returns to a protocol.
pub const LIST_LIMIT: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Category {
    pub name: message::Recipient,
    pub count: usize,
    pub new: usize,
    pub low: message::Number,
    pub high: message::Number,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceMark {
    Add,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sequence {
    pub area: message::Area,
    pub name: message::sequence::Name,
    pub members: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub total: usize,
    pub entries: Vec<message::Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lifetimes {
    pub personal: Timestamp,
    pub traffic: Timestamp,
    pub bulletin: Timestamp,
    pub bulletin_from: Vec<(String, Timestamp)>,
    pub bulletin_to: Vec<(String, Timestamp)>,
    pub bulletin_at: Vec<(String, Timestamp)>,
    pub future: Timestamp,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traffic {
    pub personal: usize,
    pub bulletins: usize,
    pub traffic: usize,
    pub held: usize,
    pub killed: usize,
}

impl Traffic {
    pub fn total(&self) -> usize {
        self.personal + self.bulletins + self.traffic + self.held + self.killed
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requester {
    User(station::Callsign),
    Sysop(station::Callsign),
    Anonymous,
    Station,
}

impl Requester {
    pub fn logged_in(operator: station::Callsign, sysop: bool) -> Self {
        if sysop { Self::Sysop(operator) } else { Self::User(operator) }
    }

    pub fn callsign(&self) -> Option<&station::Callsign> {
        match self {
            Self::User(operator) | Self::Sysop(operator) => Some(operator),
            Self::Anonymous | Self::Station => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference {
    Id(message::Id),
    Name(message::Name),
}

impl From<message::Id> for Reference {
    fn from(id: message::Id) -> Self {
        Self::Id(id)
    }
}

impl From<message::Name> for Reference {
    fn from(name: message::Name) -> Self {
        Self::Name(name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub requester: Requester,
    pub killed: bool,
}

/// Content of a read message.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageContent {
    pub name: message::Name,
    pub header: message::Header,
    /// The message body text.
    pub body: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    Message(Box<MessageContent>),
    NotFound,
    NotYours,
}

#[derive(Debug, Clone)]
pub enum Attached {
    Data { descriptor: message::Attachment, bytes: Vec<u8> },
    NotFound,
    NotYours,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holding {
    Held,
    AlreadyHeld,
    Released,
    NotHeld,
    NotFound,
    NotYours,
}

/// Result of a kill operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillResult {
    /// Message was successfully killed.
    Killed,
    NotFound,
    NotYours,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnkillResult {
    Unkilled,
    NotFound,
    NotYours,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliverResult {
    Delivered,
    NotFound,
    NotYours,
    NotTraffic,
}

#[derive(Clone)]
pub struct Handle {
    calls: Calls,
}

impl Handle {
    pub(crate) fn new(calls: Calls) -> Self {
        Self { calls }
    }

    fn messages<T, F>(
        &self,
        call: impl FnOnce(MessagesClient<Channel>) -> F,
    ) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: Future<Output = Result<tonic::Response<T>, Status>> + Send + 'static,
    {
        let client =
            MessagesClient::new(self.calls.channel()).max_decoding_message_size(usize::MAX);
        self.calls
            .run(call(client))
            .map_err(|error| wire::failed(&error))
            .map(tonic::Response::into_inner)
    }

    fn queue<T, F>(&self, call: impl FnOnce(QueueClient<Channel>) -> F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: Future<Output = Result<tonic::Response<T>, Status>> + Send + 'static,
    {
        let client = QueueClient::new(self.calls.channel()).max_decoding_message_size(usize::MAX);
        self.calls
            .run(call(client))
            .map_err(|error| wire::failed(&error))
            .map(tonic::Response::into_inner)
    }

    pub fn create_message(&self, new: message::New, body: &str) -> Result<message::Id, StoreError> {
        self.create_message_with_attachments(new, body, &[])
    }

    pub fn create_message_with_attachments(
        &self,
        new: message::New,
        body: &str,
        attachment_data: &[Vec<u8>],
    ) -> Result<message::Id, StoreError> {
        wire::within_largest(body, attachment_data)?;
        let request = wire::create(new, body, attachment_data);
        let reply = self.messages(|mut client| async move { client.create(request).await })?;
        Ok(message::Id(reply.id))
    }

    pub fn submit(&self, delivery: Delivery) -> Result<Accepted, Rejection> {
        wire::forward::within_largest(&delivery)?;
        let request = v1::SubmitRequest { delivery: Some(wire::forward::delivery(delivery)) };
        let reply = self.messages(|mut client| async move { client.submit(request).await })?;
        wire::replied(wire::forward::read_verdict(reply.verdict))?
    }

    fn mark(&self, which: &Reference, mark: Mark, requester: Requester) -> Result<(), StoreError> {
        let request = v1::MarkRequest {
            message: Some(wire::reference(which)),
            mark: Some(mark),
            requester: Some(wire::requester(requester)),
        };
        self.messages(|mut client| async move { client.mark(request).await }).map(drop)
    }

    pub fn kill_message(
        &self,
        which: impl Into<Reference>,
        requester: Requester,
    ) -> Result<KillResult, StoreError> {
        match self.mark(&which.into(), Mark::Killed(true), requester) {
            Ok(()) => Ok(KillResult::Killed),
            Err(StoreError::NotFound(_) | StoreError::NoneAt(_)) => Ok(KillResult::NotFound),
            Err(StoreError::NotYours(_)) => Ok(KillResult::NotYours),
            Err(e) => Err(e),
        }
    }

    pub fn unkill_message(
        &self,
        which: impl Into<Reference>,
        requester: Requester,
    ) -> Result<UnkillResult, StoreError> {
        match self.mark(&which.into(), Mark::Killed(false), requester) {
            Ok(()) => Ok(UnkillResult::Unkilled),
            Err(StoreError::NotFound(_) | StoreError::NoneAt(_)) => Ok(UnkillResult::NotFound),
            Err(StoreError::NotYours(_)) => Ok(UnkillResult::NotYours),
            Err(e) => Err(e),
        }
    }

    pub fn hold_message(
        &self,
        which: impl Into<Reference>,
        requester: Requester,
    ) -> Result<Holding, StoreError> {
        match self.mark(&which.into(), Mark::Held(true), requester) {
            Ok(()) => Ok(Holding::Held),
            Err(StoreError::WrongState(_)) => Ok(Holding::AlreadyHeld),
            Err(StoreError::NotFound(_) | StoreError::NoneAt(_)) => Ok(Holding::NotFound),
            Err(StoreError::NotYours(_)) => Ok(Holding::NotYours),
            Err(e) => Err(e),
        }
    }

    pub fn unhold_message(
        &self,
        which: impl Into<Reference>,
        requester: Requester,
    ) -> Result<Holding, StoreError> {
        match self.mark(&which.into(), Mark::Held(false), requester) {
            Ok(()) => Ok(Holding::Released),
            Err(StoreError::WrongState(_)) => Ok(Holding::NotHeld),
            Err(StoreError::NotFound(_) | StoreError::NoneAt(_)) => Ok(Holding::NotFound),
            Err(StoreError::NotYours(_)) => Ok(Holding::NotYours),
            Err(e) => Err(e),
        }
    }

    pub fn mark_delivered(
        &self,
        which: impl Into<Reference>,
        requester: Requester,
    ) -> Result<DeliverResult, StoreError> {
        match self.mark(&which.into(), Mark::Delivered(v1::Delivered {}), requester) {
            Ok(()) => Ok(DeliverResult::Delivered),
            Err(StoreError::WrongState(_)) => Ok(DeliverResult::NotTraffic),
            Err(StoreError::NotFound(_) | StoreError::NoneAt(_)) => Ok(DeliverResult::NotFound),
            Err(StoreError::NotYours(_)) => Ok(DeliverResult::NotYours),
            Err(e) => Err(e),
        }
    }

    pub fn mark_read(
        &self,
        which: impl Into<Reference>,
        at: Timestamp,
        requester: Requester,
    ) -> Result<(), StoreError> {
        let mark = Mark::Read(v1::ReadMark { at: Some(wire::timestamp(at)) });
        self.mark(&which.into(), mark, requester)
    }

    pub fn mark_shown(
        &self,
        name: &message::Name,
        at: Timestamp,
        requester: Requester,
    ) -> Result<(), StoreError> {
        match self.mark_read(name.clone(), at, requester) {
            Ok(()) | Err(StoreError::NotYours(_) | StoreError::WrongState(_)) => {
                self.mark_seen(name, requester)
            }
            Err(e) => Err(e),
        }
    }

    pub fn mark_sent(&self, id: message::Id, sender: &station::Callsign) -> Result<(), StoreError> {
        let own = message::Area::of_user(sender);
        for place in self.places(id)?.iter().filter(|place| place.area != own) {
            self.mark_seen(place, Requester::User(*sender))?;
        }
        Ok(())
    }

    fn mark_seen(&self, name: &message::Name, requester: Requester) -> Result<(), StoreError> {
        let which = message::Selection::Numbered(vec![name.clone().into()]);
        let scope = Scope { requester, killed: false };
        self.mark_sequence(&message::sequence::Name::seen(), &which, SequenceMark::Add, &scope)
            .map(drop)
    }

    pub fn mark_unread(
        &self,
        which: impl Into<Reference>,
        requester: Requester,
    ) -> Result<(), StoreError> {
        self.mark(&which.into(), Mark::Read(v1::ReadMark { at: None }), requester)
    }

    pub fn kill_by_ids(&self, ids: &[message::Id], requester: Requester) -> Result<(), StoreError> {
        let request = v1::KillEachRequest {
            ids: wire::ids(ids),
            requester: Some(wire::requester(requester)),
        };
        self.messages(|mut client| async move { client.kill_each(request).await }).map(drop)
    }

    pub fn run_housekeeping(
        &self,
        bid_max_age: SignedDuration,
        now: Timestamp,
    ) -> Result<(Vec<message::Id>, usize), StoreError> {
        let request = v1::PurgeRequest {
            now: Some(wire::timestamp(now)),
            bid_age: Some(wire::age(bid_max_age)),
        };
        let reply = self.messages(|mut client| async move { client.purge(request).await })?;
        let expired = wire::replied(wire::read_count("bids_expired", reply.bids_expired))?;
        Ok((wire::read_ids(reply.purged), expired))
    }

    pub fn get_header(
        &self,
        id: message::Id,
        requester: Requester,
    ) -> Result<Option<message::Header>, StoreError> {
        let request =
            v1::GetHeaderRequest { id: id.0, requester: Some(wire::requester(requester)) };
        let reply = self.messages(|mut client| async move { client.get_header(request).await })?;
        wire::replied(reply.header.map(wire::read_header).transpose())
    }

    pub fn get_named(
        &self,
        name: &message::Name,
        requester: Requester,
    ) -> Result<Option<message::Header>, StoreError> {
        let request = v1::FindHeaderRequest {
            area: name.area.to_string(),
            number: name.number.get(),
            requester: Some(wire::requester(requester)),
        };
        let reply = self.messages(|mut client| async move { client.find_header(request).await })?;
        wire::replied(reply.header.map(wire::read_header).transpose())
    }

    pub fn places(&self, id: message::Id) -> Result<Vec<message::Name>, StoreError> {
        let request = v1::ListPlacesRequest { id: id.0 };
        let reply = self.messages(|mut client| async move { client.list_places(request).await })?;
        wire::replied(reply.places.iter().map(wire::read_place).collect())
    }

    pub fn numbered(
        &self,
        numbers: &message::Numbered,
        requester: Requester,
    ) -> Result<Vec<message::Name>, StoreError> {
        let request = v1::FindPlacesRequest {
            numbers: Some(wire::numbers(numbers)),
            requester: Some(wire::requester(requester)),
        };
        let reply = self.messages(|mut client| async move { client.find_places(request).await })?;
        wire::replied(reply.places.iter().map(wire::read_place).collect())
    }

    pub fn read_body(
        &self,
        which: impl Into<Reference>,
        requester: Requester,
    ) -> Result<String, StoreError> {
        let request = v1::ReadBodyRequest {
            message: Some(wire::reference(&which.into())),
            requester: Some(wire::requester(requester)),
        };
        let reply = self.messages(|mut client| async move { client.read_body(request).await })?;
        Ok(reply.body)
    }

    pub fn read_attachment(
        &self,
        which: impl Into<Reference>,
        index: usize,
        requester: Requester,
    ) -> Result<Vec<u8>, StoreError> {
        let request = v1::ReadAttachmentRequest {
            message: Some(wire::reference(&which.into())),
            index: u32::try_from(index).unwrap_or(u32::MAX),
            requester: Some(wire::requester(requester)),
        };
        let reply =
            self.messages(|mut client| async move { client.read_attachment(request).await })?;
        Ok(reply.data)
    }

    pub fn read(&self, name: &message::Name, requester: Requester) -> Result<Read, StoreError> {
        let header = match self.get_named(name, requester) {
            Ok(Some(header)) => header,
            Ok(None) => return Ok(Read::NotFound),
            Err(StoreError::NotYours(_)) => return Ok(Read::NotYours),
            Err(e) => return Err(e),
        };
        let body = self.read_body(header.id, requester)?;
        Ok(Read::Message(Box::new(MessageContent { name: name.clone(), header, body })))
    }

    pub fn attachment(
        &self,
        name: &message::Name,
        index: usize,
        requester: Requester,
    ) -> Result<Attached, StoreError> {
        let header = match self.get_named(name, requester) {
            Ok(Some(header)) => header,
            Ok(None) => return Ok(Attached::NotFound),
            Err(StoreError::NotYours(_)) => return Ok(Attached::NotYours),
            Err(e) => return Err(e),
        };
        let Some(descriptor) = header.attachments.get(index).cloned() else {
            return Ok(Attached::NotFound);
        };
        let bytes = self.read_attachment(header.id, index, requester)?;
        Ok(Attached::Data { descriptor, bytes })
    }

    fn listed<T, F>(
        &self,
        call: impl FnOnce(MessagesClient<Channel>) -> F,
    ) -> Result<Vec<T>, StoreError>
    where
        T: Send + 'static,
        F: Future<Output = Result<tonic::Response<Streaming<T>>, Status>> + Send + 'static,
    {
        let asked = call(MessagesClient::new(self.calls.channel()));
        let listed = self.calls.run(async move {
            let mut listing = asked.await?.into_inner();
            let mut listed = Vec::new();
            while let Some(message) = listing.message().await? {
                listed.push(message);
            }
            Ok(listed)
        });
        listed.map_err(|error| wire::failed(&error))
    }

    fn list(&self, which: Which) -> Result<Vec<message::Entry>, StoreError> {
        let request = v1::ListRequest { which: Some(which) };
        let listed = self.listed(|mut client| async move { client.list(request).await })?;
        wire::replied(listed.into_iter().map(wire::read_entry).collect())
    }

    fn headers(&self, which: Headers) -> Result<Vec<message::Header>, StoreError> {
        let request = v1::ListHeadersRequest { which: Some(which) };
        let listed = self.listed(|mut client| async move { client.list_headers(request).await })?;
        wire::replied(listed.into_iter().map(wire::read_header).collect())
    }

    pub fn list_for_user(
        &self,
        operator: &station::Callsign,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Entry>, StoreError> {
        self.list(Which::PersonalTo(v1::PersonalTo {
            callsign: operator.to_string(),
            after: since_id.0,
            limit: wire::count(limit),
        }))
    }

    pub fn list_bulletins(
        &self,
        category: &str,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Entry>, StoreError> {
        self.list(Which::BulletinsTo(v1::BulletinsTo {
            category: category.to_owned(),
            after: since_id.0,
            limit: wire::count(limit),
        }))
    }

    pub fn list_sent(
        &self,
        sender: &station::Callsign,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Entry>, StoreError> {
        self.list(Which::SentBy(v1::SentBy {
            callsign: sender.to_string(),
            after: since_id.0,
            limit: wire::count(limit),
        }))
    }

    pub fn bulletins_since(&self, id: message::Id) -> Result<Vec<message::Header>, StoreError> {
        self.headers(Headers::BulletinsAfter(v1::BulletinsAfter { id: id.0 }))
    }

    pub fn bulletins_created_since(
        &self,
        since: Timestamp,
    ) -> Result<Vec<message::Header>, StoreError> {
        let created = Some(wire::timestamp(since));
        self.headers(Headers::BulletinsSince(v1::BulletinsSince { created }))
    }

    pub fn expired(&self, lifetimes: &Lifetimes) -> Result<Vec<message::Entry>, StoreError> {
        self.list(Which::Expired(wire::lifetimes(lifetimes)))
    }

    pub fn select(
        &self,
        which: &message::Selection,
        scope: &Scope,
    ) -> Result<Vec<message::Entry>, StoreError> {
        self.list(Which::Selected(wire::selected(which, scope)))
    }

    pub fn mark_sequence(
        &self,
        name: &message::sequence::Name,
        which: &message::Selection,
        mark: SequenceMark,
        scope: &Scope,
    ) -> Result<usize, StoreError> {
        let request = v1::MarkSequenceRequest {
            selected: Some(wire::selected(which, scope)),
            name: name.to_string(),
            mark: wire::sequence_mark(mark).into(),
        };
        let reply =
            self.messages(|mut client| async move { client.mark_sequence(request).await })?;
        wire::replied(wire::read_count("changed", reply.changed))
    }

    pub fn sequences(&self, operator: &station::Callsign) -> Result<Vec<Sequence>, StoreError> {
        let request = v1::ListSequencesRequest { operator: operator.to_string() };
        let reply =
            self.messages(|mut client| async move { client.list_sequences(request).await })?;
        wire::replied(reply.sequences.iter().map(wire::read_sequence).collect())
    }

    pub fn all_headers(&self) -> Result<Vec<message::Header>, StoreError> {
        self.headers(Headers::Everything(v1::Everything {}))
    }

    pub fn search(&self, text: &str, skip: usize, take: usize) -> Result<Found, StoreError> {
        let request = v1::SearchRequest {
            text: text.to_owned(),
            skip: wire::count(skip),
            take: wire::count(take),
        };
        let reply = self.messages(|mut client| async move { client.search(request).await })?;
        let entries = reply.entries.into_iter().map(wire::read_entry).collect();
        Ok(Found {
            total: wire::replied(wire::read_count("total", reply.total))?,
            entries: wire::replied(entries)?,
        })
    }

    pub fn count_new_for(&self, call: &station::Callsign) -> Result<usize, StoreError> {
        let request = v1::CountUnreadRequest { callsign: call.to_string() };
        let reply =
            self.messages(|mut client| async move { client.count_unread(request).await })?;
        wire::replied(wire::read_count("count", reply.count))
    }

    pub fn who_has_unread(&self) -> Result<Vec<message::Recipient>, StoreError> {
        let request = v1::ListUnreadRecipientsRequest {};
        let reply = self
            .messages(|mut client| async move { client.list_unread_recipients(request).await })?;
        Ok(reply.recipients.into_iter().map(message::Recipient::from).collect())
    }

    pub fn categories(
        &self,
        operator: Option<&station::Callsign>,
    ) -> Result<Vec<Category>, StoreError> {
        let request = v1::ListCategoriesRequest { operator: operator.map(ToString::to_string) };
        let reply =
            self.messages(|mut client| async move { client.list_categories(request).await })?;
        wire::replied(reply.categories.into_iter().map(wire::read_category).collect())
    }

    pub fn traffic(&self) -> Result<Traffic, StoreError> {
        let request = v1::CountTrafficRequest {};
        let reply =
            self.messages(|mut client| async move { client.count_traffic(request).await })?;
        wire::replied(wire::read_traffic(&reply))
    }

    pub fn message_count(&self) -> Result<usize, StoreError> {
        let traffic = self.traffic()?;
        Ok(traffic.total() - traffic.killed)
    }

    pub fn has_bid(&self, bid: &message::Bid) -> Result<bool, StoreError> {
        let request = v1::KnowsBidRequest { bid: bid.to_string() };
        let reply = self.messages(|mut client| async move { client.knows_bid(request).await })?;
        Ok(reply.known)
    }

    pub fn next_id(&self) -> Result<message::Id, StoreError> {
        let request = v1::GetNextIdRequest {};
        let reply = self.messages(|mut client| async move { client.get_next_id(request).await })?;
        Ok(message::Id(reply.id))
    }

    pub fn set_next_id(&self, id: message::Id) -> Result<(), StoreError> {
        let request = v1::SetNextIdRequest { id: id.0 };
        self.messages(|mut client| async move { client.set_next_id(request).await }).map(drop)
    }

    fn waiting(&self, which: Waiting) -> Result<Vec<message::Id>, StoreError> {
        let request = v1::QueueListRequest { which: Some(which) };
        let reply = self.queue(|mut client| async move { client.list(request).await })?;
        Ok(wire::read_ids(reply.ids))
    }

    pub fn queued(&self) -> Result<HashSet<message::Id>, StoreError> {
        Ok(self.waiting(Waiting::Queued(v1::Queued {}))?.into_iter().collect())
    }

    pub fn unrouted(&self) -> Result<Vec<message::Id>, StoreError> {
        self.waiting(Waiting::Unrouted(v1::Unrouted {}))
    }

    pub fn pending_for_remote(&self, remote: &station::Id) -> Result<Vec<message::Id>, StoreError> {
        self.waiting(Waiting::PendingFor(remote.to_string()))
    }

    pub fn unforwarded_email(
        &self,
        relay: Option<&message::At>,
    ) -> Result<Vec<message::Id>, StoreError> {
        let relay = relay.map(ToString::to_string);
        self.waiting(Waiting::UnforwardedEmail(v1::UnforwardedEmail { relay }))
    }

    fn enqueue(
        &self,
        id: message::Id,
        partners: &[station::Id],
        now: Timestamp,
        routed: bool,
    ) -> Result<(), StoreError> {
        let request = v1::EnqueueRequest {
            id: id.0,
            partners: partners.iter().map(ToString::to_string).collect(),
            now: Some(wire::timestamp(now)),
            routed,
        };
        self.queue(|mut client| async move { client.enqueue(request).await }).map(drop)
    }

    pub fn enqueue_for_remotes(
        &self,
        id: message::Id,
        remotes: &[station::Id],
        now: Timestamp,
    ) -> Result<(), StoreError> {
        self.enqueue(id, remotes, now, false)
    }

    pub fn enqueue_and_mark_routed(
        &self,
        id: message::Id,
        remotes: &[station::Id],
        now: Timestamp,
    ) -> Result<(), StoreError> {
        self.enqueue(id, remotes, now, true)
    }

    pub fn unroute_unsent(&self) -> Result<Vec<message::Id>, StoreError> {
        let request = v1::UnrouteUnsentRequest {};
        let reply = self.queue(|mut client| async move { client.unroute_unsent(request).await })?;
        Ok(wire::read_ids(reply.ids))
    }
}
