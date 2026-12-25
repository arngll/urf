// SPDX-License-Identifier: ISC

use std::pin::Pin;

use jiff::Timestamp;
use messages_api::v1;
use messages_api::v1::list_headers_request::Which as Headers;
use messages_api::v1::list_request::Which;
use messages_api::v1::mark_request::Mark;
use messagesd_client::message::{Lifetimes, Scope};
use messagesd_client::wire;
use tokio_stream::Stream;
use tonic::{Request, Response, Status};
use urf::store::StoreError;
use urf::types::message::{self, Entry, Header, Selection};
use urf::types::station;
use urf::wire::{Malformed, moment};

use super::{asked, well_formed};
use crate::store::message::Handle;

pub(super) struct Messages {
    pub(super) store: Handle,
    pub(super) taking: super::Taking,
}

enum Listing {
    PersonalTo { callsign: station::Callsign, after: message::Id, limit: usize },
    BulletinsTo { category: String, after: message::Id, limit: usize },
    SentBy { callsign: station::Callsign, after: message::Id, limit: usize },
    Expired(Lifetimes),
    Selected(Selection, Scope),
}

impl Listing {
    fn read(which: Option<Which>) -> Result<Self, Malformed> {
        Ok(match which.ok_or_else(|| Malformed::absent("which"))? {
            Which::PersonalTo(v1::PersonalTo { callsign, after, limit }) => Self::PersonalTo {
                callsign: wire::read_callsign("personal_to.callsign", &callsign)?,
                after: message::Id(after),
                limit: wire::read_count("personal_to.limit", limit)?,
            },
            Which::BulletinsTo(v1::BulletinsTo { category, after, limit }) => Self::BulletinsTo {
                category,
                after: message::Id(after),
                limit: wire::read_count("bulletins_to.limit", limit)?,
            },
            Which::SentBy(v1::SentBy { callsign, after, limit }) => Self::SentBy {
                callsign: wire::read_callsign("sent_by.callsign", &callsign)?,
                after: message::Id(after),
                limit: wire::read_count("sent_by.limit", limit)?,
            },
            Which::Expired(lifetimes) => {
                Self::Expired(wire::read_lifetimes(lifetimes).map_err(|e| e.within("expired"))?)
            }
            Which::Selected(selected) => {
                let (which, scope) =
                    wire::read_selected(selected).map_err(|e| e.within("selected"))?;
                Self::Selected(which, scope)
            }
        })
    }

    fn list(&self, store: &Handle) -> Result<Vec<Entry>, StoreError> {
        match self {
            Self::PersonalTo { callsign, after, limit } => {
                store.list_for_user(callsign, *after, *limit)
            }
            Self::BulletinsTo { category, after, limit } => {
                store.list_bulletins(category, *after, *limit)
            }
            Self::SentBy { callsign, after, limit } => store.list_sent(callsign, *after, *limit),
            Self::Expired(lifetimes) => store.expired(lifetimes),
            Self::Selected(which, scope) => store.select(which, scope),
        }
    }
}

enum HeaderListing {
    BulletinsAfter(message::Id),
    BulletinsSince(Timestamp),
    Everything,
}

impl HeaderListing {
    fn read(which: Option<Headers>) -> Result<Self, Malformed> {
        Ok(match which.ok_or_else(|| Malformed::absent("which"))? {
            Headers::BulletinsAfter(v1::BulletinsAfter { id }) => {
                Self::BulletinsAfter(message::Id(id))
            }
            Headers::BulletinsSince(v1::BulletinsSince { created }) => {
                Self::BulletinsSince(moment("bulletins_since.created", created)?)
            }
            Headers::Everything(v1::Everything {}) => Self::Everything,
        })
    }

    fn list(&self, store: &Handle) -> Result<Vec<Header>, StoreError> {
        match self {
            Self::BulletinsAfter(id) => store.bulletins_since(*id),
            Self::BulletinsSince(created) => store.bulletins_created_since(*created),
            Self::Everything => store.all_headers(),
        }
    }
}

