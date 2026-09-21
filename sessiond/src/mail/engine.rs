// SPDX-License-Identifier: MIT

//! Forward engine — scheduling, TX queue building, and remote management.
//!
//! Coordinates with the message store (passed by reference, not owned) to
//! build transmit queues and process received messages. The send queue
//! (which messages need to go to which remotes) is stored in the SQLite
//! message database via `message::Handle::enqueue_for_remotes` and related
//! methods.

use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;

use crate::mail::fbb::proposal::{self, Disposition, Kind, Proposal};
use crate::mail::filters;
use crate::mail::housekeeping::{self, HousekeepingConfig, HousekeepingResult};
use crate::mail::routing;
use crate::mail::session::TxEntry;
use crate::mail::{Attachment, Delivery};
use crate::store::{StoreError, message as message_store, profile, wp};
use crate::types::config::{FilterResult, ForwardRemoteConfig, MailFilterConfig};
use crate::types::{message, station};

#[derive(Debug, thiserror::Error)]
pub enum Rejection {
    #[error("rejected by filter")]
    Filtered,
    #[error("duplicate BID: {0}")]
    DuplicateBid(String),
    #[error("{0}")]
    Store(StoreError),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Partner {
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
    partners: Vec<Scheduled>,
    /// The routing table: which partner a message goes to.
    routes: routing::Routes,
    /// Message filter configuration for inbound forwarded messages.
    filters: MailFilterConfig,
    sysop: crate::mail::sysop::Address,
}

impl ForwardEngine {
    pub(crate) fn new(partners: Vec<ForwardRemoteConfig>, local: String) -> Self {
        Self::with_routing(partners, routing::Settings { local, ..Default::default() })
    }

    pub(crate) fn with_routing(
        partners: Vec<ForwardRemoteConfig>,
        settings: routing::Settings,
    ) -> Self {
        let routes = routing::Routes::new(&partners, settings);
        let partners = partners
            .into_iter()
            .map(|config| Scheduled {
                timer: config.fwd_interval.unwrap_or_default(),
                reached: None,
                config: Arc::new(config),
            })
            .collect();
        Self {
            partners,
            routes,
            filters: MailFilterConfig::default(),
            sysop: crate::mail::sysop::Address::Mailbox,
        }
    }

