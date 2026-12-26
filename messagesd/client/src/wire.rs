// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::time::Duration;

use messages_api::v1;
use tonic::{Code, Status};
use tonic_types::{ErrorDetails, StatusExt};
use urf::calls;
use urf::packet::wire::{Malformed, length, moment, octet, optional_moment, span};
use urf::station;
use urf::time;
use urf_mail::message::{self, Selection};

use crate::fwd_history::{DestinationHistory, Outcome, PartnerStats};
use crate::message::{Category, Reference, Requester, Scope, Sequence, SequenceMark, Traffic};
use crate::traffic::Refused;
use crate::{Error, LARGEST, Refusal};

pub use urf::packet::wire::{count, read_callsign, read_count};

pub mod filing;
pub mod forward;
pub mod traffic;

#[cfg(test)]
mod tests;

pub const DOMAIN: &str = "messages.v1";

pub fn ids(ids: &[message::Id]) -> Vec<u32> {
    ids.iter().map(|id| id.0).collect()
}

pub fn read_ids(ids: Vec<u32>) -> Vec<message::Id> {
    ids.into_iter().map(message::Id).collect()
}

pub fn read_number(field: &str, number: u32) -> Result<message::Number, Malformed> {
    message::Number::new(number).ok_or_else(|| Malformed::absent(field))
}

pub fn read_area(field: &str, path: &str) -> Result<message::Area, Malformed> {
    path.parse().map_err(|e: message::NotAnArea| Malformed::new(field, e.to_string()))
}

pub fn read_partner(field: &str, text: &str) -> Result<station::Id, Malformed> {
    station::Id::parse(text)
        .map_err(|_| Malformed::new(field, format!("{text:?} is not an address")))
}

pub fn read_partners(field: &str, partners: &[String]) -> Result<Vec<station::Id>, Malformed> {
    partners
        .iter()
        .enumerate()
        .map(|(at, partner)| read_partner(&format!("{field}[{at}]"), partner))
        .collect()
}

pub fn read_bid(text: &str) -> Result<message::Bid, Malformed> {
    message::Bid::new(text).ok_or_else(|| Malformed::new("bid", format!("{text:?} is not a BID")))
}

fn kind(kind: message::Type) -> v1::MessageType {
    match kind {
        message::Type::Personal => v1::MessageType::Personal,
        message::Type::Bulletin => v1::MessageType::Bulletin,
        message::Type::Traffic => v1::MessageType::Traffic,
    }
}

fn read_kind(kind: v1::MessageType) -> Result<message::Type, Malformed> {
    match kind {
        v1::MessageType::Unspecified => Err(Malformed::absent("type")),
        v1::MessageType::Personal => Ok(message::Type::Personal),
        v1::MessageType::Bulletin => Ok(message::Type::Bulletin),
        v1::MessageType::Traffic => Ok(message::Type::Traffic),
    }
}

fn status(status: message::Status) -> v1::MessageStatus {
    match status {
        message::Status::New => v1::MessageStatus::New,
        message::Status::Read => v1::MessageStatus::Read,
        message::Status::Forwarded => v1::MessageStatus::Forwarded,
        message::Status::Killed => v1::MessageStatus::Killed,
        message::Status::Held => v1::MessageStatus::Held,
        message::Status::Done => v1::MessageStatus::Done,
    }
}

fn read_status(status: v1::MessageStatus) -> Result<message::Status, Malformed> {
    match status {
        v1::MessageStatus::Unspecified => Err(Malformed::absent("status")),
        v1::MessageStatus::New => Ok(message::Status::New),
        v1::MessageStatus::Read => Ok(message::Status::Read),
        v1::MessageStatus::Forwarded => Ok(message::Status::Forwarded),
        v1::MessageStatus::Killed => Ok(message::Status::Killed),
        v1::MessageStatus::Held => Ok(message::Status::Held),
        v1::MessageStatus::Done => Ok(message::Status::Done),
    }
}