enum Marking {
    Kill,
    Unkill,
    Hold,
    Release,
    Read(Timestamp),
    Unread,
    Deliver,
}

impl Marking {
    fn read(mark: Option<Mark>) -> Result<Self, Malformed> {
        Ok(match mark.ok_or_else(|| Malformed::absent("mark"))? {
            Mark::Killed(true) => Self::Kill,
            Mark::Killed(false) => Self::Unkill,
            Mark::Held(true) => Self::Hold,
            Mark::Held(false) => Self::Release,
            Mark::Read(v1::ReadMark { at: None }) => Self::Unread,
            Mark::Read(v1::ReadMark { at }) => Self::Read(moment("read.at", at)?),
            Mark::Delivered(v1::Delivered {}) => Self::Deliver,
        })
    }

    fn mark(&self, store: &Handle, id: message::Id) -> Result<(), StoreError> {
        match self {
            Self::Kill => store.kill_message(id),
            Self::Unkill => store.unkill_message(id),
            Self::Hold => store.hold_message(id),
            Self::Release => store.unhold_message(id),
            Self::Read(at) => store.mark_read(id, *at),
            Self::Unread => store.mark_unread(id),
            Self::Deliver => store.mark_delivered(id),
        }
    }
}

#[tonic::async_trait]
impl v1::messages_server::Messages for Messages {
    type ListStream = Pin<Box<dyn Stream<Item = Result<v1::Entry, Status>> + Send>>;
    type ListHeadersStream = Pin<Box<dyn Stream<Item = Result<v1::Header, Status>> + Send>>;

    async fn create(
        &self,
        request: Request<v1::CreateRequest>,
    ) -> Result<Response<v1::CreateReply>, Status> {
        let wire::Create { new, body, attachment_data } =
            well_formed(wire::read_create(request.into_inner()))?;
        wire::within_largest(&body, &attachment_data).map_err(|e| wire::refusal(&e))?;
        let id = asked(&self.store, move |store| {
            store.create_message_with_attachments(new, &body, &attachment_data)
        })
        .await?;
        Ok(Response::new(v1::CreateReply { id: id.0 }))
    }

    async fn submit(
        &self,
        request: Request<v1::SubmitRequest>,
    ) -> Result<Response<v1::SubmitReply>, Status> {
        let delivery = well_formed(wire::forward::read_delivery(request.into_inner().delivery))?;
        wire::forward::within_largest(&delivery).map_err(|e| wire::refusal(&e))?;
        let verdict = asked(&self.taking, move |taking| match taking.accept(&delivery) {
            Ok(accepted) => Ok(wire::forward::accepted(accepted)),
            Err(rejection) => wire::forward::rejected(rejection),
        })
        .await?;
        Ok(Response::new(v1::SubmitReply { verdict: Some(verdict) }))
    }

    async fn get_header(
        &self,
        request: Request<v1::GetHeaderRequest>,
    ) -> Result<Response<v1::GetHeaderReply>, Status> {
        let id = message::Id(request.into_inner().id);
        let header = asked(&self.store, move |store| store.get_header(id)).await?;
        Ok(Response::new(v1::GetHeaderReply { header: header.as_ref().map(wire::header) }))
    }

    async fn find_header(
        &self,
        request: Request<v1::FindHeaderRequest>,
    ) -> Result<Response<v1::FindHeaderReply>, Status> {
        let v1::FindHeaderRequest { area, number } = request.into_inner();
        let number = well_formed(wire::read_number("number", number))?;
        let name = message::Name { area: area.as_str().into(), number };
        let header = asked(&self.store, move |store| store.get_named(&name)).await?;
        Ok(Response::new(v1::FindHeaderReply { header: header.as_ref().map(wire::header) }))
    }

    async fn list_places(
        &self,
        request: Request<v1::ListPlacesRequest>,
    ) -> Result<Response<v1::ListPlacesReply>, Status> {
        let id = message::Id(request.into_inner().id);
        let places = asked(&self.store, move |store| store.places(id)).await?;
        Ok(Response::new(v1::ListPlacesReply { places: places.iter().map(wire::place).collect() }))
    }

