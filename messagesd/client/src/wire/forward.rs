// SPDX-License-Identifier: ISC

use bytes::Bytes;
use messages_api::v1;
use urf::packet::wire::{Malformed, length, moment, span};
use urf::station;
use urf::time;
use urf_forward::fbb::proposal::{self, Kind, Proposal};
use urf_forward::fbb::sid::{Offer, SidFlags};
use urf_forward::session::TxEntry;
use urf_mail::caller::NotProved;
use urf_mail::message::{self, NotSendable};
use urf_mail::{Attachment, Caller, Delivery};
use userd_client::profile::Source;

use super::{
    count, delivered, destination, failed_after, ids, kind, read_addressee, read_bbs, read_bid,
    read_count, read_delivered, read_destination, read_failed, read_ids, read_kind,
    read_originator, read_partner,
};
use crate::delivery::{Accepted, Addressed, Unsent};
use crate::forward::{
    Called, Decision, Expired, HousekeepingResult, Partner, Queued, Queuing, Rejection, Removed,
    Unsendable,
};
use crate::fwd_history::Outcome;
use crate::{LARGEST, Refusal};

pub fn within_largest(delivery: &Delivery) -> Result<(), Refusal> {
    let attached = delivery.attachments.iter().map(|a| a.data.len());
    let size = attached.fold(delivery.body.len(), usize::saturating_add);
    if size > LARGEST {
        return Err(Refusal::TooLarge { size, limit: LARGEST });
    }
    Ok(())
}

fn attached(attachments: Vec<Attachment>) -> Vec<v1::NewAttachment> {
    attachments
        .into_iter()
        .map(|Attachment { name, content_type, data }| v1::NewAttachment {
            name: name.to_vec(),
            content_type,
            data: data.into(),
        })
        .collect()
}

fn read_attached(attachments: Vec<v1::NewAttachment>) -> Vec<Attachment> {
    attachments
        .into_iter()
        .map(|a| Attachment::new(a.name.into(), a.content_type, a.data))
        .collect()
}

pub fn delivery(delivery: Delivery) -> v1::Delivery {
    v1::Delivery {
        r#type: kind(delivery.msg_type).into(),
        from: delivery.from.to_bstring().into(),
        dst: Some(destination(&delivery.dst)),
        bid: delivery.bid.as_ref().map(|bid| bid.to_vec()),
        subject: delivery.subject.to_vec(),
        body: delivery.body.into(),
        attachments: attached(delivery.attachments),
    }
}

