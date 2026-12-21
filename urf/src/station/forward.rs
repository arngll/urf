// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use jiff::Timestamp;
use station_api::v1;
use tokio::sync::mpsc;
use tonic::transport::Channel;

use super::Error;
use crate::config::Config;
use crate::mail::Delivery;
use crate::mail::fbb::proposal::{self, Disposition, Kind, Proposal};
use crate::mail::fbb::sid::{Offer, SidFlags};
use crate::mail::forward::{
    Called, Command, Handle, HousekeepingResult, Partner, Queued, Queuing, Rejection,
};
use crate::mail::session::TxEntry;
use crate::types::fwd_history::Outcome;
use crate::types::{message, station};

const COMMANDS: usize = 16;

fn malformed(what: &'static str) -> Error {
    Error::Malformed(what)
}

pub fn address(id: station::Id) -> v1::Address {
    v1::Address { callsign: id.callsign().to_string(), ssid: u32::from(u8::from(id.ssid())) }
}

pub fn station(address: Option<v1::Address>) -> Result<station::Id, Error> {
    let address = address.ok_or(malformed("station"))?;
    let text = match address.ssid {
        0 => address.callsign,
        ssid => format!("{}-{ssid}", address.callsign),
    };
    station::Id::parse(&text).map_err(|_| malformed("station"))
}

pub fn message_type(kind: message::Type) -> v1::MessageType {
    match kind {
        message::Type::Personal => v1::MessageType::Personal,
        message::Type::Bulletin => v1::MessageType::Bulletin,
        message::Type::Traffic => v1::MessageType::Traffic,
    }
}

pub fn read_message_type(kind: v1::MessageType) -> Result<message::Type, Error> {
    match kind {
        v1::MessageType::Unspecified => Err(malformed("message type")),
        v1::MessageType::Personal => Ok(message::Type::Personal),
        v1::MessageType::Bulletin => Ok(message::Type::Bulletin),
        v1::MessageType::Traffic => Ok(message::Type::Traffic),
    }
}

fn bid(text: &str) -> Result<message::Bid, Error> {
    message::Bid::new(text).ok_or(malformed("BID"))
}