    async fn read_body(
        &self,
        request: Request<v1::ReadBodyRequest>,
    ) -> Result<Response<v1::ReadBodyReply>, Status> {
        let id = message::Id(request.into_inner().id);
        let body = asked(&self.store, move |store| store.read_body(id)).await?;
        Ok(Response::new(v1::ReadBodyReply { body }))
    }

    async fn read_attachment(
        &self,
        request: Request<v1::ReadAttachmentRequest>,
    ) -> Result<Response<v1::ReadAttachmentReply>, Status> {
        let v1::ReadAttachmentRequest { id, index } = request.into_inner();
        let index = well_formed(wire::read_count("index", u64::from(index)))?;
        let data =
            asked(&self.store, move |store| store.read_attachment(message::Id(id), index)).await?;
        Ok(Response::new(v1::ReadAttachmentReply { data }))
    }

    async fn list(
        &self,
        request: Request<v1::ListRequest>,
    ) -> Result<Response<Self::ListStream>, Status> {
        let listing = well_formed(Listing::read(request.into_inner().which))?;
        let entries = asked(&self.store, move |store| listing.list(store)).await?;
        let entries = entries.into_iter().map(|entry| Ok(wire::entry(&entry)));
        Ok(Response::new(Box::pin(tokio_stream::iter(entries))))
    }

    async fn list_headers(
        &self,
        request: Request<v1::ListHeadersRequest>,
    ) -> Result<Response<Self::ListHeadersStream>, Status> {
        let listing = well_formed(HeaderListing::read(request.into_inner().which))?;
        let headers = asked(&self.store, move |store| listing.list(store)).await?;
        let headers = headers.into_iter().map(|header| Ok(wire::header(&header)));
        Ok(Response::new(Box::pin(tokio_stream::iter(headers))))
    }

    async fn search(
        &self,
        request: Request<v1::SearchRequest>,
    ) -> Result<Response<v1::SearchReply>, Status> {
        let v1::SearchRequest { text, skip, take } = request.into_inner();
        let skip = well_formed(wire::read_count("skip", skip))?;
        let take = well_formed(wire::read_count("take", take))?;
        let found = asked(&self.store, move |store| store.search(&text, skip, take)).await?;
        Ok(Response::new(v1::SearchReply {
            total: wire::count(found.total),
            entries: found.entries.iter().map(wire::entry).collect(),
        }))
    }

    async fn mark(
        &self,
        request: Request<v1::MarkRequest>,
    ) -> Result<Response<v1::MarkReply>, Status> {
        let v1::MarkRequest { id, mark } = request.into_inner();
        let marking = well_formed(Marking::read(mark))?;
        asked(&self.store, move |store| marking.mark(store, message::Id(id))).await?;
        Ok(Response::new(v1::MarkReply {}))
    }

    async fn mark_sequence(
        &self,
        request: Request<v1::MarkSequenceRequest>,
    ) -> Result<Response<v1::MarkSequenceReply>, Status> {
        let request = request.into_inner();
        let mark = well_formed(wire::read_sequence_mark(request.mark()))?;
        let name = well_formed(wire::read_name("name", &request.name))?;
        let selected = request.selected.ok_or_else(|| Malformed::absent("selected"));
        let selected = selected
            .and_then(|selected| wire::read_selected(selected).map_err(|e| e.within("selected")));
        let (which, scope) = well_formed(selected)?;
        let changed =
            asked(&self.store, move |store| store.mark_sequence(&name, &which, mark, &scope))
                .await?;
        Ok(Response::new(v1::MarkSequenceReply { changed: wire::count(changed) }))
    }

    async fn list_sequences(
        &self,
        request: Request<v1::ListSequencesRequest>,
    ) -> Result<Response<v1::ListSequencesReply>, Status> {
        let operator = request.into_inner().operator;
        let operator = well_formed(wire::read_callsign("operator", &operator))?;
        let sequences = asked(&self.store, move |store| store.sequences(&operator)).await?;
        let sequences = sequences.iter().map(wire::sequence).collect();
        Ok(Response::new(v1::ListSequencesReply { sequences }))
    }

