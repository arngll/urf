// SPDX-License-Identifier: ISC

//! Forward engine — scheduling, TX queue building, and remote management.
//!
//! Coordinates with the message store (passed by reference, not owned) to
//! build transmit queues and process received messages. The send queue
//! (which messages need to go to which remotes) is stored in the SQLite
//! message database via `message::Handle::enqueue_and_mark_routed` and related
//! methods.

use crate::mail::filters::Filter as _;
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;

use crate::mail::fbb::proposal;

use crate::mail::fbb::proposal::Disposition;

use crate::mail::fbb::proposal::Kind;

use crate::mail::Attachment;
use crate::mail::Delivery;
use crate::mail::fbb::proposal::Proposal;
use crate::mail::filters;
use crate::mail::housekeeping;
use crate::mail::housekeeping::HousekeepingConfig;
use crate::mail::housekeeping::HousekeepingResult;
use crate::mail::r_line;
use crate::mail::routing;
use crate::mail::session::TxEntry;
use crate::mail::sysop::Hold;
use crate::store::message as message_store;
use crate::store::profile;
use crate::store::wp;
use urf::store::StoreError;
use urf::types::config::FilterResult;
use urf::types::config::ForwardRemoteConfig;
use urf::types::config::MailFilterConfig;
use urf::types::message;
use urf::types::station;

#[derive(Debug, thiserror::Error)]
pub(crate) enum Rejection {
    #[error("rejected by filter")]
    Filtered,
    #[error("duplicate BID: {0}")]
    DuplicateBid(message::Bid),
    #[error("{0}")]
    Store(StoreError),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Partner {
    pub config: Arc<ForwardRemoteConfig>,
    pub queued: usize,
}

impl From<StoreError> for Rejection {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::DuplicateBid(bid) => Self::DuplicateBid(bid),
            other => Self::Store(other),
        }
    }
}

struct Scheduled {
    config: Arc<ForwardRemoteConfig>,
    /// Countdown timer (decremented each tick, fires at 0).
    timer: Duration,
    reached: Option<Timestamp>,
}

/// The forwarding engine — manages scheduling and remote configuration.
pub struct ForwardEngine {
    local: station::Id,
    bbs: r_line::Bbs,
    horizon: r_line::Horizon,
    partners: Vec<Scheduled>,
    /// The routing table: which partner a message goes to.
    routes: routing::Routes,
    /// Message filter configuration for inbound forwarded messages.
    filters: MailFilterConfig,
    sysop: crate::mail::sysop::Address,
}

impl ForwardEngine {
    pub(crate) fn new(partners: Vec<ForwardRemoteConfig>, local: station::Id) -> Self {
        Self::with_routing(partners, local, routing::Settings::default())
    }

    pub(crate) fn with_routing(
        partners: Vec<ForwardRemoteConfig>,
        local: station::Id,
        settings: routing::Settings,
    ) -> Self {
        let settings = routing::Settings { local: Some(local.clone()), ..settings };
        let bbs = r_line::Bbs::of(local.operator(), settings.hierarchical_address.as_ref());
        let routes = routing::Routes::new(&partners, &settings);
        let partners = partners
            .into_iter()
            .map(|config| Scheduled {
                timer: config.fwd_interval.unwrap_or_default(),
                reached: None,
                config: Arc::new(config),
            })
            .collect();
        Self {
            local,
            bbs,
            horizon: {
                let lifetimes = urf::types::config::Lifetimes::default();
                r_line::Horizon::of(lifetimes.bid, lifetimes.max_age)
            },
            partners,
            routes,
            filters: MailFilterConfig::default(),
            sysop: crate::mail::sysop::Address::Mailbox,
        }
    }

    pub fn from_station_config(config: &urf::types::station::Config, local: station::Id) -> Self {
        match config.mail() {
            Some(mail) => Self {
                filters: mail.filters.clone(),
                sysop: crate::mail::sysop::Address::from_station_config(config),
                horizon: r_line::Horizon::of(mail.lifetimes.bid, mail.lifetimes.max_age),
                ..Self::with_routing(
                    mail.forward_remotes.clone(),
                    local,
                    routing::Settings {
                        hierarchical_address: mail.hierarchical_address.clone(),
                        four_char_continents: mail.four_char_continents,
                        forward_personal_to_many: mail.forward_personal_to_many,
                        ..Default::default()
                    },
                )
            },
            None => Self::new(Vec::new(), local),
        }
    }

    /// Number of configured remotes.
    pub(crate) fn remote_count(&self) -> usize {
        self.partners.len()
    }