fn destination(dst: &message::Destination) -> v1::Destination {
    use v1::destination::Destination;
    let destination = match dst {
        message::Destination::Station { to, at } => Destination::Station(v1::StationDestination {
            to: to.to_string(),
            at: at.as_ref().map(ToString::to_string).unwrap_or_default(),
        }),
        message::Destination::Email(address) => Destination::Email(address.to_string()),
    };
    v1::Destination { destination: Some(destination) }
}

fn read_destination(dst: Option<v1::Destination>) -> Result<message::Destination, Malformed> {
    use v1::destination::Destination;
    match dst.and_then(|dst| dst.destination).ok_or_else(|| Malformed::absent("dst"))? {
        Destination::Station(v1::StationDestination { to, at }) => {
            Ok(message::Destination::Station { to: to.into(), at: message::At::new(&at) })
        }
        Destination::Email(address) => {
            address.parse().map(message::Destination::Email).map_err(|_| {
                Malformed::new("dst.email", format!("{address:?} is not an Internet address"))
            })
        }
    }
}

pub fn header(header: &message::Header) -> v1::Header {
    v1::Header {
        id: header.id.0,
        r#type: kind(header.msg_type).into(),
        from: header.from.to_string(),
        dst: Some(destination(&header.dst)),
        bid: header.bid.to_string(),
        subject: header.subject.clone(),
        body_length: count(header.body_length),
        created: Some(time::wire_timestamp(header.created)),
        read: header.read_at.map(time::wire_timestamp),
        forwarded: header.forwarded_at.map(time::wire_timestamp),
        attachments: header.attachments.iter().map(descriptor).collect(),
        killed: header.killed,
        held: header.held,
        done: header.done,
    }
}

fn descriptor(attachment: &message::Attachment) -> v1::AttachmentDescriptor {
    v1::AttachmentDescriptor {
        name: attachment.name.clone(),
        content_type: attachment.content_type.clone(),
        size: count(attachment.size),
    }
}

fn read_descriptor(attachment: v1::AttachmentDescriptor) -> Result<message::Attachment, Malformed> {
    Ok(message::Attachment {
        size: read_count("attachments.size", attachment.size)?,
        name: attachment.name,
        content_type: attachment.content_type,
    })
}