    async fn kill_each(
        &self,
        request: Request<v1::KillEachRequest>,
    ) -> Result<Response<v1::KillEachReply>, Status> {
        let ids = wire::read_ids(request.into_inner().ids);
        asked(&self.store, move |store| store.kill_by_ids(&ids)).await?;
        Ok(Response::new(v1::KillEachReply {}))
    }

    async fn count_unread(
        &self,
        request: Request<v1::CountUnreadRequest>,
    ) -> Result<Response<v1::CountUnreadReply>, Status> {
        let callsign =
            well_formed(wire::read_callsign("callsign", &request.into_inner().callsign))?;
        let count = asked(&self.store, move |store| store.count_new_for(&callsign)).await?;
        Ok(Response::new(v1::CountUnreadReply { count: wire::count(count) }))
    }

    async fn list_unread_recipients(
        &self,
        _: Request<v1::ListUnreadRecipientsRequest>,
    ) -> Result<Response<v1::ListUnreadRecipientsReply>, Status> {
        let recipients = asked(&self.store, Handle::who_has_unread).await?;
        let recipients = recipients.iter().map(ToString::to_string).collect();
        Ok(Response::new(v1::ListUnreadRecipientsReply { recipients }))
    }

    async fn list_categories(
        &self,
        request: Request<v1::ListCategoriesRequest>,
    ) -> Result<Response<v1::ListCategoriesReply>, Status> {
        let operator = request.into_inner().operator;
        let operator = operator.map(|call| wire::read_callsign("operator", &call)).transpose();
        let operator = well_formed(operator)?;
        let categories =
            asked(&self.store, move |store| store.categories(operator.as_ref())).await?;
        Ok(Response::new(v1::ListCategoriesReply {
            categories: categories.iter().map(wire::category).collect(),
        }))
    }

    async fn count_traffic(
        &self,
        _: Request<v1::CountTrafficRequest>,
    ) -> Result<Response<v1::CountTrafficReply>, Status> {
        Ok(Response::new(wire::traffic(asked(&self.store, Handle::traffic).await?)))
    }

    async fn knows_bid(
        &self,
        request: Request<v1::KnowsBidRequest>,
    ) -> Result<Response<v1::KnowsBidReply>, Status> {
        let bid = well_formed(wire::read_bid(&request.into_inner().bid))?;
        let known = asked(&self.store, move |store| store.has_bid(&bid)).await?;
        Ok(Response::new(v1::KnowsBidReply { known }))
    }

    async fn get_next_id(
        &self,
        _: Request<v1::GetNextIdRequest>,
    ) -> Result<Response<v1::GetNextIdReply>, Status> {
        let id = asked(&self.store, Handle::next_id).await?;
        Ok(Response::new(v1::GetNextIdReply { id: id.0 }))
    }

    async fn set_next_id(
        &self,
        request: Request<v1::SetNextIdRequest>,
    ) -> Result<Response<v1::SetNextIdReply>, Status> {
        let id = message::Id(request.into_inner().id);
        asked(&self.store, move |store| store.set_next_id(id)).await?;
        Ok(Response::new(v1::SetNextIdReply {}))
    }

    async fn purge(
        &self,
        request: Request<v1::PurgeRequest>,
    ) -> Result<Response<v1::PurgeReply>, Status> {
        let v1::PurgeRequest { now, bid_age } = request.into_inner();
        let now = well_formed(moment("now", now))?;
        let bid_age = well_formed(wire::read_age("bid_age", bid_age))?;
        let (purged, expired) =
            asked(&self.store, move |store| store.run_housekeeping(bid_age, now)).await?;
        Ok(Response::new(v1::PurgeReply {
            purged: wire::ids(&purged),
            bids_expired: wire::count(expired),
        }))
    }
}
