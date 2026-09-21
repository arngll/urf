// SPDX-License-Identifier: MIT

//! Forward engine — scheduling, TX queue building, and remote management.
//!
//! Coordinates with the message store (passed by reference, not owned) to
//! build transmit queues and process received messages. The send queue
//! (which messages need to go to which remotes) is stored in the SQLite
//! message database via `message::Handle::enqueue_for_remotes` and related
//! methods.

use std::time::Duration;

use jiff::Timestamp;

use crate::mail::fbb::proposal::{Disposition, Proposal, ProposalFormat};
use crate::mail::filters::{self, FilterConfig, FilterResult};
use crate::mail::housekeeping::{self, HousekeepingConfig, HousekeepingResult};
use crate::mail::routing;
use crate::mail::session::TxEntry;
use crate::store::{StoreError, message as message_store, profile, wp};
use crate::types::config::ForwardRemoteConfig;
use crate::types::duration::friendly;
use crate::types::{message, station};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Rejection {
    #[error("rejected by filter")]
    Filtered,
    #[error("duplicate BID: {0}")]
    DuplicateBid(String),
    #[error("{0}")]
    Store(String),
}

impl From<StoreError> for Rejection {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::DuplicateBid(bid) => Self::DuplicateBid(bid),
            other => Self::Store(other.to_string()),
        }
    }
}

struct Schedule {
    timer: Duration,
    reached: Option<Timestamp>,
}

/// The forwarding engine — manages scheduling and remote configuration.
pub struct ForwardEngine {
    /// Forward remote configurations.
    partners: Vec<ForwardRemoteConfig>,
    /// Per-remote countdown timers (decremented each tick, fires at 0).
    schedules: Vec<Schedule>,
    /// The routing table: which partner a message goes to.
    routes: routing::Routes,
    /// Message filter configuration for inbound forwarded messages.
    filter_config: FilterConfig,
    sysop: crate::mail::sysop::Address,
}

impl ForwardEngine {
    pub fn new(partners: Vec<ForwardRemoteConfig>, local: String) -> Self {
        Self::with_routing(partners, routing::Settings { local, ..Default::default() })
    }

    pub fn with_routing(partners: Vec<ForwardRemoteConfig>, settings: routing::Settings) -> Self {
        let schedules = partners
            .iter()
            .map(|p| Schedule { timer: p.fwd_interval.unwrap_or_default(), reached: None })
            .collect();
        let routes = routing::Routes::new(&partners, settings);
        Self {
            partners,
            schedules,
            routes,
            filter_config: FilterConfig::default(),
            sysop: crate::mail::sysop::Address::Mailbox,
        }
    }

