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

#[derive(Debug, Clone)]
pub struct Scope {
    pub operator: station::Callsign,
    pub sysop: bool,
    pub now: Timestamp,
    pub killed: bool,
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

    fn mark(&self, id: message::Id, mark: Mark) -> Result<(), StoreError> {
        let request = v1::MarkRequest { id: id.0, mark: Some(mark) };
        self.messages(|mut client| async move { client.mark(request).await }).map(drop)
    }

    pub fn kill_message(&self, id: message::Id) -> Result<(), StoreError> {
        self.mark(id, Mark::Killed(true))
    }

    pub fn unkill_message(&self, id: message::Id) -> Result<(), StoreError> {
        self.mark(id, Mark::Killed(false))
    }

    pub fn hold_message(&self, id: message::Id) -> Result<(), StoreError> {
        self.mark(id, Mark::Held(true))
    }

    pub fn unhold_message(&self, id: message::Id) -> Result<(), StoreError> {
        self.mark(id, Mark::Held(false))
    }

    pub fn mark_read(&self, id: message::Id, now: Timestamp) -> Result<(), StoreError> {
        self.mark(id, Mark::Read(v1::ReadMark { at: Some(wire::timestamp(now)) }))
    }

    pub fn mark_unread(&self, id: message::Id) -> Result<(), StoreError> {
        self.mark(id, Mark::Read(v1::ReadMark { at: None }))
    }

    pub fn mark_delivered(&self, id: message::Id) -> Result<(), StoreError> {
        self.mark(id, Mark::Delivered(v1::Delivered {}))
    }

    pub fn kill_by_ids(&self, ids: &[message::Id]) -> Result<(), StoreError> {
        let request = v1::KillEachRequest { ids: wire::ids(ids) };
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

    pub fn get_header(&self, id: message::Id) -> Result<Option<message::Header>, StoreError> {
        let request = v1::GetHeaderRequest { id: id.0 };
        let reply = self.messages(|mut client| async move { client.get_header(request).await })?;
        wire::replied(reply.header.map(wire::read_header).transpose())
    }

    pub fn get_named(&self, name: &message::Name) -> Result<Option<message::Header>, StoreError> {
        let request =
            v1::FindHeaderRequest { area: name.area.to_string(), number: name.number.get() };
        let reply = self.messages(|mut client| async move { client.find_header(request).await })?;
        wire::replied(reply.header.map(wire::read_header).transpose())
    }

    pub fn places(&self, id: message::Id) -> Result<Vec<message::Name>, StoreError> {
        let request = v1::ListPlacesRequest { id: id.0 };
        let reply = self.messages(|mut client| async move { client.list_places(request).await })?;
        wire::replied(reply.places.iter().map(wire::read_place).collect())
    }

    pub fn read_body(&self, id: message::Id) -> Result<String, StoreError> {
        let request = v1::ReadBodyRequest { id: id.0 };
        let reply = self.messages(|mut client| async move { client.read_body(request).await })?;
        Ok(reply.body)
    }

    pub fn read_attachment(&self, id: message::Id, index: usize) -> Result<Vec<u8>, StoreError> {
        let index = u32::try_from(index).map_err(|_| StoreError::NoAttachment { id, index })?;
        let request = v1::ReadAttachmentRequest { id: id.0, index };
        let reply =
            self.messages(|mut client| async move { client.read_attachment(request).await })?;
        Ok(reply.data)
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
