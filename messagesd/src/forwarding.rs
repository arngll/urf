// SPDX-License-Identifier: ISC

//! Transmit queues, and the configuration of remotes.
//!
//! The message store is passed in by reference and is not owned here.
//! The send queue, which says which messages are waiting for which
//! remotes, is in the message store's SQLite database (see
//! `message::Handle::enqueue_and_mark_routed` and related methods).

use std::collections::BTreeSet;
use std::sync::Arc;

use bstr::BString;
use jiff::Timestamp;

use urf_forward::fbb::proposal;

use urf_forward::fbb::proposal::Kind;

use crate::delivery::{Rejection, Rules};
use crate::filters;
use crate::housekeeping::{self, Expiry};
use crate::r_line;
use crate::routing;
use crate::store::{self, message as message_store};
use crate::sysop::Hold;
use messagesd_client::delivery::Accepted;
use messagesd_client::forward::{Decision, HousekeepingResult, Partner};
use urf::station;
use urf_config::FilterResult;
use urf_config::ForwardRemoteConfig;
use urf_config::Lifetimes;
use urf_config::MailConfig;
use urf_forward::fbb::proposal::Proposal;
use urf_forward::session::TxEntry;
use urf_mail::Attachment;
use urf_mail::Caller;
use urf_mail::Delivery;
use urf_mail::Gateway;
use urf_mail::message;
use urf_store::StoreError;
use userd_client::profile;

struct Scheduled {
    config: Arc<ForwardRemoteConfig>,
    reached: Option<Timestamp>,
}

/// The remotes that mail is forwarded to, with their configuration.
pub struct Forwarding {
    local: station::Id,
    bbs: r_line::Bbs,
    horizon: r_line::Horizon,
    lifetimes: Lifetimes,
    partners: Vec<Scheduled>,
    /// The routing table: which partner a message goes to.
    routes: routing::Routes,
    rules: Rules,
}

impl Forwarding {
    pub(crate) fn new(mail: &MailConfig, local: station::Id, gateway: Option<Gateway>) -> Self {
        let lifetimes = mail.lifetimes.clone();
        Self {
            local,
            bbs: r_line::Bbs::of(local.operator(), mail.hierarchical_address.as_ref()),
            horizon: r_line::Horizon::of(lifetimes.bid, lifetimes.max_age),
            lifetimes,
            partners: mail
                .forward_remotes
                .iter()
                .map(|config| Scheduled { reached: None, config: Arc::new(config.clone()) })
                .collect(),
            routes: routing::Routes::new(mail, local, gateway),
            rules: Rules::of(mail, &local),
        }
    }

    pub(crate) fn reverse_due(&self, remote: &station::Id, now: Timestamp) -> bool {
        let Some(partner) = self.find(remote) else {
            return false;
        };
        let config = &partner.config;
        let Some(reverse) = config.reverse else {
            return false;
        };
        let least = reverse.interval.or(config.fwd_interval);
        config.enabled
            && match (partner.reached, least) {
                (Some(at), Some(least)) => at.checked_add(least).is_ok_and(|due| now >= due),
                _ => true,
            }
    }

    pub(crate) fn reached(&mut self, remote: &station::Id, now: Timestamp) {
        if let Some(partner) = self.partners.iter_mut().find(|p| p.config.id == *remote) {
            partner.reached = Some(now);
        }
    }

    /// Route a newly created message, consulting profiles and WP.
    pub(crate) async fn route_new_message_with_profiles(
        &self,
        msg: &message::Header,
        profiles: &profile::Handle,
        history: Option<&dyn routing::History>,
        store: &message_store::Handle,
        now: Timestamp,
    ) -> Result<Vec<station::Id>, routing::Error> {
        let remote_ids = self.routes.for_message(msg, profiles, history).await?;
        // We queue the message and mark it routed together, even when it
        // is for no remote.  A message found to be local is as finished
        // as a queued one, and the scan for unrouted messages must not
        // consider either of them again.
        store.enqueue_and_mark_routed(msg.id, remote_ids.clone(), now)?;
        Ok(remote_ids)
    }

    pub(crate) fn destinations(
        &self,
        msg_ids: &[message::Id],
        store: &message_store::Handle,
    ) -> Result<BTreeSet<BString>, StoreError> {
        let mut destinations = BTreeSet::new();
        for &msg_id in msg_ids {
            let Some(header) = store.get_header(msg_id)? else { continue };
            if let message::Destination::Station { to, at } = &header.dst {
                destinations.insert(self.routes.destination(to, at.as_ref()));
            }
        }
        Ok(destinations)
    }