pub fn read_header(header: v1::Header) -> Result<message::Header, Malformed> {
    Ok(message::Header {
        id: message::Id(header.id),
        msg_type: read_kind(header.r#type())?,
        from: header.from.into(),
        dst: read_destination(header.dst)?,
        bid: read_bid(&header.bid)?,
        subject: header.subject,
        body_length: read_count("body_length", header.body_length)?,
        created: moment("created", header.created)?,
        read_at: optional_moment("read", header.read)?,
        forwarded_at: optional_moment("forwarded", header.forwarded)?,
        attachments: header
            .attachments
            .into_iter()
            .map(read_descriptor)
            .collect::<Result<_, _>>()?,
        killed: header.killed,
        held: header.held,
        done: header.done,
    })
}

pub fn place(name: &message::Name) -> v1::Place {
    v1::Place { area: name.area.to_string(), number: name.number.get() }
}

pub fn read_place(place: &v1::Place) -> Result<message::Name, Malformed> {
    Ok(message::Name {
        area: read_area("place.area", &place.area)?,
        number: read_number("place.number", place.number)?,
    })
}

pub fn reference(reference: &Reference) -> v1::MessageReference {
    use v1::message_reference::Reference as Wire;
    let reference = match reference {
        Reference::Id(id) => Wire::Id(id.0),
        Reference::Name(name) => Wire::Place(place(name)),
    };
    v1::MessageReference { reference: Some(reference) }
}

pub fn read_reference(message: Option<v1::MessageReference>) -> Result<Reference, Malformed> {
    use v1::message_reference::Reference as Wire;
    let reference = message.and_then(|message| message.reference);
    match reference.ok_or_else(|| Malformed::absent("message"))? {
        Wire::Id(id) => Ok(Reference::Id(message::Id(id))),
        Wire::Place(place) => {
            read_place(&place).map(Reference::Name).map_err(|e| e.within("message"))
        }
    }
}

pub fn requester(requester: Requester) -> v1::Requester {
    use v1::requester::Requester as Wire;
    let requester = match requester {
        Requester::User(call) => Wire::User(call.to_string()),
        Requester::Handler(call) => Wire::Handler(call.to_string()),
        Requester::Sysop(call) => Wire::Sysop(call.to_string()),
        Requester::Anonymous => Wire::Anonymous(v1::Anonymous {}),
        Requester::Station => Wire::Station(v1::Station {}),
    };
    v1::Requester { requester: Some(requester) }
}

pub fn read_requester(requester: Option<v1::Requester>) -> Result<Requester, Malformed> {
    use v1::requester::Requester as Wire;
    let requester = requester.and_then(|requester| requester.requester);
    Ok(match requester.ok_or_else(|| Malformed::absent("requester"))? {
        Wire::User(call) => Requester::User(read_callsign("requester.user", &call)?),
        Wire::Handler(call) => Requester::Handler(read_callsign("requester.handler", &call)?),
        Wire::Sysop(call) => Requester::Sysop(read_callsign("requester.sysop", &call)?),
        Wire::Anonymous(v1::Anonymous {}) => Requester::Anonymous,
        Wire::Station(v1::Station {}) => Requester::Station,
    })
}

pub fn entry(entry: &message::Entry) -> v1::Entry {
    v1::Entry { place: Some(place(&entry.name)), header: Some(header(&entry.header)) }
}

pub fn read_entry(entry: v1::Entry) -> Result<message::Entry, Malformed> {
    let place = entry.place.ok_or_else(|| Malformed::absent("place"))?;
    let header = entry.header.ok_or_else(|| Malformed::absent("header"))?;
    Ok(message::Entry { name: read_place(&place)?, header: read_header(header)? })
}

pub fn within_largest(body: &[u8], attachments: &[Vec<u8>]) -> Result<(), Refusal> {
    size_allowed(body.len(), attachments.iter().map(Vec::len))
}

fn size_allowed(body: usize, attachments: impl Iterator<Item = usize>) -> Result<(), Refusal> {
    let size = attachments.fold(body, usize::saturating_add);
    if size > LARGEST {
        return Err(Refusal::TooLarge { size, limit: LARGEST });
    }
    Ok(())
}

pub fn create(new: message::New, body: &[u8], attachment_data: &[Vec<u8>]) -> v1::CreateRequest {
    let mut named = new.attachments.into_iter();
    let attachments = attachment_data
        .iter()
        .enumerate()
        .map(|(idx, data)| {
            let (name, content_type) = named.next().map_or_else(
                || (format!("attachment_{idx}"), "application/octet-stream".to_owned()),
                |attachment| (attachment.name, attachment.content_type),
            );
            v1::NewAttachment { name, content_type, data: data.clone() }
        })
        .collect();
    v1::CreateRequest {
        r#type: kind(new.msg_type).into(),
        from: new.from.to_string(),
        dst: Some(destination(&new.dst)),
        bid: new.bid.as_ref().map(ToString::to_string),
        subject: new.subject,
        created: Some(time::wire_timestamp(new.created)),
        held: new.held,
        body: body.to_owned(),
        attachments,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Create {
    pub new: message::New,
    pub body: Vec<u8>,
    pub attachment_data: Vec<Vec<u8>>,
}

pub fn read_create(request: v1::CreateRequest) -> Result<Create, Malformed> {
    let msg_type = read_kind(request.r#type())?;
    let (attachments, attachment_data) = request
        .attachments
        .into_iter()
        .map(|v1::NewAttachment { name, content_type, data }| {
            (message::Attachment { name, content_type, size: data.len() }, data)
        })
        .unzip();
    let new = message::New {
        msg_type,
        from: request.from.into(),
        dst: read_destination(request.dst)?,
        bid: request.bid.as_deref().map(read_bid).transpose()?,
        subject: request.subject,
        created: moment("created", request.created)?,
        attachments,
        held: request.held,
    };
    Ok(Create { new, body: request.body, attachment_data })
}

fn boxed(which: &Selection) -> Box<v1::Selection> {
    Box::new(selection(which))
}

fn pair(left: &Selection, right: &Selection) -> Box<v1::Pair> {
    Box::new(v1::Pair { left: Some(boxed(left)), right: Some(boxed(right)) })
}

fn numbered(areas: &[message::Numbered]) -> v1::Numbered {
    v1::Numbered { areas: areas.iter().map(numbers).collect() }
}

pub(crate) fn numbers(numbered: &message::Numbered) -> v1::NumbersInArea {
    let spans = numbered
        .spans
        .iter()
        .map(|span| v1::Span { first: span.first().get(), last: span.last().get() })
        .collect();
    v1::NumbersInArea { area: numbered.area.to_string(), spans }
}

fn read_span(span: v1::Span) -> Result<message::Span, Malformed> {
    let first = read_number("numbered.first", span.first)?;
    let last = read_number("numbered.last", span.last)?;
    message::Span::new(first, last)
        .ok_or_else(|| Malformed::new("numbered", format!("{first}-{last} runs backwards")))
}

fn read_numbered(numbered: v1::Numbered) -> Result<Vec<message::Numbered>, Malformed> {
    numbered.areas.into_iter().map(read_numbers).collect()
}

pub fn read_numbers(numbers: v1::NumbersInArea) -> Result<message::Numbered, Malformed> {
    let area = read_area("numbered.area", &numbers.area)?;
    let spans = numbers.spans.into_iter().map(read_span).collect::<Result<_, _>>()?;
    Ok(message::Numbered { area, spans })
}

pub fn selection(which: &Selection) -> v1::Selection {
    use v1::selection::Selection as Wire;
    let selection = match which {
        Selection::All => Wire::All(v1::All {}),
        Selection::New => Wire::New(v1::New {}),
        Selection::Sequence(name) => Wire::Sequence(name.to_string()),
        Selection::Mine => Wire::Mine(v1::Mine {}),
        Selection::Numbered(areas) => Wire::Numbered(numbered(areas)),
        Selection::Serial(id) => Wire::Serial(id.0),
        Selection::Area(area) => Wire::Area(area.to_string()),
        Selection::Listed(entries) => Wire::Numbered(numbered(&message::numbers_of(entries))),
        Selection::From(call) => Wire::From(call.to_string()),
        Selection::To(call) => Wire::To(call.to_string()),
        Selection::At(bbs) => Wire::At(bbs.to_string()),
        Selection::Kind(of) => Wire::Type(kind(*of).into()),
        Selection::Status(of) => Wire::Status(status(*of).into()),
        Selection::Bulletins(category) => {
            Wire::Bulletins(v1::Bulletins { category: category.as_ref().map(ToString::to_string) })
        }
        Selection::OlderThan(days) => Wire::OlderThanDays(*days),
        Selection::Since(since) => Wire::Since(date(*since)),
        Selection::Last(n, of) => {
            Wire::Last(Box::new(v1::Last { count: count(*n), of: Some(boxed(of)) }))
        }
        Selection::And(a, b) => Wire::And(pair(a, b)),
        Selection::Or(a, b) => Wire::Or(pair(a, b)),
        Selection::Not(of) => Wire::Not(Box::new(selection(of))),
        Selection::Reversed(of) => Wire::Reversed(Box::new(selection(of))),
    };
    v1::Selection { selection: Some(selection) }
}

fn date(date: jiff::civil::Date) -> v1::Date {
    v1::Date {
        year: i32::from(date.year()),
        month: i32::from(date.month()),
        day: i32::from(date.day()),
    }
}

fn read_date(field: &str, date: v1::Date) -> Result<jiff::civil::Date, Malformed> {
    let v1::Date { year, month, day } = date;
    let not_a_date = || Malformed::new(field, format!("{year}-{month}-{day} is not a date"));
    let (Ok(year), Ok(month), Ok(day)) = (year.try_into(), month.try_into(), day.try_into()) else {
        return Err(not_a_date());
    };
    jiff::civil::Date::new(year, month, day).map_err(|_| not_a_date())
}

fn read_within(
    field: &str,
    which: Option<Box<v1::Selection>>,
) -> Result<Box<Selection>, Malformed> {
    let which = which.ok_or_else(|| Malformed::absent(field))?;
    read_selection(*which).map(Box::new).map_err(|e| e.within(field))
}

fn read_pair(field: &str, pair: v1::Pair) -> Result<(Box<Selection>, Box<Selection>), Malformed> {
    let read =
        |v1::Pair { left, right }| Ok((read_within("left", left)?, read_within("right", right)?));
    read(pair).map_err(|e: Malformed| e.within(field))
}

pub fn read_selection(which: v1::Selection) -> Result<Selection, Malformed> {
    use v1::selection::Selection as Wire;
    Ok(match which.selection.ok_or_else(|| Malformed::absent("selection"))? {
        Wire::All(v1::All {}) => Selection::All,
        Wire::New(v1::New {}) => Selection::New,
        Wire::Sequence(name) => Selection::Sequence(read_name("sequence", &name)?),
        Wire::Mine(v1::Mine {}) => Selection::Mine,
        Wire::Numbered(areas) => Selection::Numbered(read_numbered(areas)?),
        Wire::Serial(id) => Selection::Serial(message::Id(id)),
        Wire::Area(area) => Selection::Area(read_area("area", &area)?),
        Wire::From(call) => Selection::From(call.into()),
        Wire::To(call) => Selection::To(call.into()),
        Wire::At(bbs) => Selection::At(message::At::from_wire("at", &bbs)?),
        Wire::Type(of) => {
            Selection::Kind(read_kind(v1::MessageType::try_from(of).unwrap_or_default())?)
        }
        Wire::Status(of) => {
            Selection::Status(read_status(v1::MessageStatus::try_from(of).unwrap_or_default())?)
        }
        Wire::Bulletins(v1::Bulletins { category }) => {
            Selection::Bulletins(category.map(Into::into))
        }
        Wire::OlderThanDays(days) => Selection::OlderThan(days),
        Wire::Since(date) => Selection::Since(read_date("since", date)?),
        Wire::Last(last) => {
            Selection::Last(read_count("last.count", last.count)?, read_within("last.of", last.of)?)
        }
        Wire::And(pair) => {
            let (a, b) = read_pair("and", *pair)?;
            Selection::And(a, b)
        }
        Wire::Or(pair) => {
            let (a, b) = read_pair("or", *pair)?;
            Selection::Or(a, b)
        }
        Wire::Not(of) => Selection::Not(read_within("not", Some(of))?),
        Wire::Reversed(of) => Selection::Reversed(read_within("reversed", Some(of))?),
    })
}

pub fn scope(scope: &Scope) -> v1::Scope {
    v1::Scope { requester: Some(requester(scope.requester)), killed: scope.killed }
}

pub fn read_scope(scope: v1::Scope) -> Result<Scope, Malformed> {
    Ok(Scope { requester: read_requester(scope.requester)?, killed: scope.killed })
}

pub(crate) fn selected(which: &Selection, within: &Scope) -> v1::Selected {
    v1::Selected { selection: Some(selection(which)), scope: Some(scope(within)) }
}

pub fn read_selected(selected: v1::Selected) -> Result<(Selection, Scope), Malformed> {
    let v1::Selected { selection, scope } = selected;
    let selection = selection.ok_or_else(|| Malformed::absent("selection"))?;
    let scope = scope.ok_or_else(|| Malformed::absent("scope"))?;
    Ok((
        read_selection(selection).map_err(|e| e.within("selection"))?,
        read_scope(scope).map_err(|e| e.within("scope"))?,
    ))
}

pub fn read_name(field: &str, text: &str) -> Result<message::sequence::Name, Malformed> {
    text.parse().map_err(|why| Malformed::new(field, why))
}

pub(crate) fn sequence_mark(mark: SequenceMark) -> v1::SequenceMark {
    match mark {
        SequenceMark::Add => v1::SequenceMark::Add,
        SequenceMark::Delete => v1::SequenceMark::Delete,
    }
}

pub fn read_sequence_mark(mark: v1::SequenceMark) -> Result<SequenceMark, Malformed> {
    match mark {
        v1::SequenceMark::Unspecified => Err(Malformed::absent("mark")),
        v1::SequenceMark::Add => Ok(SequenceMark::Add),
        v1::SequenceMark::Delete => Ok(SequenceMark::Delete),
    }
}

pub fn sequence(sequence: &Sequence) -> v1::Sequence {
    v1::Sequence {
        area: sequence.area.to_string(),
        name: sequence.name.to_string(),
        members: count(sequence.members),
    }
}

pub(crate) fn read_sequence(sequence: &v1::Sequence) -> Result<Sequence, Malformed> {
    Ok(Sequence {
        area: read_area("sequences.area", &sequence.area)?,
        name: read_name("sequences.name", &sequence.name)?,
        members: read_count("sequences.members", sequence.members)?,
    })
}

pub fn category(category: &Category) -> v1::Category {
    v1::Category {
        name: category.name.to_string(),
        count: count(category.count),
        low: category.low.get(),
        high: category.high.get(),
        new: count(category.new),
    }
}

pub(crate) fn read_category(category: v1::Category) -> Result<Category, Malformed> {
    Ok(Category {
        name: category.name.into(),
        count: read_count("categories.count", category.count)?,
        low: read_number("categories.low", category.low)?,
        high: read_number("categories.high", category.high)?,
        new: read_count("categories.new", category.new)?,
    })
}

pub fn traffic(traffic: Traffic) -> v1::CountTrafficReply {
    v1::CountTrafficReply {
        personal: count(traffic.personal),
        bulletins: count(traffic.bulletins),
        traffic: count(traffic.traffic),
        held: count(traffic.held),
        killed: count(traffic.killed),
    }
}

pub(crate) fn read_traffic(reply: &v1::CountTrafficReply) -> Result<Traffic, Malformed> {
    Ok(Traffic {
        personal: read_count("personal", reply.personal)?,
        bulletins: read_count("bulletins", reply.bulletins)?,
        traffic: read_count("traffic", reply.traffic)?,
        held: read_count("held", reply.held)?,
        killed: read_count("killed", reply.killed)?,
    })
}

fn delivered(rtt: Duration, bytes: u64) -> v1::DeliveredOutcome {
    v1::DeliveredOutcome { round_trip: Some(span(rtt)), bytes }
}

fn failed_after(rtt: Duration) -> v1::FailedOutcome {
    v1::FailedOutcome { round_trip: Some(span(rtt)) }
}

fn read_delivered(delivered: &v1::DeliveredOutcome) -> Result<Outcome, Malformed> {
    Ok(Outcome::Delivered {
        rtt: length("delivered.round_trip", delivered.round_trip)?,
        bytes: delivered.bytes,
    })
}

fn read_failed(failed: &v1::FailedOutcome) -> Result<Outcome, Malformed> {
    Ok(Outcome::Failed { rtt: length("failed.round_trip", failed.round_trip)? })
}

pub fn history(history: &DestinationHistory) -> v1::DestinationHistory {
    v1::DestinationHistory {
        dst: history.dst.clone(),
        partners: history.partners.iter().map(partner_stats).collect(),
        selected: history.selected_partner.as_ref().map(ToString::to_string),
    }
}

fn partner_stats(stats: &PartnerStats) -> v1::PartnerStats {
    v1::PartnerStats {
        partner: stats.id.to_string(),
        round_trip: Some(span(stats.avg_rtt)),
        successes: stats.success_count,
        failures: stats.fail_count,
        bytes: stats.total_bytes,
        hops: u32::from(stats.hops),
    }
}

fn read_partner_stats(stats: &v1::PartnerStats) -> Result<PartnerStats, Malformed> {
    Ok(PartnerStats {
        id: read_partner("partners.partner", &stats.partner)?,
        avg_rtt: length("partners.round_trip", stats.round_trip)?,
        success_count: stats.successes,
        fail_count: stats.failures,
        total_bytes: stats.bytes,
        hops: octet("partners.hops", stats.hops)?,
    })
}

pub fn read_history(history: v1::DestinationHistory) -> Result<DestinationHistory, Malformed> {
    Ok(DestinationHistory {
        dst: history.dst,
        partners: history.partners.iter().map(read_partner_stats).collect::<Result<_, _>>()?,
        selected_partner: history
            .selected
            .map(|partner| read_partner("selected", &partner))
            .transpose()?,
    })
}

pub fn refusal(refusal: &Refusal) -> Status {
    let (reason, code, details) = match refusal {
        Refusal::NotFound(id) => {
            (v1::ErrorReason::NoSuchMessage, Code::NotFound, vec![("id", id.to_string())])
        }
        Refusal::NoneAt(message::Name { area, number }) => (
            v1::ErrorReason::NoSuchMessage,
            Code::NotFound,
            vec![("area", area.to_string()), ("number", number.to_string())],
        ),
        Refusal::NotYours(id) => {
            (v1::ErrorReason::NotYours, Code::PermissionDenied, vec![("id", id.to_string())])
        }
        Refusal::WrongState(id) => {
            (v1::ErrorReason::WrongState, Code::FailedPrecondition, vec![("id", id.to_string())])
        }
        Refusal::NotAHandler => (v1::ErrorReason::NotAHandler, Code::PermissionDenied, Vec::new()),
        Refusal::Radiogram { id, why } => {
            let mut details = vec![("id", id.to_string())];
            if let Refused::ClaimedBy(by) = why {
                details.push(("handler", by.to_string()));
            }
            (radiogram_refused(*why), Code::FailedPrecondition, details)
        }
        Refusal::NoAttachment { id, index } => (
            v1::ErrorReason::NoSuchAttachment,
            Code::NotFound,
            vec![("id", id.to_string()), ("index", index.to_string())],
        ),
        Refusal::NextIdTaken { wanted, max } => (
            v1::ErrorReason::NextIdTaken,
            Code::FailedPrecondition,
            vec![("wanted", wanted.to_string()), ("max", max.to_string())],
        ),
        Refusal::DuplicateBid(bid) => {
            (v1::ErrorReason::DuplicateBid, Code::AlreadyExists, vec![("bid", bid.to_string())])
        }
        Refusal::TooLarge { size, limit } => (
            v1::ErrorReason::TooLarge,
            Code::ResourceExhausted,
            vec![("size", size.to_string()), ("limit", limit.to_string())],
        ),
        Refusal::AreaNotYours(area) => (
            v1::ErrorReason::AreaNotYours,
            Code::PermissionDenied,
            vec![("area", area.to_string())],
        ),
        Refusal::NotMakeable(area) => {
            (v1::ErrorReason::NotMakeable, Code::InvalidArgument, vec![("area", area.to_string())])
        }
        Refusal::AreaExists(area) => {
            (v1::ErrorReason::AreaExists, Code::AlreadyExists, vec![("area", area.to_string())])
        }
        Refusal::NoSuchArea(area) => {
            (v1::ErrorReason::NoSuchArea, Code::NotFound, vec![("area", area.to_string())])
        }
        Refusal::AreaNotEmpty(area) => (
            v1::ErrorReason::AreaNotEmpty,
            Code::FailedPrecondition,
            vec![("area", area.to_string())],
        ),
        Refusal::NotFiledIn(area) => (
            v1::ErrorReason::NotFiledIn,
            Code::FailedPrecondition,
            vec![("area", area.to_string())],
        ),
        Refusal::LastPlace(message::Name { area, number }) => (
            v1::ErrorReason::LastPlace,
            Code::FailedPrecondition,
            vec![("area", area.to_string()), ("number", number.to_string())],
        ),
    };
    let details: HashMap<String, String> =
        details.into_iter().map(|(name, value)| (name.to_owned(), value)).collect();
    let details = ErrorDetails::with_error_info(reason.as_str_name(), DOMAIN, details);
    Status::with_error_details(code, refusal.to_string(), details)
}

fn radiogram_refused(why: Refused) -> v1::ErrorReason {
    match why {
        Refused::TaggedAlready => v1::ErrorReason::TaggedAlready,
        Refused::NotARadiogram => v1::ErrorReason::NotARadiogram,
        Refused::NotWaiting => v1::ErrorReason::NotWaiting,
        Refused::ClaimedBy(_) => v1::ErrorReason::Claimed,
        Refused::NotClaimed => v1::ErrorReason::NotClaimed,
        Refused::NoDisposition => v1::ErrorReason::NoDisposition,
        Refused::Done => v1::ErrorReason::Done,
    }
}

fn refused(status: &Status) -> Option<Refusal> {
    let info = status.get_details_error_info().filter(|info| info.domain == DOMAIN)?;
    let said = |name: &str| info.metadata.get(name);
    let id = |name: &str| said(name)?.parse::<message::Id>().ok();
    let number = |name: &str| said(name)?.parse::<usize>().ok();
    let area = || said("area")?.parse::<message::Area>().ok();
    let place = || Some(message::Name { area: area()?, number: said("number")?.parse().ok()? });
    let radiogram = |why| Some(Refusal::Radiogram { id: id("id")?, why });
    match v1::ErrorReason::from_str_name(&info.reason)? {
        v1::ErrorReason::Unspecified => None,
        v1::ErrorReason::NoSuchMessage => match said("area") {
            Some(_) => Some(Refusal::NoneAt(place()?)),
            None => Some(Refusal::NotFound(id("id")?)),
        },
        v1::ErrorReason::NotYours => Some(Refusal::NotYours(id("id")?)),
        v1::ErrorReason::WrongState => Some(Refusal::WrongState(id("id")?)),
        v1::ErrorReason::NotAHandler => Some(Refusal::NotAHandler),
        v1::ErrorReason::TaggedAlready => radiogram(Refused::TaggedAlready),
        v1::ErrorReason::NotARadiogram => radiogram(Refused::NotARadiogram),
        v1::ErrorReason::NotWaiting => radiogram(Refused::NotWaiting),
        v1::ErrorReason::Claimed => {
            radiogram(Refused::ClaimedBy(station::Callsign::new(said("handler")?).ok()?))
        }
        v1::ErrorReason::NotClaimed => radiogram(Refused::NotClaimed),
        v1::ErrorReason::NoDisposition => radiogram(Refused::NoDisposition),
        v1::ErrorReason::Done => radiogram(Refused::Done),
        v1::ErrorReason::NoSuchAttachment => {
            Some(Refusal::NoAttachment { id: id("id")?, index: number("index")? })
        }
        v1::ErrorReason::NextIdTaken => {
            Some(Refusal::NextIdTaken { wanted: id("wanted")?, max: id("max")? })
        }
        v1::ErrorReason::DuplicateBid => {
            Some(Refusal::DuplicateBid(message::Bid::new(said("bid")?)?))
        }
        v1::ErrorReason::TooLarge => {
            Some(Refusal::TooLarge { size: number("size")?, limit: number("limit")? })
        }
        v1::ErrorReason::AreaNotYours => Some(Refusal::AreaNotYours(area()?)),
        v1::ErrorReason::NotMakeable => Some(Refusal::NotMakeable(area()?)),
        v1::ErrorReason::AreaExists => Some(Refusal::AreaExists(area()?)),
        v1::ErrorReason::NoSuchArea => Some(Refusal::NoSuchArea(area()?)),
        v1::ErrorReason::AreaNotEmpty => Some(Refusal::AreaNotEmpty(area()?)),
        v1::ErrorReason::NotFiledIn => Some(Refusal::NotFiledIn(area()?)),
        v1::ErrorReason::LastPlace => Some(Refusal::LastPlace(place()?)),
    }
}

pub fn error(status: Status) -> Error {
    match refused(&status) {
        Some(refusal) => Error::Refused(refusal),
        None => Error::Call(calls::Error::Refused(Box::new(status))),
    }
}

pub(crate) fn failed(error: calls::Error) -> Error {
    match error {
        calls::Error::Refused(status) => self::error(*status),
        calls::Error::NoReply(_) => Error::Call(error),
    }
}

pub(crate) fn replied<T>(reply: Result<T, Malformed>) -> Result<T, Error> {
    reply.map_err(Error::Malformed)
}