pub fn read_delivery(delivery: Option<v1::Delivery>) -> Result<Delivery, Malformed> {
    let delivery = delivery.ok_or_else(|| Malformed::absent("delivery"))?;
    let read = || {
        Ok(Delivery {
            msg_type: read_kind(delivery.r#type())?,
            from: read_originator("from", &delivery.from)?,
            dst: read_destination(delivery.dst)?,
            bid: delivery.bid.as_deref().map(read_bid).transpose()?,
            subject: delivery.subject.into(),
            body: Bytes::from(delivery.body),
            attachments: read_attached(delivery.attachments),
        })
    };
    read().map_err(|e: Malformed| e.within("delivery"))
}

pub fn accepted(accepted: Accepted) -> v1::Verdict {
    use v1::verdict::Verdict;
    let verdict = match accepted {
        Accepted::Stored(id) => Verdict::Stored(id.0),
        Accepted::Held(id) => Verdict::Held(id.0),
    };
    v1::Verdict { verdict: Some(verdict) }
}

pub fn rejected<E>(rejection: Rejection<E>) -> Result<v1::Verdict, E> {
    use v1::verdict::Verdict;
    let verdict = match rejection {
        Rejection::Filtered => Verdict::Filtered(v1::Filtered {}),
        Rejection::DuplicateBid(bid) => Verdict::DuplicateBid(bid.to_vec()),
        Rejection::Unsent(why) => Verdict::Unsent(unsent(&why)),
        Rejection::Store(e) => return Err(e),
    };
    Ok(v1::Verdict { verdict: Some(verdict) })
}

pub(crate) fn read_verdict(
    verdict: Option<v1::Verdict>,
) -> Result<Result<Accepted, Rejection>, Malformed> {
    use v1::verdict::Verdict;
    Ok(match verdict.and_then(|v| v.verdict).ok_or_else(|| Malformed::absent("verdict"))? {
        Verdict::Stored(id) => Ok(Accepted::Stored(message::Id(id))),
        Verdict::Held(id) => Ok(Accepted::Held(message::Id(id))),
        Verdict::Filtered(v1::Filtered {}) => Err(Rejection::Filtered),
        Verdict::Unsent(why) => Err(read_unsent(why)?.into()),
        Verdict::DuplicateBid(bid) => Err(Rejection::DuplicateBid(read_bid(&bid)?)),
    })
}

fn unsent(why: &Unsent) -> v1::Unsent {
    use v1::unsent::Why;
    let why = match why {
        Unsent::NoGateway => Why::NoGateway(v1::NoGateway {}),
        Unsent::NotSendable(NotSendable::NotACallsign(to)) => Why::NotACallsign(to.to_vec()),
        Unsent::NotSendable(NotSendable::NoArea(to)) => Why::NoArea(to.to_vec()),
        Unsent::NotProved(NotProved) => Why::NotProved(v1::NotProved {}),
        Unsent::Unanswered => Why::Unanswered(v1::Unanswered {}),
    };
    v1::Unsent { why: Some(why) }
}

fn read_unsent(unsent: v1::Unsent) -> Result<Unsent, Malformed> {
    use v1::unsent::Why;
    Ok(match unsent.why.ok_or_else(|| Malformed::absent("unsent"))? {
        Why::NoGateway(v1::NoGateway {}) => Unsent::NoGateway,
        Why::NotACallsign(to) => {
            NotSendable::NotACallsign(read_addressee("not_a_callsign", &to)?).into()
        }
        Why::NoArea(to) => NotSendable::NoArea(read_addressee("no_area", &to)?).into(),
        Why::NotProved(v1::NotProved {}) => NotProved.into(),
        Why::Unanswered(v1::Unanswered {}) => Unsent::Unanswered,
    })
}

pub(crate) fn address(
    asker: Caller,
    msg_type: message::Type,
    dst: &message::Destination,
) -> v1::AddressRequest {
    v1::AddressRequest {
        caller: caller(asker).into(),
        r#type: kind(msg_type).into(),
        dst: Some(destination(dst)),
    }
}

pub fn read_address(
    request: v1::AddressRequest,
) -> Result<(Caller, message::Type, message::Destination), Malformed> {
    let caller = read_caller(request.caller())?;
    Ok((caller, read_kind(request.r#type())?, read_destination(request.dst)?))
}

pub fn addressed(answer: Result<Addressed, Unsent>) -> v1::AddressReply {
    use v1::address_reply::Answer;
    let answer = match answer {
        Ok(Addressed { dst, home }) => {
            let home = home.map(|home| match home {
                Source::Profile => v1::HomeSource::Profile.into(),
                Source::WhitePages => v1::HomeSource::WhitePages.into(),
            });
            Answer::Addressed(v1::Addressed { dst: Some(destination(&dst)), home })
        }
        Err(why) => Answer::Unsent(unsent(&why)),
    };
    v1::AddressReply { answer: Some(answer) }
}

pub(crate) fn read_addressed(
    reply: v1::AddressReply,
) -> Result<Result<Addressed, Unsent>, Malformed> {
    use v1::address_reply::Answer;
    Ok(match reply.answer.ok_or_else(|| Malformed::absent("answer"))? {
        Answer::Addressed(addressed) => {
            let home = match addressed.home.map(|_| addressed.home()) {
                None => None,
                Some(v1::HomeSource::Unspecified) => return Err(Malformed::absent("home")),
                Some(v1::HomeSource::Profile) => Some(Source::Profile),
                Some(v1::HomeSource::WhitePages) => Some(Source::WhitePages),
            };
            Ok(Addressed { dst: read_destination(addressed.dst)?, home })
        }
        Answer::Unsent(why) => Err(read_unsent(why)?),
    })
}

fn format(kind: Kind) -> v1::ProposalFormat {
    match kind {
        Kind::Ascii => v1::ProposalFormat::Ascii,
        Kind::Binary => v1::ProposalFormat::Binary,
    }
}

fn read_format(kind: v1::ProposalFormat) -> Result<Kind, Malformed> {
    match kind {
        v1::ProposalFormat::Unspecified => Err(Malformed::absent("format")),
        v1::ProposalFormat::Ascii => Ok(Kind::Ascii),
        v1::ProposalFormat::Binary => Ok(Kind::Binary),
    }
}

fn proposed(message: &proposal::Message) -> v1::ProposedMessage {
    v1::ProposedMessage {
        format: format(message.format).into(),
        r#type: kind(message.header.msg_type).into(),
        from: message.header.from.to_bstring().into(),
        to: message.header.to.to_vec(),
        at: message.header.at_bbs.as_ref().map(|at| at.to_vec()).unwrap_or_default(),
        bid: message.header.bid.to_vec(),
        size: count(message.size),
    }
}

fn read_proposed(message: &v1::ProposedMessage) -> Result<proposal::Message, Malformed> {
    Ok(proposal::Message {
        format: read_format(message.format())?,
        header: proposal::Header {
            msg_type: read_kind(message.r#type())?,
            from: read_originator("from", &message.from)?,
            to: read_addressee("to", &message.to)?,
            at_bbs: read_bbs("at", &message.at)?,
            bid: read_bid(&message.bid)?,
        },
        size: read_count("size", message.size)?,
    })
}

pub(crate) fn proposal(proposal: &Proposal) -> v1::Proposal {
    use v1::proposal::Proposal as Wire;
    let proposal = match proposal {
        Proposal::Message(message) => Wire::Message(proposed(message)),
        Proposal::Encapsulated { bid, size, compressed_size } => {
            Wire::Encapsulated(v1::Encapsulated {
                bid: bid.to_vec(),
                size: count(*size),
                compressed_size: count(*compressed_size),
            })
        }
    };
    v1::Proposal { proposal: Some(proposal) }
}

fn read_proposal(proposal: v1::Proposal) -> Result<Proposal, Malformed> {
    use v1::proposal::Proposal as Wire;
    Ok(match proposal.proposal.ok_or_else(|| Malformed::absent("proposal"))? {
        Wire::Message(message) => Proposal::Message(read_proposed(&message)?),
        Wire::Encapsulated(v1::Encapsulated { bid, size, compressed_size }) => {
            Proposal::Encapsulated {
                bid: read_bid(&bid)?,
                size: read_count("size", size)?,
                compressed_size: read_count("compressed_size", compressed_size)?,
            }
        }
    })
}

pub(crate) fn caller(caller: Caller) -> v1::Caller {
    match caller {
        Caller::OverTheAir => v1::Caller::OverTheAir,
        Caller::Proved => v1::Caller::Proved,
        Caller::Unproved => v1::Caller::Unproved,
    }
}

pub fn read_caller(caller: v1::Caller) -> Result<Caller, Malformed> {
    match caller {
        v1::Caller::Unspecified => Err(Malformed::absent("caller")),
        v1::Caller::OverTheAir => Ok(Caller::OverTheAir),
        v1::Caller::Proved => Ok(Caller::Proved),
        v1::Caller::Unproved => Ok(Caller::Unproved),
    }
}

pub fn read_proposals(proposals: Vec<v1::Proposal>) -> Result<Vec<Proposal>, Malformed> {
    proposals
        .into_iter()
        .enumerate()
        .map(|(at, proposal)| {
            read_proposal(proposal).map_err(|e| e.within(&format!("proposals[{at}]")))
        })
        .collect()
}

pub fn decision(decision: Decision) -> v1::Decision {
    use v1::decision::Decision as Wire;
    let decision = match decision {
        Decision::Accept => Wire::Accept(v1::Accept {}),
        Decision::KnownBid => Wire::KnownBid(v1::KnownBid {}),
        Decision::Filtered => Wire::Filtered(v1::Filtered {}),
        Decision::Defer => Wire::Defer(v1::Defer {}),
    };
    v1::Decision { decision: Some(decision) }
}

pub(crate) fn read_decision(decision: v1::Decision) -> Result<Decision, Malformed> {
    use v1::decision::Decision as Wire;
    Ok(match decision.decision.ok_or_else(|| Malformed::absent("decision"))? {
        Wire::Accept(v1::Accept {}) => Decision::Accept,
        Wire::KnownBid(v1::KnownBid {}) => Decision::KnownBid,
        Wire::Filtered(v1::Filtered {}) => Decision::Filtered,
        Wire::Defer(v1::Defer {}) => Decision::Defer,
    })
}

pub fn outgoing(entry: TxEntry) -> v1::OutgoingMessage {
    v1::OutgoingMessage {
        id: entry.msg_id.0,
        proposal: Some(proposed(&entry.proposal)),
        body: entry.body,
        created: Some(time::wire_timestamp(entry.created)),
        subject: entry.subject.to_vec(),
        attachments: attached(entry.attachments),
    }
}

pub(crate) fn read_outgoing(message: v1::OutgoingMessage) -> Result<TxEntry, Malformed> {
    let proposal = message.proposal.ok_or_else(|| Malformed::absent("proposal"))?;
    Ok(TxEntry {
        proposal: read_proposed(&proposal).map_err(|e| e.within("proposal"))?,
        msg_id: message::Id(message.id),
        body: message.body,
        created: moment("created", message.created)?,
        subject: message.subject.into(),
        attachments: read_attached(message.attachments),
    })
}

pub(crate) fn session_ended(
    remote: &station::Id,
    messages: &[message::Id],
    outcome: Outcome,
) -> v1::EndSessionRequest {
    use v1::end_session_request::Outcome as Wire;
    let outcome = match outcome {
        Outcome::Delivered { rtt, bytes } => Wire::Delivered(delivered(rtt, bytes)),
        Outcome::Failed { rtt } => Wire::Failed(failed_after(rtt)),
    };
    v1::EndSessionRequest {
        partner: remote.to_string(),
        ids: ids(messages),
        outcome: Some(outcome),
    }
}

pub struct Ended {
    pub remote: station::Id,
    pub messages: Vec<message::Id>,
    pub outcome: Outcome,
}

pub fn read_session_ended(request: v1::EndSessionRequest) -> Result<Ended, Malformed> {
    use v1::end_session_request::Outcome as Wire;
    let outcome = match request.outcome.as_ref().ok_or_else(|| Malformed::absent("outcome"))? {
        Wire::Delivered(delivered) => read_delivered(delivered)?,
        Wire::Failed(failed) => read_failed(failed)?,
    };
    Ok(Ended {
        remote: read_partner("partner", &request.partner)?,
        messages: read_ids(request.ids),
        outcome,
    })
}

pub fn housekept(result: HousekeepingResult) -> v1::RunHousekeepingReply {
    use v1::run_housekeeping_reply::{Expiry, Removal};
    let expiry = match result.expired {
        Ok(Expired { messages, non_delivery_reports }) => Expiry::Expired(v1::Expired {
            messages: count(messages),
            non_delivery_reports: count(non_delivery_reports),
        }),
        Err(why) => Expiry::NotExpired(why),
    };
    let removal = match result.removed {
        Ok(Removed { messages, bids }) => {
            Removal::Removed(v1::Removed { messages: count(messages), bids: count(bids) })
        }
        Err(why) => Removal::NotRemoved(why),
    };
    v1::RunHousekeepingReply { expiry: Some(expiry), removal: Some(removal) }
}

pub(crate) fn read_housekept(
    reply: v1::RunHousekeepingReply,
) -> Result<HousekeepingResult, Malformed> {
    use v1::run_housekeeping_reply::{Expiry, Removal};
    let expired = match reply.expiry.ok_or_else(|| Malformed::absent("expiry"))? {
        Expiry::Expired(v1::Expired { messages, non_delivery_reports }) => Ok(Expired {
            messages: read_count("expired.messages", messages)?,
            non_delivery_reports: read_count("expired.non_delivery_reports", non_delivery_reports)?,
        }),
        Expiry::NotExpired(why) => Err(why),
    };
    let removed = match reply.removal.ok_or_else(|| Malformed::absent("removal"))? {
        Removal::Removed(v1::Removed { messages, bids }) => Ok(Removed {
            messages: read_count("removed.messages", messages)?,
            bids: read_count("removed.bids", bids)?,
        }),
        Removal::NotRemoved(why) => Err(why),
    };
    Ok(HousekeepingResult { expired, removed })
}

pub fn called(called: Called) -> v1::ForwardNowReply {
    use v1::forward_now_reply::Outcome;
    let outcome = match called {
        Called::Started => Outcome::Started(v1::CallStarted {}),
        Called::AlreadyForwarding => Outcome::AlreadyForwarding(v1::AlreadyForwarding {}),
        Called::NotAPartner => Outcome::NotAPartner(v1::NotAPartner {}),
        Called::Failed(why) => Outcome::Failed(v1::CallFailed { why }),
    };
    v1::ForwardNowReply { outcome: Some(outcome) }
}

pub fn read_called(reply: v1::ForwardNowReply) -> Result<Called, Malformed> {
    use v1::forward_now_reply::Outcome;
    match reply.outcome.ok_or_else(|| Malformed::absent("outcome"))? {
        Outcome::Started(v1::CallStarted {}) => Ok(Called::Started),
        Outcome::AlreadyForwarding(v1::AlreadyForwarding {}) => Ok(Called::AlreadyForwarding),
        Outcome::NotAPartner(v1::NotAPartner {}) => Ok(Called::NotAPartner),
        Outcome::Failed(v1::CallFailed { why }) => Ok(Called::Failed(why)),
    }
}

pub fn queuing(queuing: &Queuing) -> v1::QueueForReply {
    use v1::queue_for_reply::Outcome;
    let outcome = match queuing {
        Queuing::NotAPartner => Outcome::NotAPartner(v1::NotAPartner {}),
        Queuing::Queued(each) => {
            Outcome::Queued(v1::QueuedMessages { messages: each.iter().map(queued).collect() })
        }
    };
    v1::QueueForReply { outcome: Some(outcome) }
}

fn queued(queued: &Queued) -> v1::QueuedMessage {
    let outcome = match queued {
        Queued::Queued(_) => v1::QueuedOutcome::Queued,
        Queued::NotFound(_) => v1::QueuedOutcome::NotFound,
        Queued::Unsendable { why, .. } => match why {
            Unsendable::Killed => v1::QueuedOutcome::Killed,
            Unsendable::Held => v1::QueuedOutcome::Held,
            Unsendable::Done => v1::QueuedOutcome::Done,
            Unsendable::Claimed => v1::QueuedOutcome::Claimed,
            Unsendable::ToInternet => v1::QueuedOutcome::ToInternet,
        },
    };
    v1::QueuedMessage { id: queued.id().0, outcome: outcome.into() }
}

pub(crate) fn queue_for(remote: &station::Id, messages: &[message::Id]) -> v1::QueueForRequest {
    v1::QueueForRequest { partner: remote.to_string(), ids: ids(messages) }
}

pub fn read_queue_for(
    request: v1::QueueForRequest,
) -> Result<(station::Id, Vec<message::Id>), Malformed> {
    Ok((read_partner("partner", &request.partner)?, read_ids(request.ids)))
}

pub(crate) fn read_queuing(reply: v1::QueueForReply) -> Result<Queuing, Malformed> {
    use v1::queue_for_reply::Outcome;
    Ok(match reply.outcome.ok_or_else(|| Malformed::absent("outcome"))? {
        Outcome::NotAPartner(v1::NotAPartner {}) => Queuing::NotAPartner,
        Outcome::Queued(v1::QueuedMessages { messages }) => {
            Queuing::Queued(messages.iter().map(read_queued).collect::<Result<_, _>>()?)
        }
    })
}

fn read_queued(queued: &v1::QueuedMessage) -> Result<Queued, Malformed> {
    let id = message::Id(queued.id);
    let unsendable = |why| Queued::Unsendable { id, why };
    Ok(match queued.outcome() {
        v1::QueuedOutcome::Unspecified => return Err(Malformed::absent("outcome")),
        v1::QueuedOutcome::Queued => Queued::Queued(id),
        v1::QueuedOutcome::NotFound => Queued::NotFound(id),
        v1::QueuedOutcome::Killed => unsendable(Unsendable::Killed),
        v1::QueuedOutcome::Held => unsendable(Unsendable::Held),
        v1::QueuedOutcome::Done => unsendable(Unsendable::Done),
        v1::QueuedOutcome::Claimed => unsendable(Unsendable::Claimed),
        v1::QueuedOutcome::ToInternet => unsendable(Unsendable::ToInternet),
    })
}

pub fn offer(offer: &Offer) -> v1::Offer {
    let sid = offer.sid;
    v1::Offer {
        sid: Some(v1::SidFlags {
            blocked: sid.contains(SidFlags::BLOCKED),
            hierarchical: sid.contains(SidFlags::HIERARCHICAL),
            compressed: sid.contains(SidFlags::COMPRESSED),
            b1: sid.contains(SidFlags::B1),
            b2: sid.contains(SidFlags::B2),
            didadit: sid.contains(SidFlags::DIDADIT),
        }),
        open_for: Some(span(offer.open_for)),
        max_block_size: count(offer.max_block_size),
    }
}

pub(crate) fn read_offer(offer: v1::Offer) -> Result<Offer, Malformed> {
    let sid = offer.sid.ok_or_else(|| Malformed::absent("sid"))?;
    let mut flags = SidFlags::empty();
    flags.set(SidFlags::BLOCKED, sid.blocked);
    flags.set(SidFlags::HIERARCHICAL, sid.hierarchical);
    flags.set(SidFlags::COMPRESSED, sid.compressed);
    flags.set(SidFlags::B1, sid.b1);
    flags.set(SidFlags::B2, sid.b2);
    flags.set(SidFlags::DIDADIT, sid.didadit);
    Ok(Offer {
        sid: flags,
        open_for: length("open_for", offer.open_for)?,
        max_block_size: read_count("max_block_size", offer.max_block_size)?,
    })
}

pub(crate) fn read_listed(listed: &v1::Partner) -> Result<Partner, Malformed> {
    Ok(Partner {
        id: read_partner("partner", &listed.partner)?,
        queued: read_count("queued", listed.queued)?,
    })
}