    pub fn from_station_config(config: &crate::types::station::Config, local: String) -> Self {
        match config.mail() {
            Some(mail) => Self {
                filters: mail.filters.clone(),
                sysop: crate::mail::sysop::Address::from_station_config(config),
                ..Self::with_routing(
                    mail.forward_remotes.clone(),
                    routing::Settings {
                        local,
                        hierarchical_address: mail.hierarchical_address.clone(),
                        four_char_continents: mail.four_char_continents,
                        forward_personal_to_many: mail.forward_personal_to_many,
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
    ) -> Result<Vec<station::Id>, StoreError> {
        let remote_ids = self.routes.for_message(msg, wp, profiles, history);
        // Queued and marked together, even where it is for nobody: a
        // message considered and found local is as done as one queued,
        // and either way the scan must not weigh it again.
        store.enqueue_and_mark_routed(msg.id, remote_ids.clone())?;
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
            let header = match store.get_header(msg_id)? {
                Some(h) => h,
                None => continue,
            };

            // Skip killed/held messages
            if header.killed || header.held {
                continue;
            }

            let body = match store.read_body(msg_id) {
                Ok(b) => b.into_bytes(),
                Err(_) => continue,
            };

            let proposal = proposal::Message {
                format: Kind::Binary,
                msg_type: header.msg_type,
                from: header.from.clone(),
                to: header.to.clone(),
                at_bbs: if header.at.is_empty() { remote.to_string() } else { header.at.clone() },
                bid: if header.bid.is_empty() {
                    format!("{}_{}", msg_id, header.from)
                } else {
                    header.bid.clone()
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

    /// Decide a partner's proposals: a BID the store knows is
    /// declined, one the filters would throw away is declined, and
    /// everything else accepted.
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
                            from: &m.from,
                            to: &m.to,
                            at: &m.at_bbs,
                            bid: &m.bid,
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
                if prop.bid().is_empty() {
                    return Disposition::Accept;
                }
                match store.has_bid(prop.bid()) {
                    Ok(true) => Disposition::Reject,
                    Ok(false) => Disposition::Accept,
                    Err(e) => {
                        log::warn!("BID check failed for {}: {e}; deferring", prop.bid());
                        Disposition::Defer
                    }
                }
            })
            .collect()
    }

    /// Receive a message from a forward partner. Creates it in the store.
    /// Returns the new message ID, or an error string (e.g., BID duplicate, rejected by filter).
    pub(crate) fn receive_message(
        &self,
        delivery: Delivery,
        store: &message_store::Handle,
        now: Timestamp,
    ) -> Result<message::Id, Rejection> {
        let Delivery { msg_type, from, to, at_bbs, bid, subject, body, attachments } = delivery;
        let body_text = String::from_utf8_lossy(&body);
        let filter_result = self.filters.what_to_do(&filters::Message {
            kind: msg_type,
            from: &from,
            to: &to,
            at: &at_bbs,
            bid: &bid,
            subject: &subject,
            body: &body_text,
            length: body.len(),
        });

        if filter_result == FilterResult::Reject {
            log::info!("Forwarded message from {from} to {to} rejected by filter");
            return Err(Rejection::Filtered);
        }

        let held = if filter_result == FilterResult::Hold {
            log::info!("Forwarded message from {from} to {to} held by filter");
            true
        } else {
            false
        };

        let header = message::Header {
            id: message::Id(0),
            msg_type,
            from: from.to_ascii_uppercase(),
            to: to.to_ascii_uppercase(),
            at: at_bbs.to_ascii_uppercase(),
            bid,
            subject,
            body_length: body.len(),
            created: now,
            read_at: None,
            forwarded_at: None,
            attachments: attachments.iter().map(Attachment::descriptor).collect(),
            read: false,
            killed: false,
            held,
            delivered: false,
        };

        let id = if attachments.is_empty() {
            store.create_message(header.clone(), &body_text)?
        } else {
            let data: Vec<Vec<u8>> = attachments.iter().map(|a| a.data.to_vec()).collect();
            store.create_message_with_attachments(header.clone(), &body_text, &data)?
        };
        if held {
            let (notice, text) = self.sysop.held(id, &header, now);
            store.create_message(notice, &text)?;
        }
        Ok(id)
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
        match store.run_housekeeping(config.bid_lifetime, now) {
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
mod tests {
    use super::*;
    use crate::mail::housekeeping::PacketLogs;
    use crate::store::message as message_store;
    use crate::types::config::TimeBand;
    use crate::types::station;
    use jiff::SignedDuration;
    use tempfile::TempDir;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn make_partner(call: &str, interval_secs: u64) -> ForwardRemoteConfig {
        ForwardRemoteConfig {
            fwd_interval: Some(Duration::from_secs(interval_secs)),
            ha_patterns: vec!["WW".into()],
            ..ForwardRemoteConfig::new(station::Id::parse(call).unwrap())
        }
    }

    fn make_header(id: message::Id, to: &str, at: &str, mt: message::Type) -> message::Header {
        message::Header {
            id,
            msg_type: mt,
            from: "N7LEM".into(),
            to: to.into(),
            at: at.into(),
            bid: String::new(),
            subject: "Test".into(),
            body_length: 5,
            created: Timestamp::UNIX_EPOCH,
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        }
    }

    fn delivery(
        msg_type: message::Type,
        from: &str,
        to: &str,
        at_bbs: &str,
        bid: &str,
        subject: &str,
        body: &[u8],
    ) -> Delivery {
        Delivery {
            msg_type,
            from: from.into(),
            to: to.into(),
            at_bbs: at_bbs.into(),
            bid: bid.into(),
            subject: subject.into(),
            body: bytes::Bytes::copy_from_slice(body),
            attachments: Vec::new(),
        }
    }

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    #[test]
    fn timer_countdown() {
        let partners = vec![make_partner("W1AW", 120), make_partner("VK2DOT", 60)];
        let mut engine = ForwardEngine::new(partners, "TEST".into());

        // After 30s, nothing fires
        let ready = engine.timer_tick(Duration::from_secs(30), ts(0));
        assert!(ready.is_empty());

        // After another 30s (total 60s), VK2DOT fires
        let ready = engine.timer_tick(Duration::from_secs(30), ts(0));
        assert_eq!(ready, vec![id("VK2DOT")]);

        // After another 60s (total 120s), both fire (VK2DOT again, W1AW first time)
        let ready = engine.timer_tick(Duration::from_secs(60), ts(0));
        assert!(ready.contains(&id("W1AW")));
        assert!(ready.contains(&id("VK2DOT")));
    }

    #[test]
    fn a_partner_is_called_only_inside_its_time_bands() {
        let mut partner = make_partner("W1AW", 60);
        partner.fwd_times = vec![TimeBand::parse("0800-1000").unwrap()];
        let mut engine = ForwardEngine::new(vec![partner], "TEST".into());
        let at = |hhmm: &str| format!("2026-09-17T{hhmm}:00Z").parse::<Timestamp>().unwrap();

        assert_eq!(
            engine.timer_tick(Duration::from_secs(60), at("07:59")),
            Vec::<station::Id>::new()
        );
        assert_eq!(engine.timer_tick(Duration::from_secs(60), at("08:00")), vec![id("W1AW")]);
        assert_eq!(engine.timer_tick(Duration::from_secs(60), at("10:00")), vec![id("W1AW")]);
        assert_eq!(
            engine.timer_tick(Duration::from_secs(60), at("10:01")),
            Vec::<station::Id>::new()
        );
    }

    #[test]
    fn a_time_band_may_pass_midnight() {
        let mut partner = make_partner("W1AW", 60);
        partner.fwd_times = vec![TimeBand::parse("2200-0200").unwrap()];
        let mut engine = ForwardEngine::new(vec![partner], "TEST".into());
        let at = |hhmm: &str| format!("2026-09-17T{hhmm}:00Z").parse::<Timestamp>().unwrap();

        assert_eq!(engine.timer_tick(Duration::from_secs(60), at("23:00")), vec![id("W1AW")]);
        assert_eq!(engine.timer_tick(Duration::from_secs(60), at("01:30")), vec![id("W1AW")]);
        assert_eq!(
            engine.timer_tick(Duration::from_secs(60), at("12:00")),
            Vec::<station::Id>::new()
        );
    }

    #[test]
    fn a_reverse_partner_is_due_a_call_once_rev_fwd_interval_has_passed_since_one_reached_it() {
        let mut partner = make_partner("W1AW", 60);
        partner.reverse_flag = true;
        partner.rev_fwd_interval = Some(Duration::from_secs(3600));
        let mut engine = ForwardEngine::new(vec![partner], "TEST".into());
        let w1aw = id("W1AW");

        assert!(engine.reverse_due(&w1aw, ts(1000)), "never reached");
        engine.reached(&w1aw, ts(1000));
        assert!(!engine.reverse_due(&w1aw, ts(4599)));
        assert!(engine.reverse_due(&w1aw, ts(4600)));
    }

    #[test]
    fn a_partner_without_reverse_flag_is_never_due_a_reverse_call() {
        let engine = ForwardEngine::new(vec![make_partner("W1AW", 60)], "TEST".into());
        assert!(!engine.reverse_due(&id("W1AW"), ts(1000)));
    }

    #[test]
    fn route_new_message_sets_needed() {
        let dir = TempDir::new().unwrap();
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        let mut p0 = make_partner("W1AW", 60);
        p0.ha_patterns = vec!["WW".into()];
        let mut p1 = make_partner("VK2DOT", 60);
        p1.ha_patterns = vec!["WW".into()];

        let partners = vec![p0, p1];
        let engine = ForwardEngine::new(partners, "TEST".into());

        // Create a message in the store so it has a real ID
        let hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
        let msg_id = store.create_message(hdr, "wx data").unwrap();
        let msg = store.get_header(msg_id).unwrap().unwrap().clone();
        engine.route_new_message_with_profiles(&msg, None, None, None, &store).unwrap();

        assert!(store.pending_for_remote(&id("W1AW")).unwrap().contains(&msg_id));
        assert!(store.pending_for_remote(&id("VK2DOT")).unwrap().contains(&msg_id));
    }

    #[test]
    fn a_disabled_partner_is_neither_called_nor_routed_to_but_still_answered() {
        let dir = TempDir::new().unwrap();
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        let partner = ForwardRemoteConfig {
            enabled: false,
            to_calls: vec!["VK2DOT".into()],
            reverse_flag: true,
            ..make_partner("W1AW", 60)
        };
        let mut engine = ForwardEngine::new(vec![partner], "TEST".into());

        assert_eq!(engine.timer_tick(Duration::from_secs(60), ts(0)), Vec::<station::Id>::new());
        assert!(!engine.reverse_due(&id("W1AW"), ts(1000)));
        let hdr = make_header(message::Id(0), "VK2DOT", "", message::Type::Personal);
        let msg_id = store.create_message(hdr, "body").unwrap();
        let msg = store.get_header(msg_id).unwrap().unwrap();
        let queued =
            engine.route_new_message_with_profiles(&msg, None, None, None, &store).unwrap();
        assert_eq!(queued, Vec::<station::Id>::new());
        assert!(
            engine.remote_config(&id("W1AW")).is_some(),
            "a call from the partner is still answered"
        );
    }

    #[test]
    fn a_message_with_no_home_bbs_is_proposed_at_the_partner() {
        let dir = TempDir::new().unwrap();
        let partners = vec![ForwardRemoteConfig {
            to_calls: vec!["VK2DOT".into()],
            ..make_partner("W1AW", 60)
        }];
        let engine = ForwardEngine::new(partners, "TEST".into());

        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        let hdr = make_header(message::Id(0), "VK2DOT", "", message::Type::Personal);
        let msg_id = store.create_message(hdr, "body").unwrap();
        let msg = store.get_header(msg_id).unwrap().unwrap().clone();
        engine.route_new_message_with_profiles(&msg, None, None, None, &store).unwrap();

        let queue = engine.build_tx_queue(&id("W1AW"), &store).unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(
            crate::mail::fbb::proposal::encode_proposal_line(&Proposal::Message(
                queue[0].proposal.clone()
            )),
            "FB P N7LEM W1AW VK2DOT 1_N7LEM 4",
            "an empty field would collapse the line"
        );
    }

    #[test]
    fn build_tx_queue_reads_bodies() {
        let dir = TempDir::new().unwrap();
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());

        // Create a message in the store
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        let hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
        let msg_id = store.create_message(hdr, "wx data").unwrap();

        // Route it
        let msg = store.get_header(msg_id).unwrap().unwrap().clone();
        engine.route_new_message_with_profiles(&msg, None, None, None, &store).unwrap();

        // Build TX queue
        let w1aw = id("W1AW");
        let queue = engine.build_tx_queue(&w1aw, &store).unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].msg_id, msg_id);
        assert_eq!(queue[0].body, b"wx data");
        assert_eq!(queue[0].proposal.to, "WX");
    }

    #[test]
    fn build_tx_queue_skips_killed() {
        let dir = TempDir::new().unwrap();
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());

        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        let hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
        let msg_id = store.create_message(hdr, "wx data").unwrap();

        let msg = store.get_header(msg_id).unwrap().unwrap().clone();
        engine.route_new_message_with_profiles(&msg, None, None, None, &store).unwrap();

        // Kill the message
        store.kill_message(msg_id).unwrap();

        let w1aw = id("W1AW");
        let queue = engine.build_tx_queue(&w1aw, &store).unwrap();
        assert!(queue.is_empty());
    }

    #[test]
    fn confirm_sent_clears_pending() {
        let dir = TempDir::new().unwrap();
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());

        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        let hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
        let msg_id = store.create_message(hdr, "wx data").unwrap();

        let msg = store.get_header(msg_id).unwrap().unwrap().clone();
        engine.route_new_message_with_profiles(&msg, None, None, None, &store).unwrap();

        let w1aw = id("W1AW");
        assert!(!store.pending_for_remote(&w1aw).unwrap().is_empty());

        store.confirm_sent(msg_id, &w1aw).unwrap();
        assert!(store.pending_for_remote(&w1aw).unwrap().is_empty());
    }

    #[test]
    fn a_forwarded_message_the_mail_filters_hold_is_held() {
        let dir = TempDir::new().unwrap();
        let mut config = crate::test_util::test_config_with_bbs();
        let mail = config.services.as_mut().and_then(|s| s.bbs.as_mut()).unwrap();
        mail.filters.bad_words = vec!["spam".into()];
        let engine = ForwardEngine::from_station_config(&config, "N7LEM".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        let id = engine
            .receive_message(
                delivery(
                    message::Type::Personal,
                    "VK2DOT",
                    "N7LEM",
                    "",
                    "1_VK2DOT",
                    "Offer",
                    b"cheap spam here",
                ),
                &store,
                ts(100_000),
            )
            .unwrap();

        assert!(store.get_header(id).unwrap().unwrap().held);
    }

    #[test]
    fn a_forwarded_message_held_is_noticed_to_the_station_callsign_when_configured() {
        let dir = TempDir::new().unwrap();
        let mut config = crate::test_util::test_config_with_bbs();
        let mail = config.services.as_mut().and_then(|s| s.bbs.as_mut()).unwrap();
        mail.filters.bad_words = vec!["spam".into()];
        mail.sys_messages_to_sysop = true;
        let engine = ForwardEngine::from_station_config(&config, "N7LEM".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        let id = engine
            .receive_message(
                delivery(
                    message::Type::Personal,
                    "VK2DOT",
                    "KZ2X",
                    "",
                    "1_VK2DOT",
                    "Offer",
                    b"cheap spam here",
                ),
                &store,
                ts(100_000),
            )
            .unwrap();

        let notice = store.get_header(message::Id(id.0 + 1)).unwrap().expect("a notice");
        assert_eq!(
            (notice.from.as_str(), notice.to.as_str(), notice.subject.as_str()),
            ("SYSTEM", "N7LEM", "Held message 1")
        );
        assert_eq!(
            store.read_body(notice.id).unwrap(),
            "Held message 1\nFrom VK2DOT to KZ2X: Offer\n"
        );
    }

    #[test]
    fn receive_message_creates_in_store() {
        let dir = TempDir::new().unwrap();
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());

        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        let id = engine
            .receive_message(
                delivery(
                    message::Type::Personal,
                    "VK2DOT",
                    "N7LEM",
                    "NOAM",
                    "BID123",
                    "Hello",
                    b"Hello world",
                ),
                &store,
                ts(100_000),
            )
            .unwrap();

        let hdr = store.get_header(id).unwrap().unwrap();
        assert_eq!(hdr.from, "VK2DOT");
        assert_eq!(hdr.to, "N7LEM");
        assert_eq!(hdr.bid, "BID123");
        assert!(store.has_bid("BID123").unwrap());
    }

    #[test]
    fn a_known_bid_is_declined_and_the_rest_accepted() {
        let dir = TempDir::new().unwrap();
        let engine = ForwardEngine::new(vec![], "TEST".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        engine
            .receive_message(
                delivery(
                    message::Type::Bulletin,
                    "VK2DOT",
                    "WX",
                    "WW",
                    "KNOWN",
                    "Weather",
                    b"data",
                ),
                &store,
                ts(100_000),
            )
            .unwrap();
        let proposal = |bid: &str| {
            Proposal::Message(proposal::Message {
                format: Kind::Binary,
                msg_type: message::Type::Bulletin,
                from: "VK2DOT".into(),
                to: "WX".into(),
                at_bbs: "WW".into(),
                bid: bid.into(),
                size: 4,
            })
        };

        let decided =
            engine.dispositions(&[proposal("KNOWN"), proposal("NEW"), proposal("")], &store);

        assert_eq!(decided, vec![Disposition::Reject, Disposition::Accept, Disposition::Accept]);
    }

    #[test]
    fn a_bid_the_store_cannot_check_is_deferred_not_taken() {
        let dir = TempDir::new().unwrap();
        let engine = ForwardEngine::new(vec![], "TEST".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        store.forget_bids_for_tests().unwrap();
        let proposal = |bid: &str| {
            Proposal::Message(proposal::Message {
                format: Kind::Binary,
                msg_type: message::Type::Bulletin,
                from: "VK2DOT".into(),
                to: "WX".into(),
                at_bbs: "WW".into(),
                bid: bid.into(),
                size: 4,
            })
        };

        assert_eq!(
            engine.dispositions(&[proposal("UNCHECKED"), proposal("")], &store),
            vec![Disposition::Defer, Disposition::Accept]
        );
    }

    #[test]
    fn receive_message_bid_dedup() {
        let dir = TempDir::new().unwrap();
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());

        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        engine
            .receive_message(
                delivery(
                    message::Type::Bulletin,
                    "VK2DOT",
                    "WX",
                    "WW",
                    "BID123",
                    "Weather",
                    b"data",
                ),
                &store,
                ts(100_000),
            )
            .unwrap();

        // Second message with same BID should fail
        let result = engine.receive_message(
            delivery(message::Type::Bulletin, "VK2DOT", "WX", "WW", "BID123", "Weather2", b"data2"),
            &store,
            ts(100_000),
        );
        match result {
            Err(Rejection::DuplicateBid(bid)) => assert_eq!(bid, "BID123"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn routing_names_the_partners_a_message_was_queued_for() {
        let dir = TempDir::new().unwrap();
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        let mut partner = make_partner("W1AW", 60);
        partner.to_calls = vec!["N7LEM".into()];
        let engine = ForwardEngine::new(vec![partner, make_partner("VK2DOT", 60)], "TEST".into());
        let hdr = make_header(message::Id(0), "N7LEM", "", message::Type::Personal);
        let msg_id = store.create_message(hdr, "body").unwrap();
        let msg = store.get_header(msg_id).unwrap().unwrap().clone();

        let queued: Vec<station::Id> =
            engine.route_new_message_with_profiles(&msg, None, None, None, &store).unwrap();

        assert_eq!(queued, vec![id("W1AW")]);
        assert_eq!(store.pending_for_remote(&id("W1AW")).unwrap(), vec![msg_id]);
    }

    #[test]
    fn no_remotes_returns_empty() {
        let engine = ForwardEngine::new(vec![], "TEST".into());
        assert_eq!(engine.remote_count(), 0);
    }

    #[test]
    fn the_partners_are_listed_in_order_with_what_waits_for_them() {
        let dir = TempDir::new().unwrap();
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        let partners = vec![make_partner("W1AW", 60), make_partner("VK2DOT", 120)];
        let engine = ForwardEngine::new(partners, "TEST".into());
        let listed: Vec<(station::Id, usize)> = engine
            .partners(&store)
            .unwrap()
            .into_iter()
            .map(|(id, partner)| (id, partner.queued))
            .collect();
        assert_eq!(listed, [(id("W1AW"), 0), (id("VK2DOT"), 0)]);
        assert_eq!(engine.partner(&store, &id("K1ABC")).unwrap(), None);
    }

    #[test]
    fn route_new_message_with_wp_fallback() {
        use crate::types::wp;

        let dir = TempDir::new().unwrap();
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        let mut p0 = make_partner("W1AW", 60);
        p0.at_calls = vec!["RELAY".into()];

        let partners = vec![p0];
        let engine = ForwardEngine::new(partners, "TEST".into());

        // Create WP store with mapping
        let wp = crate::store::wp::Handle::open(&dir.path().join("wp.db"), true).unwrap();
        wp.update(
            "VK2DOT",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("RELAY".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        // Create a message in the store so it has a real ID
        let hdr = make_header(message::Id(0), "VK2DOT", "", message::Type::Personal);
        let msg_id = store.create_message(hdr, "test").unwrap();
        let msg = store.get_header(msg_id).unwrap().unwrap().clone();

        engine.route_new_message_with_profiles(&msg, Some(&wp), None, None, &store).unwrap();
        assert!(store.pending_for_remote(&id("W1AW")).unwrap().contains(&msg_id));
    }

    #[test]
    fn route_new_message_without_wp_no_match() {
        let dir = TempDir::new().unwrap();
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        let mut p0 = make_partner("W1AW", 60);
        p0.at_calls = vec!["RELAY".into()];

        let partners = vec![p0];
        let engine = ForwardEngine::new(partners, "TEST".into());

        // Create a message in the store so it has a real ID
        let hdr = make_header(message::Id(0), "VK2DOT", "", message::Type::Personal);
        let msg_id = store.create_message(hdr, "test").unwrap();
        let msg = store.get_header(msg_id).unwrap().unwrap().clone();

        engine.route_new_message_with_profiles(&msg, None, None, None, &store).unwrap();
        assert!(!store.pending_for_remote(&id("W1AW")).unwrap().contains(&msg_id));
    }

    #[test]
    fn run_housekeeping_expires_old_messages() {
        let dir = TempDir::new().unwrap();
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        // Create an old personal message
        let mut hdr = make_header(message::Id(0), "VK2DOT", "NOAM", message::Type::Personal);
        hdr.created = ts(1000); // very old
        let msg_id = store.create_message(hdr, "old msg").unwrap();

        // Enqueue it for a remote
        store.enqueue_for_remotes(msg_id, vec![id("W1AW")]).unwrap();

        let config = HousekeepingConfig::simple(
            SignedDuration::from_secs(5000),
            SignedDuration::from_hours(24 * 30),
            SignedDuration::from_hours(24 * 30),
            SignedDuration::from_hours(24 * 60),
        );
        let now = ts(100_000);

        let result = engine.run_housekeeping(&store, &config, now);
        assert_eq!(result.expired, 1);
        assert_eq!(result.purged, 1);
        // Send queue entries are cleaned by purge_killed in the store
        assert!(store.pending_for_remote(&id("W1AW")).unwrap().is_empty());
    }

    #[test]
    fn packet_logs_past_their_days_are_pruned_and_the_rest_kept() {
        let dir = TempDir::new().unwrap();
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        let engine = ForwardEngine::new(vec![], "TEST".into());
        let now = ts(20 * 86_400);
        let logs = dir.path().join("logs");
        std::fs::create_dir(&logs).unwrap();
        let aged = |name: &str, days_ago: i64| {
            let path = logs.join(name);
            std::fs::write(&path, "x").unwrap();
            let at = std::time::SystemTime::from(now - SignedDuration::from_hours(24 * days_ago));
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(at).unwrap();
        };
        aged("PacketLog_2024-01-01.log", 10);
        aged("PacketLog_2024-01-09.log", 2);
        aged("notes.log", 10);
        let config = HousekeepingConfig {
            packet_logs: Some(PacketLogs {
                dir: logs.clone(),
                keep: SignedDuration::from_hours(24 * 7),
            }),
            ..HousekeepingConfig::default()
        };

        let result = engine.run_housekeeping(&store, &config, now);

        assert_eq!(result.old_logs_deleted, 1);
        let mut left: Vec<String> = std::fs::read_dir(&logs)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["PacketLog_2024-01-09.log", "notes.log"]);
    }

    #[test]
    fn a_message_queued_for_a_partner_outlives_one_merely_unread() {
        let dir = TempDir::new().unwrap();
        let engine = ForwardEngine::new(vec![make_partner("W1AW", 60)], "TEST".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        let mut hdr = make_header(message::Id(0), "VK2DOT", "NOAM", message::Type::Personal);
        hdr.created = ts(1000);
        let queued = store.create_message(hdr.clone(), "queued").unwrap();
        store.enqueue_for_remotes(queued, vec![id("W1AW")]).unwrap();
        let unread = store.create_message(hdr, "unread").unwrap();
        let config = HousekeepingConfig {
            personal_unread: SignedDuration::from_secs(500),
            personal_not_forwarded: SignedDuration::from_secs(200_000),
            ..HousekeepingConfig::default()
        };

        let result = engine.run_housekeeping(&store, &config, ts(100_000));

        assert_eq!((result.expired, result.purged), (1, 1));
        assert!(store.get_header(queued).unwrap().is_some());
        assert!(store.get_header(unread).unwrap().is_none());
    }

    #[test]
    fn run_housekeeping_keeps_young() {
        let dir = TempDir::new().unwrap();
        let engine = ForwardEngine::new(vec![], "TEST".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        let mut hdr = make_header(message::Id(0), "VK2DOT", "NOAM", message::Type::Personal);
        hdr.created = ts(99_000); // recent
        store.create_message(hdr, "new msg").unwrap();

        let config = HousekeepingConfig::simple(
            SignedDuration::from_secs(5000),
            SignedDuration::from_hours(24 * 30),
            SignedDuration::from_hours(24 * 30),
            SignedDuration::from_hours(24 * 60),
        );
        let result = engine.run_housekeeping(&store, &config, ts(100_000));
        assert_eq!(result.expired, 0);
        assert_eq!(result.purged, 0);
    }

    #[test]
    fn run_housekeeping_expires_bids() {
        let dir = TempDir::new().unwrap();
        let engine = ForwardEngine::new(vec![], "TEST".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        // Manually insert old BIDs
        let mut hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
        hdr.bid = "OLD_BID".into();
        hdr.created = ts(1000);
        store.create_message(hdr, "old").unwrap();

        let config = HousekeepingConfig {
            bulletin_forwarded: SignedDuration::from_secs(500),
            bulletin_not_forwarded: SignedDuration::from_secs(500),
            bid_lifetime: SignedDuration::from_secs(5000),
            ..Default::default()
        };

        assert_eq!(
            engine.run_housekeeping(&store, &config, ts(100_000)),
            HousekeepingResult {
                expired: 1,
                purged: 1,
                bids_removed: 1,
                old_logs_deleted: 0,
                non_delivery_reports: 0
            }
        );
    }

    #[test]
    fn run_housekeeping_empty_store() {
        let dir = TempDir::new().unwrap();
        let engine = ForwardEngine::new(vec![], "TEST".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        let config = HousekeepingConfig::default();
        let result = engine.run_housekeeping(&store, &config, ts(100_000));
        assert_eq!(result.expired, 0);
        assert_eq!(result.purged, 0);
        assert_eq!(result.bids_removed, 0);
    }

    #[test]
    fn run_housekeeping_mixed_types() {
        let dir = TempDir::new().unwrap();
        let engine = ForwardEngine::new(vec![], "TEST".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        // Old bulletin (should expire)
        let mut hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
        hdr.created = ts(1000);
        store.create_message(hdr, "old bulletin").unwrap();

        // Young personal (should keep)
        let mut hdr = make_header(message::Id(0), "VK2DOT", "NOAM", message::Type::Personal);
        hdr.created = ts(99_000);
        store.create_message(hdr, "new personal").unwrap();

        // Old traffic (should expire)
        let mut hdr = make_header(message::Id(0), "DEST", "NOAM", message::Type::Traffic);
        hdr.created = ts(2000);
        store.create_message(hdr, "old traffic").unwrap();

        let config = HousekeepingConfig {
            bid_lifetime: SignedDuration::from_hours(24 * 60),
            ..HousekeepingConfig::simple(
                SignedDuration::from_secs(50_000),
                SignedDuration::from_secs(5000),
                SignedDuration::from_secs(5000),
                SignedDuration::from_hours(24 * 60),
            )
        };
        let result = engine.run_housekeeping(&store, &config, ts(100_000));
        assert_eq!(result.expired, 2); // bulletin + traffic
        assert_eq!(result.purged, 2);
        let left = store.all_headers().unwrap();
        assert!(left.iter().any(|h| h.msg_type == message::Type::Personal && h.to == "VK2DOT"));
        assert!(
            left.iter().any(|h| h.to == "SYSOP" && h.subject == "Housekeeping"),
            "a run says what it did"
        );
    }

    #[test]
    fn auto_generate_bid() {
        let dir = TempDir::new().unwrap();
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());

        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        let hdr = message::Header {
            id: message::Id(0),
            msg_type: message::Type::Personal,
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            at: "".into(),
            bid: String::new(), // No BID
            subject: "Test".into(),
            body_length: 5,
            created: Timestamp::UNIX_EPOCH,
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        };
        let msg_id = store.create_message(hdr, "hello").unwrap();

        // Enqueue via the store
        store.enqueue_for_remotes(msg_id, vec![id("W1AW")]).unwrap();

        let w1aw = id("W1AW");
        let queue = engine.build_tx_queue(&w1aw, &store).unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].proposal.bid, "1_N7LEM");
    }

    // --- Forward display command tests ---

    #[test]
    fn remote_config_access() {
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());

        let w1aw = id("W1AW");
        let cfg = engine.remote_config(&w1aw).unwrap();
        assert_eq!(cfg.id, w1aw);
        assert!(engine.remote_config(&id("NOBODY")).is_none());
    }

    #[test]
    fn a_proposal_the_filters_would_refuse_is_refused_before_its_body_comes() {
        let dir = TempDir::new().unwrap();
        let store = message_store::Handle::open(&dir.path().join("mail.db")).unwrap();
        let mut engine = ForwardEngine::new(Vec::new(), "N7LEM".to_owned());
        engine.filters = MailFilterConfig {
            rej_from: vec!["W1AW".into()],
            fbb_filters: vec![crate::types::config::FbbFilterConfig {
                action: FilterResult::Reject,
                msg_type: Some(message::Type::Bulletin),
                max_len: Some(5000),
                ..Default::default()
            }],
            ..MailFilterConfig::default()
        };

        let proposed = |kind, from: &str, size| {
            Proposal::Message(proposal::Message {
                format: Kind::Ascii,
                msg_type: kind,
                from: from.to_owned(),
                to: "ALL".to_owned(),
                at_bbs: "NOAM".to_owned(),
                bid: String::new(),
                size,
            })
        };

        assert_eq!(
            engine.dispositions(
                &[
                    proposed(message::Type::Bulletin, "K1ABC", 6000),
                    proposed(message::Type::Bulletin, "K1ABC", 100),
                    proposed(message::Type::Personal, "W1AW", 100),
                ],
                &store,
            ),
            vec![Disposition::Reject, Disposition::Accept, Disposition::Reject],
            "a proposal names its size and its sender, so what the station \
             would throw away is declined before the channel is spent on it"
        );
    }

    #[test]
    fn a_housekeeping_run_reports_to_the_sysop_and_to_whoever_was_not_delivered_to() {
        let dir = TempDir::new().unwrap();
        let engine = ForwardEngine::new(Vec::new(), "N7LEM".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        let mut unread = make_header(message::Id(0), "VK2DOT", "NOAM", message::Type::Personal);
        unread.from = "K1ABC".into();
        unread.subject = "are you there".into();
        unread.created = ts(100_000);
        store.create_message(unread, "hello?").unwrap();

        let config = HousekeepingConfig::simple(
            SignedDuration::from_hours(30),
            SignedDuration::from_hours(24 * 30),
            SignedDuration::from_hours(24 * 30),
            SignedDuration::from_hours(24 * 60),
        );
        let result = engine.run_housekeeping(&store, &config, ts(100_000 + 29 * 3600));
        assert_eq!((result.expired, result.non_delivery_reports), (0, 0));

        let result = engine.run_housekeeping(&store, &config, ts(100_000 + 31 * 3600));
        assert_eq!((result.expired, result.non_delivery_reports), (1, 1));
        let all = store.all_headers().unwrap();
        let ndr =
            all.iter().find(|h| h.to == "K1ABC").expect("its sender is told it was not delivered");
        assert_eq!(ndr.from, "SYSTEM");
        assert_eq!(ndr.subject, "NDR: Message 1 to VK2DOT undelivered");
        assert_eq!(
            store.read_body(ndr.id).unwrap(),
            "Non-delivery report:\nYour message #1 to VK2DOT was not delivered.\n\
             Subject: are you there\nDate: 1970-01-02T03:46:40Z\nThe message has expired.\n"
        );

        let report = all
            .iter()
            .filter(|h| h.to == "SYSOP")
            .max_by_key(|h| h.id.0)
            .expect("the sysop is told what the run did");
        assert_eq!(report.subject, "Housekeeping");
        let body = store.read_body(report.id).unwrap();
        assert!(
            body.starts_with("expired=1, purged=1, bids_removed=0, logs_deleted=0, ndr=1\n"),
            "{body}"
        );
        assert!(body.contains("Traffic Report:"), "{body}");

        let result = engine.run_housekeeping(&store, &config, ts(100_000 + 32 * 3600));
        assert_eq!((result.expired, result.non_delivery_reports), (0, 0));

        let result = engine.run_housekeeping(&store, &config, ts(100_000 + 200 * 3600));
        assert_eq!(
            (result.expired, result.non_delivery_reports),
            (4, 0),
            "SYSTEM's own notices expire without being reported on"
        );
    }
}