fn length(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

fn wide(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn timestamp(at: Timestamp) -> prost_types::Timestamp {
    prost_types::Timestamp { seconds: at.as_second(), nanos: at.subsec_nanosecond() }
}

fn read_timestamp(at: Option<prost_types::Timestamp>) -> Result<Timestamp, Error> {
    let at = at.ok_or(malformed("time"))?;
    Timestamp::new(at.seconds, at.nanos).map_err(|_| malformed("time"))
}

fn duration(d: Duration) -> prost_types::Duration {
    prost_types::Duration {
        seconds: i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        nanos: i32::try_from(d.subsec_nanos()).unwrap_or(0),
    }
}

fn read_duration(d: Option<prost_types::Duration>) -> Result<Duration, Error> {
    let d = d.ok_or(malformed("duration"))?;
    let seconds = u64::try_from(d.seconds).map_err(|_| malformed("duration"))?;
    let nanos = u32::try_from(d.nanos).map_err(|_| malformed("duration"))?;
    Ok(Duration::new(seconds, nanos))
}

pub fn delivery(delivery: &Delivery) -> v1::Delivery {
    let dst = delivery.dst.columns();
    v1::Delivery {
        r#type: message_type(delivery.msg_type).into(),
        from: delivery.from.to_string(),
        to: dst.to,
        at: dst.at,
        bid: delivery.bid.as_ref().map(ToString::to_string).unwrap_or_default(),
        subject: delivery.subject.clone(),
        body: delivery.body.to_vec(),
        attachments: delivery
            .attachments
            .iter()
            .map(|a| v1::Attachment {
                name: a.name.clone(),
                content_type: a.content_type.clone(),
                data: a.data.to_vec(),
            })
            .collect(),
    }
}

pub fn read_delivery(delivery: v1::Delivery) -> Result<Delivery, Error> {
    Ok(Delivery {
        msg_type: read_message_type(delivery.r#type())?,
        from: delivery.from.into(),
        dst: message::Columns { to: delivery.to, at: delivery.at }.into(),
        bid: (!delivery.bid.is_empty()).then(|| bid(&delivery.bid)).transpose()?,
        subject: delivery.subject,
        body: Bytes::from(delivery.body),
        attachments: delivery
            .attachments
            .into_iter()
            .map(|a| crate::mail::Attachment::new(a.name, a.content_type, a.data))
            .collect(),
    })
}

fn format(kind: Kind) -> v1::Format {
    match kind {
        Kind::Ascii => v1::Format::Ascii,
        Kind::Binary => v1::Format::Binary,
    }
}

fn read_format(kind: v1::Format) -> Result<Kind, Error> {
    match kind {
        v1::Format::Unspecified => Err(malformed("format")),
        v1::Format::Ascii => Ok(Kind::Ascii),
        v1::Format::Binary => Ok(Kind::Binary),
    }
}

pub fn proposed(message: &proposal::Message) -> v1::ProposedMessage {
    v1::ProposedMessage {
        format: format(message.format).into(),
        r#type: message_type(message.header.msg_type).into(),
        from: message.header.from.to_string(),
        to: message.header.to.to_string(),
        at: message.header.at_bbs.as_ref().map(ToString::to_string).unwrap_or_default(),
        bid: message.header.bid.to_string(),
        size: wide(message.size),
    }
}

pub fn read_proposed(message: v1::ProposedMessage) -> Result<proposal::Message, Error> {
    Ok(proposal::Message {
        format: read_format(message.format())?,
        header: proposal::Header {
            msg_type: read_message_type(message.r#type())?,
            from: message.from.into(),
            to: message.to.into(),
            at_bbs: message::At::new(&message.at),
            bid: bid(&message.bid)?,
        },
        size: length(message.size),
    })
}

pub fn proposal(proposal: &Proposal) -> v1::Proposal {
    let proposal = match proposal {
        Proposal::Message(message) => v1::proposal::Proposal::Message(proposed(message)),
        Proposal::Encapsulated { bid, size, compressed_size } => {
            v1::proposal::Proposal::Encapsulated(v1::Encapsulated {
                bid: bid.to_string(),
                size: wide(*size),
                compressed_size: wide(*compressed_size),
            })
        }
    };
    v1::Proposal { proposal: Some(proposal) }
}

pub fn read_proposal(proposal: v1::Proposal) -> Result<Proposal, Error> {
    match proposal.proposal.ok_or(malformed("proposal"))? {
        v1::proposal::Proposal::Message(message) => Ok(Proposal::Message(read_proposed(message)?)),
        v1::proposal::Proposal::Encapsulated(e) => Ok(Proposal::Encapsulated {
            bid: bid(&e.bid)?,
            size: length(e.size),
            compressed_size: length(e.compressed_size),
        }),
    }
}

pub fn disposition(disposition: &Disposition) -> v1::Disposition {
    use v1::disposition::Disposition as D;
    let disposition = match disposition {
        Disposition::Accept => D::Accept(v1::Accept {}),
        Disposition::Reject => D::Reject(v1::Reject {}),
        Disposition::Defer => D::Defer(v1::Defer {}),
        Disposition::Restart(offset) => D::Restart(wide(*offset)),
    };
    v1::Disposition { disposition: Some(disposition) }
}

pub fn read_disposition(disposition: v1::Disposition) -> Result<Disposition, Error> {
    use v1::disposition::Disposition as D;
    match disposition.disposition.ok_or(malformed("disposition"))? {
        D::Accept(_) => Ok(Disposition::Accept),
        D::Reject(_) => Ok(Disposition::Reject),
        D::Defer(_) => Ok(Disposition::Defer),
        D::Restart(offset) => Ok(Disposition::Restart(length(offset))),
    }
}

pub fn tx_entry(entry: &TxEntry) -> v1::TxEntry {
    v1::TxEntry {
        proposal: Some(proposed(&entry.proposal)),
        message: entry.msg_id.0,
        body: entry.body.clone(),
        created: Some(timestamp(entry.created)),
        subject: entry.subject.clone(),
    }
}

pub fn read_tx_entry(entry: v1::TxEntry) -> Result<TxEntry, Error> {
    Ok(TxEntry {
        proposal: read_proposed(entry.proposal.ok_or(malformed("proposal"))?)?,
        msg_id: message::Id(entry.message),
        body: entry.body,
        created: read_timestamp(entry.created)?,
        subject: entry.subject,
    })
}

pub fn session_ended(
    remote: station::Id,
    destinations: &[message::At],
    outcome: Outcome,
) -> v1::SessionEndedRequest {
    use v1::session_ended_request::Outcome as O;
    let (rtt, outcome) = match outcome {
        Outcome::Delivered { rtt, bytes } => (rtt, O::Delivered(bytes)),
        Outcome::Failed { rtt } => (rtt, O::Failed(v1::Failed {})),
    };
    v1::SessionEndedRequest {
        remote: Some(address(remote)),
        destinations: destinations.iter().map(ToString::to_string).collect(),
        rtt: Some(duration(rtt)),
        outcome: Some(outcome),
    }
}

pub fn read_session_ended(
    request: v1::SessionEndedRequest,
) -> Result<(station::Id, Vec<message::At>, Outcome), Error> {
    use v1::session_ended_request::Outcome as O;
    let rtt = read_duration(request.rtt)?;
    let outcome = match request.outcome.ok_or(malformed("outcome"))? {
        O::Delivered(bytes) => Outcome::Delivered { rtt, bytes },
        O::Failed(_) => Outcome::Failed { rtt },
    };
    let destinations = request
        .destinations
        .iter()
        .map(|at| message::At::new(at).ok_or(malformed("destination")))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((station(request.remote)?, destinations, outcome))
}

pub fn housekept(result: &HousekeepingResult) -> v1::RunHousekeepingReply {
    v1::RunHousekeepingReply {
        expired: wide(result.expired),
        purged: wide(result.purged),
        bids_removed: wide(result.bids_removed),
        old_logs_deleted: wide(result.old_logs_deleted),
        non_delivery_reports: wide(result.non_delivery_reports),
    }
}

fn read_housekept(reply: &v1::RunHousekeepingReply) -> HousekeepingResult {
    HousekeepingResult {
        expired: length(reply.expired),
        purged: length(reply.purged),
        bids_removed: length(reply.bids_removed),
        old_logs_deleted: length(reply.old_logs_deleted),
        non_delivery_reports: length(reply.non_delivery_reports),
    }
}

pub fn called(called: Called) -> v1::forward_now_reply::Called {
    use v1::forward_now_reply::Called as C;
    match called {
        Called::Started => C::Started,
        Called::AlreadyForwarding => C::AlreadyForwarding,
        Called::NotAPartner => C::NotAPartner,
        Called::Failed => C::Failed,
    }
}

fn read_called(called: v1::forward_now_reply::Called) -> Called {
    use v1::forward_now_reply::Called as C;
    match called {
        C::Started => Called::Started,
        C::AlreadyForwarding => Called::AlreadyForwarding,
        C::NotAPartner => Called::NotAPartner,
        C::Unspecified | C::Failed => Called::Failed,
    }
}

pub fn queuing(queuing: &Queuing) -> v1::QueueForReply {
    use v1::queue_for_reply::Outcome as O;
    let outcome = match queuing {
        Queuing::NotAPartner => O::NotAPartner(v1::NotAPartner {}),
        Queuing::Queued(each) => O::Queued(v1::QueuedList {
            messages: each
                .iter()
                .map(|queued| match queued {
                    Queued::Queued(id) => v1::Queued { message: id.0, found: true },
                    Queued::NotFound(id) => v1::Queued { message: id.0, found: false },
                })
                .collect(),
        }),
    };
    v1::QueueForReply { outcome: Some(outcome) }
}

fn read_queuing(reply: v1::QueueForReply) -> Result<Queuing, Error> {
    use v1::queue_for_reply::Outcome as O;
    match reply.outcome.ok_or(malformed("queuing"))? {
        O::NotAPartner(_) => Ok(Queuing::NotAPartner),
        O::Queued(list) => Ok(Queuing::Queued(
            list.messages
                .into_iter()
                .map(|queued| {
                    let id = message::Id(queued.message);
                    if queued.found { Queued::Queued(id) } else { Queued::NotFound(id) }
                })
                .collect(),
        )),
    }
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
        open_for: Some(duration(offer.open_for)),
    }
}

fn read_offer(offer: v1::Offer) -> Result<Offer, Error> {
    let sid = offer.sid.ok_or(malformed("SID"))?;
    let mut flags = SidFlags::empty();
    flags.set(SidFlags::BLOCKED, sid.blocked);
    flags.set(SidFlags::HIERARCHICAL, sid.hierarchical);
    flags.set(SidFlags::COMPRESSED, sid.compressed);
    flags.set(SidFlags::B1, sid.b1);
    flags.set(SidFlags::B2, sid.b2);
    flags.set(SidFlags::DIDADIT, sid.didadit);
    Ok(Offer { sid: flags, open_for: read_duration(offer.open_for)? })
}

pub fn rejection(rejection: &Rejection) -> Option<v1::receive_message_reply::Rejection> {
    match rejection {
        Rejection::Filtered => Some(v1::receive_message_reply::Rejection::Filtered),
        Rejection::DuplicateBid(_) => Some(v1::receive_message_reply::Rejection::DuplicateBid),
        Rejection::Store(_) => None,
    }
}

type Client = v1::forward_client::ForwardClient<Channel>;

struct Bridge {
    client: Client,
    config: Arc<Config>,
}

impl Bridge {
    fn partner(&self, remote: &station::Id, queued: u64) -> Option<Partner> {
        let mail = self.config.mail()?;
        let config = mail.forward_remotes.iter().find(|p| p.id == *remote)?;
        Some(Partner { config: Arc::new(config.clone()), queued: length(queued) })
    }

    async fn receive(
        &mut self,
        delivery: &Delivery,
    ) -> Result<Result<message::Id, Rejection>, Error> {
        use v1::receive_message_reply::{Outcome, Rejection as R};
        let request = v1::ReceiveMessageRequest { delivery: Some(self::delivery(delivery)) };
        let reply = self.client.receive_message(request).await?.into_inner();
        match reply.outcome.ok_or(malformed("outcome"))? {
            Outcome::Stored(id) => Ok(Ok(message::Id(id))),
            Outcome::Rejected(rejected) => match R::try_from(rejected) {
                Ok(R::Filtered) => Ok(Err(Rejection::Filtered)),
                Ok(R::DuplicateBid) => {
                    let bid = delivery.bid.clone().ok_or(malformed("BID"))?;
                    Ok(Err(Rejection::DuplicateBid(bid)))
                }
                Ok(R::Unspecified) | Err(_) => Err(malformed("rejection")),
            },
        }
    }

    async fn dispositions(&mut self, proposals: &[Proposal]) -> Result<Vec<Disposition>, Error> {
        let request =
            v1::DispositionsRequest { proposals: proposals.iter().map(proposal).collect() };
        let reply = self.client.dispositions(request).await?.into_inner();
        reply.dispositions.into_iter().map(read_disposition).collect()
    }

    fn remote(remote: station::Id) -> v1::PartnerRequest {
        v1::PartnerRequest { remote: Some(address(remote)) }
    }

    async fn partners(&mut self) -> Result<Vec<(station::Id, Partner)>, Error> {
        let reply = self.client.partners(v1::PartnersRequest {}).await?.into_inner();
        let mut partners = Vec::new();
        for listed in reply.partners {
            let remote = station(listed.remote)?;
            if let Some(partner) = self.partner(&remote, listed.queued) {
                partners.push((remote, partner));
            }
        }
        Ok(partners)
    }

    async fn one_partner(&mut self, remote: station::Id) -> Result<Option<Partner>, Error> {
        let reply = self.client.partner(Self::remote(remote)).await?.into_inner();
        Ok(reply.partner.and_then(|listed| self.partner(&remote, listed.queued)))
    }

    async fn tx_queue(&mut self, remote: station::Id) -> Result<Vec<TxEntry>, Error> {
        let reply = self.client.tx_queue(Self::remote(remote)).await?.into_inner();
        reply.entries.into_iter().map(read_tx_entry).collect()
    }

    async fn offered(&mut self, remote: station::Id) -> Result<Option<Offer>, Error> {
        let reply = self.client.offer(Self::remote(remote)).await?.into_inner();
        reply.offer.map(read_offer).transpose()
    }

    async fn queue_for(
        &mut self,
        remote: station::Id,
        messages: &[message::Id],
    ) -> Result<Queuing, Error> {
        let request = v1::QueueForRequest {
            remote: Some(address(remote)),
            messages: messages.iter().map(|id| id.0).collect(),
        };
        read_queuing(self.client.queue_for(request).await?.into_inner())
    }

    async fn serve(&mut self, command: Command) -> Result<(), Error> {
        match command {
            Command::ReceiveMessage { delivery, reply } => {
                let _ = reply.send(self.receive(&delivery).await?);
            }
            Command::Dispositions { proposals, reply } => {
                let _ = reply.send(self.dispositions(&proposals).await?);
            }
            Command::RoutePending { reply } => {
                let routed = self.client.route_pending(v1::RoutePendingRequest {}).await?;
                let _ = reply.send(length(routed.into_inner().routed));
            }
            Command::ConfirmSent { msg_id, remote } => {
                let request =
                    v1::ConfirmSentRequest { message: msg_id.0, remote: Some(address(remote)) };
                self.client.confirm_sent(request).await?;
            }
            Command::RunHousekeeping { reply } => {
                let done = self.client.run_housekeeping(v1::RunHousekeepingRequest {}).await?;
                let _ = reply.send(read_housekept(&done.into_inner()));
            }
            Command::Partners { reply } => {
                let _ = reply.send(Ok(self.partners().await?));
            }
            Command::Partner { remote, reply } => {
                let _ = reply.send(Ok(self.one_partner(remote).await?));
            }
            Command::TxQueue { remote, reply } => {
                let _ = reply.send(Ok(self.tx_queue(remote).await?));
            }
            Command::Reached { remote } => {
                self.client.reached(Self::remote(remote)).await?;
            }
            Command::SessionEnded { remote, destinations, outcome, reply } => {
                let request = session_ended(remote, &destinations, outcome);
                self.client.session_ended(request).await?;
                let _ = reply.send(());
            }
            Command::Offer { remote, reply } => {
                let _ = reply.send(self.offered(remote).await?);
            }
            Command::ForwardNow { remote, reply } => {
                let answered = self.client.forward_now(Self::remote(remote)).await?;
                let _ = reply.send(read_called(answered.into_inner().called()));
            }
            Command::QueueFor { remote, msg_ids, reply } => {
                let _ = reply.send(Ok(self.queue_for(remote, &msg_ids).await?));
            }
            Command::Reroute { reply } => {
                let routed = self.client.reroute(v1::RerouteRequest {}).await?;
                let _ = reply.send(Ok(length(routed.into_inner().routed)));
            }
            Command::IsPartner { remote, reply } => {
                let answered = self.client.is_partner(Self::remote(remote)).await?;
                let _ = reply.send(answered.into_inner().partner);
            }
        }
        Ok(())
    }
}

pub fn spawn(channel: Channel, config: Arc<Config>) -> Handle {
    let (commands, mut received) = mpsc::channel(COMMANDS);
    let mut bridge = Bridge { client: Client::new(channel), config };
    tokio::spawn(async move {
        while let Some(command) = received.recv().await {
            if let Err(e) = bridge.serve(command).await {
                log::warn!("forwarding through stationd: {e}");
            }
        }
    });
    Handle::new(commands)
}
