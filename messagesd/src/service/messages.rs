// SPDX-License-Identifier: ISC

use std::pin::Pin;

use jiff::Timestamp;
use messages_api::v1;
use messages_api::v1::list_headers_request::Which as Headers;
use messages_api::v1::list_request::Which;
use messages_api::v1::mark_request::Mark;
use messagesd_client::Refusal;
use messagesd_client::message::{Reference, Requester, Scope};
use messagesd_client::wire;
use tokio_stream::Stream;
use tonic::{Request, Response, Status};
use urf::packet::wire::{Malformed, moment};
use urf::station;
use urf::store::StoreError;
use urf_mail::message::{self, Entry, Header, Selection};

use super::{asked, well_formed};
use crate::status;
use crate::store::Error;
use crate::store::message::{Handle, Marking};

pub(super) struct Messages {
    pub(super) store: Handle,
    pub(super) taking: super::Taking,
}

enum Listing {
    PersonalTo { callsign: station::Callsign, after: message::Id, limit: usize },
    BulletinsTo { category: String, after: message::Id, limit: usize },
    SentBy { callsign: station::Callsign, after: message::Id, limit: usize },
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
            Which::Selected(selected) => {
                let (which, scope) =
                    wire::read_selected(selected).map_err(|e| e.within("selected"))?;
                Self::Selected(which, scope)
            }
        })
    }

    fn list(&self, store: &Handle, now: Timestamp) -> Result<Vec<Entry>, StoreError> {
        match self {
            Self::PersonalTo { callsign, after, limit } => {
                store.list_for_user(callsign, *after, *limit)
            }
            Self::BulletinsTo { category, after, limit } => {
                store.list_bulletins(category, *after, *limit)
            }
            Self::SentBy { callsign, after, limit } => store.list_sent(callsign, *after, *limit),
            Self::Selected(which, scope) => store.select(which, scope, now),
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

fn read_marking(mark: Option<Mark>) -> Result<Marking, Malformed> {
    Ok(match mark.ok_or_else(|| Malformed::absent("mark"))? {
        Mark::Killed(true) => Marking::Kill,
        Mark::Killed(false) => Marking::Unkill,
        Mark::Held(true) => Marking::Hold,
        Mark::Held(false) => Marking::Release,
        Mark::Read(v1::ReadMark { at: None }) => Marking::Unread,
        Mark::Read(v1::ReadMark { at }) => Marking::Read(moment("read.at", at)?),
    })
}

fn read_marked(selected: Option<v1::Selected>) -> Result<(Selection, Scope), Malformed> {
    let selected = selected.ok_or_else(|| Malformed::absent("selected"))?;
    let (which, scope) = wire::read_selected(selected).map_err(|e| e.within("selected"))?;
    require_callsign("selected.scope.requester", scope.requester)?;
    Ok((which, scope))
}

fn require_callsign(field: &str, requester: Requester) -> Result<(), Malformed> {
    if requester.callsign().is_none() {
        return Err(Malformed::new(field, "has no callsign to keep a sequence for"));
    }
    Ok(())
}

struct Shown {
    name: message::Name,
    at: Timestamp,
    requester: Requester,
}

impl Shown {
    fn read(request: v1::MarkShownRequest) -> Result<Self, Malformed> {
        let v1::MarkShownRequest { place, at, requester } = request;
        let place = place.ok_or_else(|| Malformed::absent("place"))?;
        let requester = wire::read_requester(requester)?;
        require_callsign("requester", requester)?;
        Ok(Self { name: wire::read_place(&place)?, at: moment("at", at)?, requester })
    }
}

fn if_there(found: Result<Header, Error>) -> Result<Option<Header>, Error> {
    match found {
        Ok(header) => Ok(Some(header)),
        Err(Error::Refused(Refusal::NotFound(_) | Refusal::NoneAt(_))) => Ok(None),
        Err(e) => Err(e),
    }
}

fn read_made(area: &str) -> Result<message::MadeArea, Status> {
    let area = well_formed(wire::read_area("area", area))?;
    message::MadeArea::try_from(area)
        .map_err(|message::NotMakeable(area)| wire::refusal(&Refusal::NotMakeable(area)))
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
        let verdict =
            urf::service::asked(&self.taking, status::of_store, move |taking| {
                match taking.accept(&delivery) {
                    Ok(accepted) => Ok(wire::forward::accepted(accepted)),
                    Err(rejection) => wire::forward::rejected(rejection),
                }
            })
            .await?;
        Ok(Response::new(v1::SubmitReply { verdict: Some(verdict) }))
    }

    async fn get_header(
        &self,
        request: Request<v1::GetHeaderRequest>,
    ) -> Result<Response<v1::GetHeaderReply>, Status> {
        let v1::GetHeaderRequest { id, requester } = request.into_inner();
        let requester = well_formed(wire::read_requester(requester))?;
        let which = Reference::Id(message::Id(id));
        let header =
            asked(&self.store, move |store| if_there(store.header_for(&which, requester))).await?;
        Ok(Response::new(v1::GetHeaderReply { header: header.as_ref().map(wire::header) }))
    }

    async fn find_header(
        &self,
        request: Request<v1::FindHeaderRequest>,
    ) -> Result<Response<v1::FindHeaderReply>, Status> {
        let v1::FindHeaderRequest { area, number, requester } = request.into_inner();
        let area = well_formed(wire::read_area("area", &area))?;
        let number = well_formed(wire::read_number("number", number))?;
        let requester = well_formed(wire::read_requester(requester))?;
        let which = Reference::Name(message::Name { area, number });
        let header =
            asked(&self.store, move |store| if_there(store.header_for(&which, requester))).await?;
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

    async fn find_places(
        &self,
        request: Request<v1::FindPlacesRequest>,
    ) -> Result<Response<v1::FindPlacesReply>, Status> {
        let v1::FindPlacesRequest { numbers, requester } = request.into_inner();
        let numbers = numbers.ok_or_else(|| Malformed::absent("numbers"));
        let numbers = well_formed(numbers.and_then(wire::read_numbers))?;
        let requester = well_formed(wire::read_requester(requester))?;
        let places = asked(&self.store, move |store| store.numbered(&numbers, requester)).await?;
        Ok(Response::new(v1::FindPlacesReply { places: places.iter().map(wire::place).collect() }))
    }

    async fn read_body(
        &self,
        request: Request<v1::ReadBodyRequest>,
    ) -> Result<Response<v1::ReadBodyReply>, Status> {
        let v1::ReadBodyRequest { message, requester } = request.into_inner();
        let which = well_formed(wire::read_reference(message))?;
        let requester = well_formed(wire::read_requester(requester))?;
        let body = asked(&self.store, move |store| store.body_for(&which, requester)).await?;
        Ok(Response::new(v1::ReadBodyReply { body: body.into() }))
    }

    async fn read_attachment(
        &self,
        request: Request<v1::ReadAttachmentRequest>,
    ) -> Result<Response<v1::ReadAttachmentReply>, Status> {
        let v1::ReadAttachmentRequest { message, index, requester } = request.into_inner();
        let which = well_formed(wire::read_reference(message))?;
        let index = well_formed(wire::read_count("index", u64::from(index)))?;
        let requester = well_formed(wire::read_requester(requester))?;
        let data =
            asked(&self.store, move |store| store.attachment_for(&which, index, requester)).await?;
        Ok(Response::new(v1::ReadAttachmentReply { data }))
    }

    async fn list(
        &self,
        request: Request<v1::ListRequest>,
    ) -> Result<Response<Self::ListStream>, Status> {
        let listing = well_formed(Listing::read(request.into_inner().which))?;
        let now = self.taking.clock.now();
        let entries = asked(&self.store, move |store| listing.list(store, now)).await?;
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
        let v1::MarkRequest { message, mark, requester } = request.into_inner();
        let which = well_formed(wire::read_reference(message))?;
        let marking = well_formed(read_marking(mark))?;
        let requester = well_formed(wire::read_requester(requester))?;
        asked(&self.store, move |store| store.mark(&which, marking, requester)).await?;
        Ok(Response::new(v1::MarkReply {}))
    }

    async fn mark_shown(
        &self,
        request: Request<v1::MarkShownRequest>,
    ) -> Result<Response<v1::MarkShownReply>, Status> {
        let Shown { name, at, requester } = well_formed(Shown::read(request.into_inner()))?;
        asked(&self.store, move |store| store.mark_shown(&name, at, requester)).await?;
        Ok(Response::new(v1::MarkShownReply {}))
    }

    async fn mark_sent(
        &self,
        request: Request<v1::MarkSentRequest>,
    ) -> Result<Response<v1::MarkSentReply>, Status> {
        let v1::MarkSentRequest { id, sender } = request.into_inner();
        let id = message::Id(id);
        let sender = well_formed(wire::read_callsign("sender", &sender))?;
        asked(&self.store, move |store| store.mark_sent(id, &sender)).await?;
        Ok(Response::new(v1::MarkSentReply {}))
    }

    async fn mark_sequence(
        &self,
        request: Request<v1::MarkSequenceRequest>,
    ) -> Result<Response<v1::MarkSequenceReply>, Status> {
        let request = request.into_inner();
        let mark = well_formed(wire::read_sequence_mark(request.mark()))?;
        let name = well_formed(wire::read_name("name", &request.name))?;
        let (which, scope) = well_formed(read_marked(request.selected))?;
        let now = self.taking.clock.now();
        let changed =
            asked(&self.store, move |store| store.mark_sequence(&name, &which, mark, &scope, now))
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

    async fn make_area(
        &self,
        request: Request<v1::MakeAreaRequest>,
    ) -> Result<Response<v1::MakeAreaReply>, Status> {
        let v1::MakeAreaRequest { area, requester } = request.into_inner();
        let made = read_made(&area)?;
        let requester = well_formed(wire::read_requester(requester))?;
        asked(&self.store, move |store| store.make_area(&made, requester)).await?;
        Ok(Response::new(v1::MakeAreaReply {}))
    }

    async fn remove_area(
        &self,
        request: Request<v1::RemoveAreaRequest>,
    ) -> Result<Response<v1::RemoveAreaReply>, Status> {
        let v1::RemoveAreaRequest { area, requester } = request.into_inner();
        let made = read_made(&area)?;
        let requester = well_formed(wire::read_requester(requester))?;
        asked(&self.store, move |store| store.remove_area(&made, requester)).await?;
        Ok(Response::new(v1::RemoveAreaReply {}))
    }

    async fn list_made_areas(
        &self,
        request: Request<v1::ListMadeAreasRequest>,
    ) -> Result<Response<v1::ListMadeAreasReply>, Status> {
        let v1::ListMadeAreasRequest { callsign, requester } = request.into_inner();
        let user = well_formed(wire::read_callsign("callsign", &callsign))?;
        let requester = well_formed(wire::read_requester(requester))?;
        let areas = asked(&self.store, move |store| store.made_areas(&user, requester)).await?;
        let areas = areas.iter().map(wire::filing::area_counts).collect();
        Ok(Response::new(v1::ListMadeAreasReply { areas }))
    }

    async fn list_area(
        &self,
        request: Request<v1::ListAreaRequest>,
    ) -> Result<Response<v1::ListAreaReply>, Status> {
        let v1::ListAreaRequest { area, requester } = request.into_inner();
        let area = well_formed(wire::read_area("area", &area))?;
        let requester = well_formed(wire::read_requester(requester))?;
        let now = self.taking.clock.now();
        let listing =
            asked(&self.store, move |store| store.list_area(&area, requester, now)).await?;
        Ok(Response::new(wire::filing::area_listing(&listing)))
    }

    async fn file(
        &self,
        request: Request<v1::FileRequest>,
    ) -> Result<Response<v1::FileReply>, Status> {
        let v1::FileRequest { places, into, requester } = request.into_inner();
        let names = well_formed(wire::filing::read_places(&places))?;
        let into = well_formed(wire::read_area("into", &into))?;
        let requester = well_formed(wire::read_requester(requester))?;
        let filed = asked(&self.store, move |store| store.file(&names, &into, requester)).await?;
        Ok(Response::new(v1::FileReply { places: filed.iter().map(wire::place).collect() }))
    }

    async fn r#move(
        &self,
        request: Request<v1::MoveRequest>,
    ) -> Result<Response<v1::MoveReply>, Status> {
        let v1::MoveRequest { places, into, requester } = request.into_inner();
        let names = well_formed(wire::filing::read_places(&places))?;
        let into = well_formed(wire::read_area("into", &into))?;
        let requester = well_formed(wire::read_requester(requester))?;
        let moved =
            asked(&self.store, move |store| store.move_to(&names, &into, requester)).await?;
        Ok(Response::new(v1::MoveReply { places: moved.iter().map(wire::place).collect() }))
    }

    async fn unfile(
        &self,
        request: Request<v1::UnfileRequest>,
    ) -> Result<Response<v1::UnfileReply>, Status> {
        let v1::UnfileRequest { places, requester } = request.into_inner();
        let names = well_formed(wire::filing::read_places(&places))?;
        let requester = well_formed(wire::read_requester(requester))?;
        asked(&self.store, move |store| store.unfile(&names, requester)).await?;
        Ok(Response::new(v1::UnfileReply {}))
    }

    async fn discard(
        &self,
        request: Request<v1::DiscardRequest>,
    ) -> Result<Response<v1::DiscardReply>, Status> {
        let v1::DiscardRequest { area, ids, requester } = request.into_inner();
        let area = well_formed(wire::read_area("area", &area))?;
        let ids = wire::read_ids(ids);
        let requester = well_formed(wire::read_requester(requester))?;
        asked(&self.store, move |store| store.discard(&area, &ids, requester)).await?;
        Ok(Response::new(v1::DiscardReply {}))
    }
}
