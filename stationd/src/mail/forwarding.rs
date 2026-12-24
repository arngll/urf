// SPDX-License-Identifier: ISC

//! Scheduling of forward sessions, transmit queues, and the configuration
//! of remotes.
//!
//! The message store is passed in by reference and is not owned here.
//! The send queue, which says which messages are waiting for which
//! remotes, is in the message store's SQLite database (see
//! `message::Handle::enqueue_and_mark_routed` and related methods).

use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;

use urf::mail::fbb::proposal;

use urf::mail::fbb::proposal::Disposition;

use urf::mail::fbb::proposal::Kind;

use crate::mail::housekeeping;
use crate::mail::housekeeping::HousekeepingConfig;
use crate::mail::r_line;
use crate::mail::routing;
use messagesd_client::delivery::{Accepted, Taking};
use messagesd_client::message as message_store;
use urf::config::FilterResult;
use urf::config::ForwardRemoteConfig;
use urf::config::MailFilterConfig;
use urf::mail::Delivery;
use urf::mail::fbb::proposal::Proposal;
use urf::mail::filters;
use urf::mail::forward::{HousekeepingResult, Partner, Rejection};
use urf::mail::session::TxEntry;
use urf::mail::sysop::Hold;
use urf::store::StoreError;
use urf::store::profile;
use urf::store::wp;
use urf::types::message;
use urf::types::station;

struct Scheduled {
    config: Arc<ForwardRemoteConfig>,
    /// Countdown timer (decremented each tick, fires at 0).
    timer: Duration,
    reached: Option<Timestamp>,
}

/// The remotes that mail is forwarded to, with their configuration and
/// timers.
pub struct Forwarding {
    local: station::Id,
    bbs: r_line::Bbs,
    horizon: r_line::Horizon,
    partners: Vec<Scheduled>,
    /// The routing table: which partner a message goes to.
    routes: routing::Routes,
    /// Message filter configuration for inbound forwarded messages.
    filters: MailFilterConfig,
    sysop: urf::mail::sysop::Address,
}

impl Forwarding {
    pub(crate) fn new(partners: Vec<ForwardRemoteConfig>, local: station::Id) -> Self {
        Self::with_routing(partners, local, routing::Settings::default())
    }

    pub(crate) fn with_routing(
        partners: Vec<ForwardRemoteConfig>,
        local: station::Id,
        settings: routing::Settings,
    ) -> Self {
        let settings = routing::Settings { local: Some(local), ..settings };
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
                let lifetimes = urf::config::Lifetimes::default();
                r_line::Horizon::of(lifetimes.bid, lifetimes.max_age)
            },
            partners,
            routes,
            filters: MailFilterConfig::default(),
            sysop: urf::mail::sysop::Address::Mailbox,
        }
    }

    pub fn from_station_config(config: &urf::config::Config, local: station::Id) -> Self {
        match config.mail() {
            Some(mail) => Self {
                filters: mail.filters.clone(),
                sysop: urf::mail::sysop::Address::from_station_config(config),
                horizon: r_line::Horizon::of(mail.lifetimes.bid, mail.lifetimes.max_age),
                ..Self::with_routing(
                    mail.forward_remotes.clone(),
                    local,
                    routing::Settings {
                        hierarchical_address: mail.hierarchical_address.clone(),
                        continents: mail.continents,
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

    /// Subtract `elapsed` from each remote's timer, and return the
    /// remotes that are due for a session.  The forward task calls this
    /// about every 60 seconds.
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
                ready.push(config.id);
            }
        }
        ready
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
        // We queue the message and mark it routed together, even when it
        // is for no remote.  A message found to be local is as finished
        // as a queued one, and the scan for unrouted messages must not
        // consider either of them again.
        store.enqueue_and_mark_routed(msg.id, &remote_ids, now)?;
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
                header: proposal::Header {
                    msg_type: header.msg_type,
                    from: header.from.clone(),
                    to: to.clone(),
                    at_bbs: at.clone().or_else(|| message::At::new(remote.operator().as_str())),
                    bid: header.bid.clone(),
                },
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

    /// Decide which of a partner's proposals to accept.  A proposal is
    /// declined if the filters would throw the message away or the store
    /// already knows its BID, and deferred if the store cannot be read.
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
                            kind: m.header.msg_type,
                            from: &m.header.from.to_string(),
                            to: m.header.to.as_str(),
                            at: m.header.at_bbs.as_ref().map_or("", message::At::as_str),
                            bid: Some(&m.header.bid),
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

    /// Receive a message from a forward partner and create it in the store.
    /// Returns the new message ID, or a [`Rejection`] if, for example, its
    /// BID is a duplicate or a filter rejects it.
    pub(crate) fn receive_message(
        &self,
        delivery: Delivery,
        store: &message_store::Handle,
        now: Timestamp,
    ) -> Result<message::Id, Rejection> {
        let traveled = self.traveled(&delivery.body, now);
        let taking = Taking { store, filters: &self.filters, sysop: &self.sysop };
        taking.accept(delivery, traveled, now).map(Accepted::id)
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
    /// BIDs, prune the packet logs, and report to the sysop.
    pub(crate) fn run_housekeeping(
        &self,
        store: &message_store::Handle,
        config: &HousekeepingConfig,
        now: Timestamp,
    ) -> HousekeepingResult {
        let mut result = HousekeepingResult::default();

        // 1. Find and kill expired messages
        match store
            .expired(&config.lifetimes(now))
            .and_then(|expired| Ok((expired, store.queued()?)))
        {
            Ok((expired, queued)) => {
                let expiry = housekeeping::expire(&expired, &queued, now);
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

        let left = store.traffic().unwrap_or_default();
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
                Ok((*id, Partner { config: partner.config.clone(), queued }))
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

fn last_written(path: &std::path::Path) -> std::io::Result<std::time::SystemTime> {
    std::fs::metadata(path)?.modified()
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
    let cutoff = std::time::SystemTime::try_from(now - keep).map_err(std::io::Error::other)?;
    let mut deleted = 0;
    for entry in entries {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str) else { continue };
        if !(name.starts_with("PacketLog_") && name.ends_with(".log")) {
            continue;
        }
        if last_written(&path)? < cutoff {
            std::fs::remove_file(&path)?;
            deleted += 1;
        }
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests;