    pub(crate) fn is_due(
        &self,
        remote: &station::Id,
        store: &message_store::Handle,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let Some(partner) = self.find(remote) else { return Ok(false) };
        Ok(!store.pending_for_partner(remote)?.is_empty()
            || (partner.config.abtp.is_none() && self.reverse_due(remote, now)))
    }

    /// Build the transmit queue for a remote. Reads bodies from the store.
    pub(crate) fn build_tx_queue(
        &self,
        remote: &station::Id,
        store: &message_store::Handle,
    ) -> Result<Vec<TxEntry>, store::Error> {
        let mut queue = Vec::new();

        for header in store.pending_for_partner(remote)? {
            let msg_id = header.id;
            let message::Destination::Station { to, at } = &header.dst else { continue };
            let body = r_line::stamp(&store.read_body(msg_id)?, header.created, msg_id, &self.bbs);

            let proposal = proposal::Message {
                format: Kind::Binary,
                header: proposal::Header {
                    msg_type: header.msg_type,
                    from: header.from.clone(),
                    to: to.clone(),
                    at_bbs: at.clone().or_else(|| message::At::new(remote.operator().as_str())),
                    bid: header.bid.clone(),
                },
                size: body.len(),
            };
            let attachments = header
                .attachments
                .iter()
                .enumerate()
                .map(|(index, attached)| {
                    let data = store.read_attachment(msg_id, index)?;
                    Ok(Attachment::new(attached.name.clone(), attached.content_type.clone(), data))
                })
                .collect::<Result<_, store::Error>>()?;

            queue.push(TxEntry {
                proposal,
                msg_id,
                body,
                created: header.created,
                subject: header.subject.clone(),
                attachments,
            });
        }

        Ok(queue)
    }

    /// Decide which of a partner's proposals to accept.  A proposal is
    /// declined if `Rules::accept` would throw the message away, the caller
    /// may not send it, or the store already knows its BID, and deferred if
    /// the store cannot be read.
    pub(crate) fn decide(
        &self,
        caller: Caller,
        proposals: &[Proposal],
        store: &message_store::Handle,
    ) -> Vec<Decision> {
        proposals
            .iter()
            .map(|prop| {
                let refused = match prop {
                    Proposal::Message(m) => {
                        let proposed = filters::Message {
                            kind: m.header.msg_type,
                            from: &m.header.from,
                            to: m.header.to.as_bstr(),
                            at: m
                                .header
                                .at_bbs
                                .as_ref()
                                .map(message::At::as_bstr)
                                .unwrap_or_default(),
                            bid: Some(&m.header.bid),
                            subject: Default::default(),
                            body: Default::default(),
                            length: m.size,
                        };
                        let dst = m.header.dst();
                        self.routes.admits(caller, &dst).is_err()
                            || self.rules.what_to_do(&proposed, &dst) == FilterResult::Reject
                    }
                    Proposal::Encapsulated { .. } => false,
                };
                if refused {
                    return Decision::Filtered;
                }
                let bid = prop.bid();
                match store.has_bid(bid) {
                    Ok(true) => Decision::KnownBid,
                    Ok(false) => Decision::Accept,
                    Err(e) => {
                        log::warn!("BID check failed for {:?}: {e}; deferring", bid.as_bstr());
                        Decision::Defer
                    }
                }
            })
            .collect()
    }

    pub(crate) fn submit(
        &self,
        delivery: &Delivery,
        store: &message_store::Handle,
        now: Timestamp,
    ) -> Result<Accepted, Rejection> {
        if !self.routes.has_gateway() && matches!(delivery.dst, message::Destination::Email(_)) {
            return Err(Rejection::NoGateway);
        }
        delivery.dst.may_be_sent(delivery.msg_type)?;
        self.accept(delivery, None, store, now)
    }

    /// Receive a message from a forward partner and create it in the store.
    /// Returns the new message ID, or a [`Rejection`] if, for example, its
    /// BID is a duplicate or a filter rejects it.
    pub(crate) fn receive_message(
        &self,
        delivery: &Delivery,
        store: &message_store::Handle,
        now: Timestamp,
    ) -> Result<Accepted, Rejection> {
        self.accept(delivery, None, store, now)
    }

    pub(crate) fn receive_from_internet(
        &self,
        delivery: &Delivery,
        store: &message_store::Handle,
        now: Timestamp,
    ) -> Result<Accepted, Rejection> {
        self.accept(delivery, Hold::from_internet(delivery.msg_type), store, now)
    }