    pub fn from_station_config(config: &crate::types::station::Config, local: String) -> Self {
        match config.mail() {
            Some(mail) => Self {
                filter_config: FilterConfig::from_mail_config(mail),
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
    pub fn remote_count(&self) -> usize {
        self.partners.len()
    }

    /// Iterator over all configured remote station IDs.
    pub fn remote_ids(&self) -> impl Iterator<Item = &station::Id> {
        self.partners.iter().filter_map(|p| p.id.as_ref())
    }

    /// Get a remote's station identifier.
    pub fn remote_id(&self, remote: &station::Id) -> Option<&station::Id> {
        self.find_remote(remote).and_then(|idx| self.partners[idx].id.as_ref())
    }

    /// Get a remote's connect script.
    pub fn remote_script(&self, remote: &station::Id) -> Vec<String> {
        self.find_remote(remote)
            .map(|idx| self.partners[idx].connect_script.clone())
            .unwrap_or_default()
    }

    /// Called periodically (~60s). Decrements timers, returns station IDs ready to connect.
    pub fn timer_tick(&mut self, elapsed: Duration, now: Timestamp) -> Vec<station::Id> {
        let at = now.to_zoned(jiff::tz::TimeZone::UTC).time();
        let mut ready = Vec::new();
        for (partner, schedule) in self.partners.iter().zip(self.schedules.iter_mut()) {
            let Some(interval) = partner.fwd_interval else { continue };
            if schedule.timer > elapsed {
                schedule.timer -= elapsed;
                continue;
            }
            schedule.timer = interval;
            let in_band =
                partner.fwd_times.is_empty() || partner.fwd_times.iter().any(|b| b.contains(at));
            if let Some(id) = &partner.id
                && in_band
            {
                ready.push(id.clone());
            }
        }
        ready
    }

    pub fn reverse_due(&self, remote: &station::Id, now: Timestamp) -> bool {
        let Some(idx) = self.find_remote(remote) else {
            return false;
        };
        let partner = &self.partners[idx];
        let least = partner.rev_fwd_interval.or(partner.fwd_interval);
        partner.reverse_flag
            && match (self.schedules[idx].reached, least) {
                (Some(at), Some(least)) => at.checked_add(least).is_ok_and(|due| now >= due),
                _ => true,
            }
    }

    pub fn reached(&mut self, remote: &station::Id, now: Timestamp) {
        if let Some(idx) = self.find_remote(remote) {
            self.schedules[idx].reached = Some(now);
        }
    }

    /// Route a newly created message to forward remotes.
    pub fn route_new_message(
        &self,
        msg: &message::Header,
        store: &message_store::Handle,
    ) -> Result<(), StoreError> {
        self.route_new_message_with_wp(msg, None, store)
    }

    /// Route a newly created message, consulting WP for personal messages with no AT.
    pub fn route_new_message_with_wp(
        &self,
        msg: &message::Header,
        wp: Option<&wp::Handle>,
        store: &message_store::Handle,
    ) -> Result<(), StoreError> {
        let remote_ids = self.routes.for_message(msg, wp, None);
        if !remote_ids.is_empty() {
            store.enqueue_for_remotes(msg.id, remote_ids)?;
        }
        Ok(())
    }

    /// Route a newly created message, consulting profiles and WP.
    pub fn route_new_message_with_profiles(
        &self,
        msg: &message::Header,
        wp: Option<&wp::Handle>,
        profiles: Option<&profile::Handle>,
        store: &message_store::Handle,
    ) -> Result<Vec<station::Id>, StoreError> {
        let remote_ids = self.routes.for_message(msg, wp, profiles);
        // Queued and marked together, even where it is for nobody: a
        // message considered and found local is as done as one queued,
        // and either way the scan must not weigh it again.
        store.enqueue_and_mark_routed(msg.id, remote_ids.clone())?;
        Ok(remote_ids)
    }

    /// Build the transmit queue for a remote. Reads bodies from the store.
    pub fn build_tx_queue(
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

            let proposal = Proposal {
                format: ProposalFormat::Binary,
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
                compressed_size: 0,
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
    pub fn dispositions(
        &self,
        proposals: &[Proposal],
        store: &message_store::Handle,
    ) -> Vec<Disposition> {
        proposals
            .iter()
            .map(|prop| {
                let would_throw_away = self.filter_config.what_to_do(&filters::Message {
                    kind: filters::msg_type_to_char(prop.msg_type),
                    from: &prop.from,
                    to: &prop.to,
                    at: &prop.at_bbs,
                    bid: &prop.bid,
                    subject: "",
                    body: "",
                    length: prop.size,
                }) == FilterResult::Reject;
                if would_throw_away {
                    return Disposition::Reject;
                }
                if prop.bid.is_empty() {
                    return Disposition::Accept;
                }
                match store.has_bid(&prop.bid) {
                    Ok(true) => Disposition::Reject,
                    Ok(false) => Disposition::Accept,
                    Err(e) => {
                        log::warn!("BID check failed for {}: {e}, accepting", prop.bid);
                        Disposition::Accept
                    }
                }
            })
            .collect()
    }

    /// Receive a message from a forward partner. Creates it in the store.
    /// Returns the new message ID, or an error string (e.g., BID duplicate, rejected by filter).
    #[allow(clippy::too_many_arguments)]
    pub fn receive_message(
        &self,
        msg_type: message::Type,
        from: &str,
        to: &str,
        at_bbs: &str,
        bid: &str,
        subject: &str,
        body: &[u8],
        attachments: &[(String, String, Vec<u8>)],
        store: &message_store::Handle,
    ) -> Result<message::Id, Rejection> {
        // Apply message filters to inbound forwarded messages
        let type_char = filters::msg_type_to_char(msg_type);
        let body_str_for_filter = String::from_utf8_lossy(body);
        let filter_result = self.filter_config.what_to_do(&filters::Message {
            kind: type_char,
            from,
            to,
            at: at_bbs,
            bid,
            subject,
            body: &body_str_for_filter,
            length: body.len(),
        });

        if filter_result == FilterResult::Reject {
            log::info!("Forwarded message from {from} to {to} rejected by filter");
            return Err(Rejection::Filtered);
        }

        let now = Timestamp::now();

        let held = if filter_result == FilterResult::Hold {
            log::info!("Forwarded message from {from} to {to} held by filter");
            true
        } else {
            false
        };

        let att_descriptors: Vec<message::Attachment> = attachments
            .iter()
            .map(|(name, content_type, data)| message::Attachment {
                name: name.clone(),
                content_type: if content_type.is_empty() {
                    "application/octet-stream".into()
                } else {
                    content_type.clone()
                },
                size: data.len(),
            })
            .collect();

        let header = message::Header {
            id: message::Id(0),
            msg_type,
            from: from.to_ascii_uppercase(),
            to: to.to_ascii_uppercase(),
            at: at_bbs.to_ascii_uppercase(),
            bid: bid.to_string(),
            subject: subject.to_string(),
            body_length: body.len(),
            created: now,
            read_at: None,
            forwarded_at: None,
            attachments: att_descriptors,
            read: false,
            killed: false,
            held,
            delivered: false,
        };

        let body_str = String::from_utf8_lossy(body);
        let id = if attachments.is_empty() {
            store.create_message(header.clone(), &body_str)?
        } else {
            let att_data: Vec<Vec<u8>> = attachments.iter().map(|(_, _, d)| d.clone()).collect();
            store.create_message_with_attachments(header.clone(), &body_str, &att_data)?
        };
        if held {
            let (notice, text) = self.sysop.held(id, &header, now);
            store.create_message(notice, &text)?;
        }
        Ok(id)
    }

    /// Run housekeeping: expire old messages, purge killed, clean BIDs.
    pub fn run_housekeeping(
        &self,
        store: &message_store::Handle,
        config: &HousekeepingConfig,
        now: Timestamp,
    ) -> HousekeepingResult {
        let mut result = HousekeepingResult::default();

        // 1. Find and kill expired messages
        match store.all_headers() {
            Ok(headers) => {
                for (report, text) in
                    housekeeping::generate_non_delivery_messages(&headers, config, now)
                {
                    match store.create_message(report, &text) {
                        Ok(_) => result.non_delivery_reports += 1,
                        Err(e) => log::warn!("Housekeeping: non-delivery report: {e}"),
                    }
                }
                let expired_ids = housekeeping::find_expired_messages(&headers, config, now);
                result.expired = expired_ids.len();
                if !expired_ids.is_empty()
                    && let Err(e) = store.kill_by_ids(&expired_ids)
                {
                    log::warn!("Housekeeping: kill_by_ids failed: {e}");
                }
            }
            Err(e) => {
                log::warn!("Housekeeping: all_headers failed: {e}");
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

        let left = store.all_headers().unwrap_or_default();
        let said = format!("{result}\n\n{}", housekeeping::generate_traffic_report(&left));
        let (notice, text) = self.sysop.housekeeping(&said, now);
        if let Err(e) = store.create_message(notice, &text) {
            log::warn!("Housekeeping: report to the sysop: {e}");
        }

        result
    }

    // --- Display commands (FWD QUEUE / FWD SHOW) ---

    /// Return per-remote queue counts (number of pending messages per partner).
    pub fn fwd_queue_counts(
        &self,
        store: &message_store::Handle,
    ) -> std::collections::HashMap<station::Id, usize> {
        let mut counts = std::collections::HashMap::new();
        for partner in &self.partners {
            if let Some(id) = partner.id.as_ref() {
                match store.pending_for_remote(id) {
                    Ok(pending) => {
                        counts.insert(id.clone(), pending.len());
                    }
                    Err(e) => {
                        log::error!("fwd_queue_counts store error for {id}: {e}");
                    }
                }
            }
        }
        counts
    }

    /// Display the forward queue summary (all partners with pending messages).
    ///
    /// If `bbs` is `None`, shows all partners with queued message counts.
    /// If `bbs` is `Some(call)`, shows the individual message IDs queued for that partner.
    pub fn fwd_queue(&self, bbs: Option<&str>, store: &message_store::Handle) -> String {
        if let Some(bbs_id) = bbs {
            return self.fwd_queue_detail(bbs_id, store);
        }

        let mut out = String::new();
        let mut any = false;

        for partner in &self.partners {
            if let Some(id) = partner.id.as_ref() {
                match store.pending_for_remote(id) {
                    Ok(pending) if !pending.is_empty() => {
                        out.push_str(&format!("{}: {} waiting\n", id, pending.len()));
                        any = true;
                    }
                    Err(e) => {
                        log::error!("fwd_queue store error for {id}: {e}");
                        out.push_str(&format!("{} *** store error ***\n", id));
                        any = true;
                    }
                    _ => {}
                }
            }
        }

        if !any {
            out.push_str("No messages queued for forwarding.\n");
        }

        out
    }

    /// Display detailed queue for a specific BBS remote.
    fn fwd_queue_detail(&self, bbs_id: &str, store: &message_store::Handle) -> String {
        let id = match station::Id::parse(bbs_id) {
            Ok(id) => id,
            Err(_) => return format!("Invalid callsign: {bbs_id}\n"),
        };
        if self.find_remote(&id).is_none() {
            return format!("BBS {bbs_id} not found.\n");
        }

        let pending = match store.pending_for_remote(&id) {
            Ok(p) => p,
            Err(e) => {
                log::error!("fwd_queue_detail store error: {e}");
                return format!("*** Store error: {e}\n");
            }
        };
        if pending.is_empty() {
            return format!("No messages queued for {bbs_id}.\n");
        }

        let mut out = format!("Messages queued for {bbs_id}:\n");
        out.push_str("  ID  Typ From       To         Subject\n");

        let mut sorted = pending;
        sorted.sort();

        for msg_id in sorted {
            if let Ok(Some(h)) = store.get_header(msg_id) {
                out.push_str(&format!(
                    "{:5} {:>3} {:<10} {:<10} {}\n",
                    h.id,
                    h.msg_type,
                    truncate(&h.from, 10),
                    truncate(&h.to, 10),
                    truncate(&h.subject, 40),
                ));
            }
        }

        out
    }

    /// Display forwarding settings for a BBS remote (FWD bbscall).
    pub fn fwd_show(&self, bbs_id: &str) -> String {
        let id = match station::Id::parse(bbs_id) {
            Ok(id) => id,
            Err(_) => return format!("Invalid callsign: {bbs_id}\n"),
        };
        let idx = match self.find_remote(&id) {
            Some(i) => i,
            None => return format!("BBS {bbs_id} not found.\n"),
        };

        let p = &self.partners[idx];

        let id_str = p.id.as_ref().map(|id| id.to_string()).unwrap_or_default();
        let yes = |b: bool| if b { "yes" } else { "no" };
        let every = |interval: Option<Duration>| match interval {
            Some(interval) => format!("every {}", friendly(interval)),
            None => "on no timer".to_owned(),
        };
        format!(
            "{id_str}\n  calls out {}, reverse {}\n  answers a poll: {}   sends new at once: {}\n",
            every(p.fwd_interval),
            every(p.rev_fwd_interval.or(p.fwd_interval)),
            yes(p.reverse_flag),
            yes(p.send_new),
        )
    }

    /// Find a remote's index by station identifier (internal helper).
    pub fn find_remote(&self, id: &station::Id) -> Option<usize> {
        self.partners.iter().position(|p| p.id.as_ref().is_some_and(|pid| pid == id))
    }

    /// Get a reference to a remote's configuration.
    pub fn remote_config(&self, remote: &station::Id) -> Option<&ForwardRemoteConfig> {
        self.find_remote(remote).map(|idx| &self.partners[idx])
    }
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max { s } else { &s[..max] }
}

#[cfg(test)]
mod tests {
    use super::*;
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
            id: Some(station::Id::parse(call).unwrap()),
            fwd_interval: Some(Duration::from_secs(interval_secs)),
            ha_patterns: vec!["WW".into()],
            ..Default::default()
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
        engine.route_new_message(&msg, &store).unwrap();

        assert!(store.pending_for_remote(&id("W1AW")).unwrap().contains(&msg_id));
        assert!(store.pending_for_remote(&id("VK2DOT")).unwrap().contains(&msg_id));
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
        engine.route_new_message(&msg, &store).unwrap();

        let queue = engine.build_tx_queue(&id("W1AW"), &store).unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(
            crate::mail::fbb::proposal::encode_proposal_line(&queue[0].proposal),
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
        engine.route_new_message(&msg, &store).unwrap();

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
        engine.route_new_message(&msg, &store).unwrap();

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
        engine.route_new_message(&msg, &store).unwrap();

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
                message::Type::Personal,
                "VK2DOT",
                "N7LEM",
                "",
                "1_VK2DOT",
                "Offer",
                b"cheap spam here",
                &[],
                &store,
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
                message::Type::Personal,
                "VK2DOT",
                "KZ2X",
                "",
                "1_VK2DOT",
                "Offer",
                b"cheap spam here",
                &[],
                &store,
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
                message::Type::Personal,
                "VK2DOT",
                "N7LEM",
                "NOAM",
                "BID123",
                "Hello",
                b"Hello world",
                &[],
                &store,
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
                message::Type::Bulletin,
                "VK2DOT",
                "WX",
                "WW",
                "KNOWN",
                "Weather",
                b"data",
                &[],
                &store,
            )
            .unwrap();
        let proposal = |bid: &str| Proposal {
            format: ProposalFormat::Binary,
            msg_type: message::Type::Bulletin,
            from: "VK2DOT".into(),
            to: "WX".into(),
            at_bbs: "WW".into(),
            bid: bid.into(),
            size: 4,
            compressed_size: 0,
        };

        let decided =
            engine.dispositions(&[proposal("KNOWN"), proposal("NEW"), proposal("")], &store);

        assert_eq!(decided, vec![Disposition::Reject, Disposition::Accept, Disposition::Accept]);
    }

    #[test]
    fn receive_message_bid_dedup() {
        let dir = TempDir::new().unwrap();
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());

        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();
        engine
            .receive_message(
                message::Type::Bulletin,
                "VK2DOT",
                "WX",
                "WW",
                "BID123",
                "Weather",
                b"data",
                &[],
                &store,
            )
            .unwrap();

        // Second message with same BID should fail
        let result = engine.receive_message(
            message::Type::Bulletin,
            "VK2DOT",
            "WX",
            "WW",
            "BID123",
            "Weather2",
            b"data2",
            &[],
            &store,
        );
        assert_eq!(result, Err(Rejection::DuplicateBid("BID123".to_owned())));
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
            engine.route_new_message_with_profiles(&msg, None, None, &store).unwrap();

        assert_eq!(queued, vec![id("W1AW")]);
        assert_eq!(store.pending_for_remote(&id("W1AW")).unwrap(), vec![msg_id]);
    }

    #[test]
    fn no_remotes_returns_empty() {
        let engine = ForwardEngine::new(vec![], "TEST".into());
        assert_eq!(engine.remote_count(), 0);
        assert!(engine.remote_id(&id("W1AW")).is_none());
    }

    #[test]
    fn remote_id_lookup() {
        let partners = vec![make_partner("W1AW", 60), make_partner("VK2DOT", 120)];
        let engine = ForwardEngine::new(partners, "TEST".into());
        assert_eq!(engine.remote_id(&id("W1AW")), Some(&id("W1AW")));
        assert_eq!(engine.remote_id(&id("VK2DOT")), Some(&id("VK2DOT")));
        assert!(engine.remote_id(&id("NOBODY")).is_none());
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

        engine.route_new_message_with_wp(&msg, Some(&wp), &store).unwrap();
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

        engine.route_new_message(&msg, &store).unwrap();
        assert!(!store.pending_for_remote(&id("W1AW")).unwrap().contains(&msg_id));
    }

    #[test]
    fn remote_script_returns_script() {
        let mut p = make_partner("W1AW", 60);
        p.connect_script = vec!["C RELAY".into(), "C W1AW".into()];
        let engine = ForwardEngine::new(vec![p], "TEST".into());
        let w1aw = id("W1AW");
        let script = engine.remote_script(&w1aw);
        assert_eq!(script.len(), 2);
        assert_eq!(script[0], "C RELAY");
    }

    #[test]
    fn remote_script_empty_when_no_script() {
        let p = make_partner("W1AW", 60);
        let engine = ForwardEngine::new(vec![p], "TEST".into());
        let w1aw = id("W1AW");
        assert!(engine.remote_script(&w1aw).is_empty());
    }

    #[test]
    fn remote_script_unknown_returns_empty() {
        let engine = ForwardEngine::new(vec![], "TEST".into());
        let w1aw = id("W1AW");
        assert!(engine.remote_script(&w1aw).is_empty());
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

        let result = engine.run_housekeeping(&store, &config, ts(100_000));
        assert!(result.bids_removed > 0 || result.expired > 0);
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
        // Auto-generated BID should be "id_from"
        assert!(queue[0].proposal.bid.contains("N7LEM"));
    }

    // --- Forward display command tests ---

    #[test]
    fn fwd_queue_empty() {
        let dir = TempDir::new().unwrap();
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        let result = engine.fwd_queue(None, &store);
        assert!(result.contains("No messages queued"));
    }

    #[test]
    fn fwd_queue_summary() {
        let dir = TempDir::new().unwrap();
        let partners = vec![make_partner("W1AW", 60), make_partner("VK2DOT", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        let hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
        let msg_id = store.create_message(hdr, "wx data").unwrap();

        // Enqueue for W1AW only
        store.enqueue_for_remotes(msg_id, vec![id("W1AW")]).unwrap();

        let result = engine.fwd_queue(None, &store);
        assert!(result.contains("W1AW"));
        assert!(result.contains(": 1 waiting"));
        assert!(!result.contains("VK2DOT"));
    }

    #[test]
    fn fwd_queue_detail_by_bbs() {
        let dir = TempDir::new().unwrap();
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        let hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
        let msg_id = store.create_message(hdr, "wx data").unwrap();
        store.enqueue_for_remotes(msg_id, vec![id("W1AW")]).unwrap();

        let result = engine.fwd_queue(Some("W1AW"), &store);
        assert!(result.contains("Messages queued for W1AW"));
        assert!(result.contains("WX"));
    }

    #[test]
    fn fwd_queue_detail_unknown_bbs() {
        let dir = TempDir::new().unwrap();
        let engine = ForwardEngine::new(vec![], "TEST".into());
        let store = message_store::Handle::open(&dir.path().join("test.db")).unwrap();

        let result = engine.fwd_queue(Some("NOBODY"), &store);
        assert!(result.contains("not found"));
    }

    #[test]
    fn fwd_show_partner() {
        let mut p = make_partner("W1AW", 300);
        p.reverse_flag = true;
        p.send_new = true;
        let engine = ForwardEngine::new(vec![p], "TEST".into());

        assert_eq!(
            engine.fwd_show("W1AW"),
            "W1AW\n  calls out every 5m, reverse every 5m\n  \
             answers a poll: yes   sends new at once: yes\n"
        );
    }

    #[test]
    fn fwd_show_unknown_partner() {
        let engine = ForwardEngine::new(vec![], "TEST".into());

        let result = engine.fwd_show("NOBODY");
        assert!(result.contains("not found"));
    }

    #[test]
    fn find_remote_by_id() {
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());

        assert_eq!(engine.find_remote(&id("W1AW")), Some(0));
        assert_eq!(engine.find_remote(&id("NOBODY")), None);
    }

    #[test]
    fn remote_config_access() {
        let partners = vec![make_partner("W1AW", 60)];
        let engine = ForwardEngine::new(partners, "TEST".into());

        let w1aw = id("W1AW");
        let cfg = engine.remote_config(&w1aw).unwrap();
        assert!(cfg.id.as_ref().is_some_and(|sid| sid.to_string() == "W1AW"));
        assert!(engine.remote_config(&id("NOBODY")).is_none());
    }

    #[test]
    fn a_proposal_the_filters_would_refuse_is_refused_before_its_body_comes() {
        let dir = TempDir::new().unwrap();
        let store = message_store::Handle::open(&dir.path().join("mail.db")).unwrap();
        let mut engine = ForwardEngine::new(Vec::new(), "N7LEM".to_owned());
        engine.filter_config = FilterConfig {
            rej_from: vec!["W1AW".into()],
            fbb_filters: vec![crate::mail::filters::FbbFilter {
                action: 'R',
                msg_type: 'B',
                from: String::new(),
                at: String::new(),
                to: String::new(),
                bid: String::new(),
                max_len: 5000,
            }],
            ..FilterConfig::default()
        };

        let proposed = |kind, from: &str, size| Proposal {
            format: crate::mail::fbb::proposal::ProposalFormat::Ascii,
            msg_type: kind,
            from: from.to_owned(),
            to: "ALL".to_owned(),
            at_bbs: "NOAM".to_owned(),
            bid: String::new(),
            size,
            compressed_size: 0,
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

        assert_eq!(result.non_delivery_reports, 1);
        let all = store.all_headers().unwrap();
        let ndr =
            all.iter().find(|h| h.to == "K1ABC").expect("its sender is told it was not delivered");
        assert_eq!(ndr.from, "SYSTEM");
        assert!(ndr.subject.contains("undelivered"), "{}", ndr.subject);

        let report =
            all.iter().find(|h| h.to == "SYSOP").expect("the sysop is told what the run did");
        assert_eq!(report.subject, "Housekeeping");
        let body = store.read_body(report.id).unwrap();
        assert!(body.contains("expired=0"), "{body}");
        assert!(body.contains("Traffic Report:"), "{body}");
    }
}