    /// Called periodically (~60s). Decrements timers, returns station IDs ready to connect.
    pub(crate) fn timer_tick(&mut self, elapsed: Duration, now: Timestamp) -> Vec<station::Id> {
        let mut ready = Vec::new();
        for partner in &mut self.partners {
            let config = &partner.config;
            if !config.enabled {
                continue;
            }
            let Some(interval) = config.fwd_interval else { continue };
            if partner.timer > elapsed {
                partner.timer -= elapsed;
                continue;
            }
            partner.timer = interval;
            let in_band =
                config.fwd_times.is_empty() || config.fwd_times.iter().any(|b| b.admits(now));
            if in_band {
                ready.push(config.id.clone());
            }
        }
        ready
    }

    pub(crate) fn reverse_due(&self, remote: &station::Id, now: Timestamp) -> bool {
        let Some(partner) = self.find(remote) else {
            return false;
        };
        let config = &partner.config;
        let least = config.rev_fwd_interval.or(config.fwd_interval);
        config.enabled
            && config.reverse_flag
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
    pub(crate) fn route_new_message_with_profiles(
        &self,
        msg: &message::Header,
        wp: Option<&wp::Handle>,
        profiles: Option<&profile::Handle>,
        history: Option<&dyn routing::History>,
        store: &message_store::Handle,
        now: Timestamp,
    ) -> Result<Vec<station::Id>, StoreError> {
        let remote_ids = self.routes.for_message(msg, wp, profiles, history);
        // Queued and marked together, even where it is for nobody: a
        // message considered and found local is as done as one queued,
        // and either way the scan must not weigh it again.
        store.enqueue_and_mark_routed(msg.id, remote_ids.clone(), now)?;
        Ok(remote_ids)
    }

    /// Build the transmit queue for a remote. Reads bodies from the store.
    pub(crate) fn build_tx_queue(
        &self,
        remote: &station::Id,
        store: &message_store::Handle,
    ) -> Result<Vec<TxEntry>, StoreError> {
        let pending = store.pending_for_remote(remote)?;
        let mut queue = Vec::new();

        for msg_id in pending {
            let Some(header) = store.get_header(msg_id)? else { continue };

            // Skip killed/held messages
            if header.killed || header.held {
                continue;
            }

            let message::Destination::Station { to, at } = &header.dst else { continue };
            let body = r_line::stamp(
                store.read_body(msg_id)?.as_bytes(),
                header.created,
                msg_id,
                &self.bbs,
            );

            let proposal = proposal::Message {
                format: Kind::Binary,
                msg_type: header.msg_type,
                from: header.from.clone(),
                to: to.clone(),
                at_bbs: at.clone().or_else(|| message::At::new(remote.operator().as_str())),
                bid: header.bid.clone(),
                size: body.len(),
            };

            queue.push(TxEntry {
                proposal,
                msg_id,
                body,
                created: header.created,
                subject: header.subject.clone(),
            });
        }

        Ok(queue)
    }

    /// Decide a partner's proposals: one with a BID the store
    /// knows is declined, one the filters would throw away is declined,
    /// and everything else accepted.
    pub(crate) fn dispositions(
        &self,
        proposals: &[Proposal],
        store: &message_store::Handle,
    ) -> Vec<Disposition> {
        proposals
            .iter()
            .map(|prop| {
                let would_throw_away = match prop {
                    Proposal::Message(m) => {
                        self.filters.what_to_do(&filters::Message {
                            kind: m.msg_type,
                            from: &m.from.to_string(),
                            to: m.to.as_str(),
                            at: m.at_bbs.as_ref().map_or("", message::At::as_str),
                            bid: Some(&m.bid),
                            subject: "",
                            body: "",
                            length: m.size,
                        }) == FilterResult::Reject
                    }
                    Proposal::Encapsulated { .. } => false,
                };
                if would_throw_away {
                    return Disposition::Reject;
                }
                let bid = prop.bid();
                match store.has_bid(bid) {
                    Ok(true) => Disposition::Reject,
                    Ok(false) => Disposition::Accept,
                    Err(e) => {
                        log::warn!("BID check failed for {bid}: {e}; deferring");
                        Disposition::Defer
                    }
                }
            })
            .collect()
    }

    /// Receive a message from a forward partner. Creates it in the store.
    /// Returns the new message ID, or a [`Rejection`] (e.g., BID duplicate, rejected by filter).
    pub(crate) fn receive_message(
        &self,
        delivery: Delivery,
        store: &message_store::Handle,
        now: Timestamp,
    ) -> Result<message::Id, Rejection> {
        let Delivery { msg_type, from, dst, bid, subject, body, attachments } = delivery;
        let columns = dst.columns();
        let body_text = String::from_utf8_lossy(&body);
        let filter_result = self.filters.what_to_do(&filters::Message {
            kind: msg_type,
            from: &from.to_string(),
            to: &columns.to,
            at: &columns.at,
            bid: bid.as_ref(),
            subject: &subject,
            body: &body_text,
            length: body.len(),
        });

        if filter_result == FilterResult::Reject {
            log::info!("Forwarded message from {from} to {dst} rejected by filter");
            return Err(Rejection::Filtered);
        }

        let hold = self.why_hold(filter_result, &body, now);
        if let Some(why) = hold {
            log::info!("Forwarded message from {from} to {dst} held: {why}");
        }

        let header = message::New {
            msg_type,
            from,
            dst,
            bid,
            subject,
            created: now,
            attachments: attachments.iter().map(Attachment::descriptor).collect(),
            held: hold.is_some(),
        };

        let id = if attachments.is_empty() {
            store.create_message(header.clone(), &body_text)?
        } else {
            let data: Vec<Vec<u8>> = attachments.iter().map(|a| a.data.to_vec()).collect();
            store.create_message_with_attachments(header.clone(), &body_text, &data)?
        };
        if let Some(why) = hold {
            let (notice, text) = self.sysop.held(id, &header, why, now);
            store.create_message(notice, &text)?;
        }
        Ok(id)
    }

    fn why_hold(&self, filtered: FilterResult, body: &[u8], now: Timestamp) -> Option<Hold> {
        if filtered == FilterResult::Hold {
            return Some(Hold::Filter);
        }
        let ours = self.local.callsign();
        let passed = r_line::read(body).iter().filter(|hop| hop.callsign() == ours).count();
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

    /// Run housekeeping: expire old messages, purge killed, clean BIDs.
    pub(crate) fn run_housekeeping(
        &self,
        store: &message_store::Handle,
        config: &HousekeepingConfig,
        now: Timestamp,
    ) -> HousekeepingResult {
        let mut result = HousekeepingResult::default();

        // 1. Find and kill expired messages
        match store.all_headers().and_then(|headers| Ok((headers, store.queued()?))) {
            Ok((headers, queued)) => {
                let expiry = housekeeping::expire(&headers, &queued, config, now);
                for (report, text) in expiry.non_delivery_reports {
                    match store.create_message(report, &text) {
                        Ok(_) => result.non_delivery_reports += 1,
                        Err(e) => log::warn!("Housekeeping: non-delivery report: {e}"),
                    }
                }
                result.expired = expiry.ids.len();
                if !expiry.ids.is_empty()
                    && let Err(e) = store.kill_by_ids(&expiry.ids)
                {
                    log::warn!("Housekeeping: kill_by_ids failed: {e}");
                }
            }
            Err(e) => {
                log::warn!("Housekeeping: reading the headers and the send queue: {e}");
            }
        }

        // 2. Purge killed messages (removes headers + body files + send_queue entries)
        // 3. Expire old BIDs
        match store.run_housekeeping(config.bid, now) {
            Ok((purged, expired)) => {
                result.purged = purged.len();
                result.bids_removed = expired;
            }
            Err(e) => log::warn!("Housekeeping: purge and expiry failed: {e}"),
        }

        if let Some(logs) = &config.packet_logs {
            match prune_packet_logs(&logs.dir, logs.keep, now) {
                Ok(deleted) => result.old_logs_deleted = deleted,
                Err(e) => {
                    log::warn!("Housekeeping: pruning packet logs in {}: {e}", logs.dir.display());
                }
            }
        }

        let left = store.all_headers().unwrap_or_default();
        let said = format!("{result}\n\n{}", housekeeping::generate_traffic_report(&left));
        let (notice, text) = self.sysop.housekeeping(&said, now);
        if let Err(e) = store.create_message(notice, &text) {
            log::warn!("Housekeeping: report to the sysop: {e}");
        }

        result
    }

    // --- Display commands (FWD QUEUE / FWD SHOW) ---

    pub(crate) fn partners(
        &self,
        store: &message_store::Handle,
    ) -> Result<Vec<(station::Id, Partner)>, StoreError> {
        self.partners
            .iter()
            .map(|partner| {
                let id = &partner.config.id;
                let queued = store.pending_for_remote(id)?.len();
                Ok((id.clone(), Partner { config: partner.config.clone(), queued }))
            })
            .collect()
    }

    pub(crate) fn partner(
        &self,
        store: &message_store::Handle,
        remote: &station::Id,
    ) -> Result<Option<Partner>, StoreError> {
        let Some(partner) = self.find(remote) else { return Ok(None) };
        let queued = store.pending_for_remote(remote)?.len();
        Ok(Some(Partner { config: partner.config.clone(), queued }))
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

fn prune_packet_logs(
    dir: &std::path::Path,
    keep: jiff::SignedDuration,
    now: Timestamp,
) -> std::io::Result<usize> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let cutoff = std::time::SystemTime::from(now - keep);
    let mut deleted = 0;
    for entry in entries {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str) else { continue };
        if !(name.starts_with("PacketLog_") && name.ends_with(".log")) {
            continue;
        }
        if std::fs::metadata(&path)?.modified()? < cutoff {
            std::fs::remove_file(&path)?;
            deleted += 1;
        }
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests;