    fn accept(
        &self,
        delivery: &Delivery,
        also: Option<Hold>,
        store: &message_store::Handle,
        now: Timestamp,
    ) -> Result<Accepted, Rejection> {
        let hold = self.traveled(&delivery.body, now).or(also);
        self.rules.accept(store, delivery, hold, now)
    }

    fn traveled(&self, body: &[u8], now: Timestamp) -> Option<Hold> {
        let ours = self.local.callsign();
        let passed =
            r_line::read(body).iter().filter(|hop| hop.callsign() == ours.as_str()).count();
        if passed > 1 {
            return Some(Hold::Looping);
        }
        match r_line::origin(body)? {
            Err(r_line::Unreadable) => Some(Hold::Undated),
            Ok(hop) => match self.horizon.dated(hop.at, now, r_line::ORIGIN_AHEAD_DAYS) {
                r_line::Dated::Ahead => Some(Hold::Ahead),
                r_line::Dated::TooOld => Some(Hold::TooOld),
                r_line::Dated::Taken => None,
            },
        }
    }

    pub(crate) fn horizon(&self) -> r_line::Horizon {
        self.horizon
    }

    /// Run housekeeping: expire old messages, purge killed ones, expire old
    /// BIDs, and report to the sysop.
    pub(crate) fn run_housekeeping(
        &self,
        store: &message_store::Handle,
        now: Timestamp,
    ) -> HousekeepingResult {
        let mut result = HousekeepingResult::default();

        // 1. Find and kill expired messages
        match store.expired(&housekeeping::lifetimes(&self.lifetimes, now)) {
            Ok(expired) => {
                let Expiry { ids, non_delivery_reports } = housekeeping::expire(&expired, now);
                let killed = ids.len();
                let reported = non_delivery_reports.len();
                match store.kill_and_report(ids, non_delivery_reports) {
                    Ok(()) => {
                        result.expired = killed;
                        result.non_delivery_reports = reported;
                    }
                    Err(e) => log::warn!("Housekeeping: killing {killed} expired messages: {e}"),
                }
            }
            Err(e) => {
                log::warn!("Housekeeping: reading the expired messages: {e}");
            }
        }

        // 2. Purge killed messages (removes headers + body files + send_queue entries)
        // 3. Expire old BIDs
        match store.run_housekeeping(housekeeping::days(self.lifetimes.bid), now) {
            Ok((purged, expired)) => {
                result.purged = purged.len();
                result.bids_removed = expired;
            }
            Err(e) => log::warn!("Housekeeping: purge and expiry failed: {e}"),
        }

        let left = store.traffic().unwrap_or_default();
        let said = format!("{result}\n\n{}", housekeeping::generate_traffic_report(&left));
        let (notice, text) = self.rules.sysop.housekeeping(&said, now);
        if let Err(e) = store.create_message(notice, &text) {
            log::warn!("Housekeeping: report to the sysop: {e}");
        }

        result
    }

    // --- Display commands (FWD QUEUE / FWD SHOW) ---

    pub(crate) fn partners(
        &self,
        store: &message_store::Handle,
    ) -> Result<Vec<Partner>, StoreError> {
        self.partners
            .iter()
            .map(|partner| {
                let id = partner.config.id;
                let queued = store.pending_for_partner(&id)?.len();
                Ok(Partner { id, queued })
            })
            .collect()
    }

    pub(crate) fn partner(
        &self,
        store: &message_store::Handle,
        remote: &station::Id,
    ) -> Result<Option<Partner>, StoreError> {
        let Some(partner) = self.find(remote) else { return Ok(None) };
        let queued = store.pending_for_partner(remote)?.len();
        Ok(Some(Partner { id: partner.config.id, queued }))
    }

    pub(crate) fn partner_id(&self, caller: &station::Id) -> Option<&station::Id> {
        self.find(caller)
            .or_else(|| self.partners.iter().find(|p| p.config.id.operator() == caller.operator()))
            .map(|partner| &partner.config.id)
    }

    fn find(&self, id: &station::Id) -> Option<&Scheduled> {
        self.partners.iter().find(|p| p.config.id == *id)
    }

    /// Get a reference to a remote's configuration.
    pub(crate) fn remote_config(&self, remote: &station::Id) -> Option<&Arc<ForwardRemoteConfig>> {
        self.find(remote).map(|partner| &partner.config)
    }
}

#[cfg(test)]
mod tests;
