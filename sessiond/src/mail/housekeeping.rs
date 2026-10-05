// SPDX-License-Identifier: ISC

//! Housekeeping — age-based message expiry, purge, BID cleanup.
//!
//! Pure logic: no I/O. The caller (ForwardEngine or tick loop) owns the
//! message store and passes it in.

use std::collections::HashSet;
use std::path::PathBuf;

use crate::mail::sysop;
use crate::types::config::LifetimeOverride;
use crate::types::message;
use jiff::{SignedDuration, Timestamp};

/// Configuration for housekeeping lifetimes.
#[derive(Debug, Clone)]
pub struct HousekeepingConfig {
    pub personal: SignedDuration,
    pub bulletin: SignedDuration,
    pub traffic: SignedDuration,
    pub bid: SignedDuration,
    /// Per-sender lifetime overrides (bulletin only).
    pub lifetime_from: Vec<LifetimeOverride>,
    /// Per-recipient lifetime overrides (bulletin only).
    pub lifetime_to: Vec<LifetimeOverride>,
    /// Per-BBS (via/@) lifetime overrides (bulletin only).
    pub lifetime_at: Vec<LifetimeOverride>,
    pub packet_logs: Option<PacketLogs>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketLogs {
    pub dir: PathBuf,
    pub keep: SignedDuration,
}

impl Default for HousekeepingConfig {
    fn default() -> Self {
        Self {
            personal: SignedDuration::from_hours(24 * 30),
            bulletin: SignedDuration::from_hours(24 * 30),
            traffic: SignedDuration::from_hours(24 * 30),
            bid: SignedDuration::from_hours(24 * 60),
            lifetime_from: Vec::new(),
            lifetime_to: Vec::new(),
            lifetime_at: Vec::new(),
            packet_logs: None,
        }
    }
}

impl HousekeepingConfig {
    /// Build housekeeping configuration from station config.
    ///
    /// Returns `None` if `mail` is `None` (BBS disabled).
    pub fn from_station_config(config: &crate::types::station::Config) -> Option<Self> {
        let m = config.mail()?;
        Some(Self {
            personal: days(m.lifetimes.personal),
            bulletin: days(m.lifetimes.bulletin),
            traffic: days(m.lifetimes.traffic),
            bid: days(m.lifetimes.bid),
            lifetime_from: m.lifetimes.from.clone(),
            lifetime_to: m.lifetimes.to.clone(),
            lifetime_at: m.lifetimes.at.clone(),
            packet_logs: m
                .maint
                .as_ref()
                .and_then(|maint| maint.packet_log_days)
                .map(|kept| PacketLogs { dir: config.storage.data_dir.clone(), keep: days(kept) }),
        })
    }
}

/// Results of a housekeeping run.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct HousekeepingResult {
    pub expired: usize,
    pub purged: usize,
    pub bids_removed: usize,
    pub old_logs_deleted: usize,
    pub non_delivery_reports: usize,
}

impl std::fmt::Display for HousekeepingResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "expired={}, purged={}, bids_removed={}, logs_deleted={}, ndr={}",
            self.expired,
            self.purged,
            self.bids_removed,
            self.old_logs_deleted,
            self.non_delivery_reports,
        )
    }
}

/// Generate a traffic report showing per-type message counts.
pub(crate) fn generate_traffic_report(headers: &[message::Header]) -> String {
    let mut personal = 0u32;
    let mut bulletins = 0u32;
    let mut traffic = 0u32;
    let mut held = 0u32;
    let mut killed = 0u32;

    for h in headers {
        if h.killed {
            killed += 1;
        } else if h.held {
            held += 1;
        } else {
            match h.msg_type {
                message::Type::Personal => personal += 1,
                message::Type::Bulletin => bulletins += 1,
                message::Type::Traffic => traffic += 1,
            }
        }
    }

    format!(
        "Traffic Report:\n  Personal: {}\n  Bulletins: {}\n  Traffic: {}\n  Held: {}\n  Killed: {}\n  Total: {}\n",
        personal,
        bulletins,
        traffic,
        held,
        killed,
        headers.len()
    )
}

/// Maximum future-date tolerance.  Messages with `created > now + FUTURE_TOLERANCE`
/// are considered bogus and killed immediately.
const FUTURE_TOLERANCE: SignedDuration = SignedDuration::new(7 * 24 * 3600, 0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Read,
    Forwarded,
    Queued,
    Waiting,
}

fn stage(header: &message::Header, queued: &HashSet<message::Id>) -> Stage {
    match (header.read_at.is_some(), header.forwarded_at.is_some(), queued.contains(&header.id)) {
        (true, _, _) => Stage::Read,
        (false, true, _) => Stage::Forwarded,
        (false, false, true) => Stage::Queued,
        (false, false, false) => Stage::Waiting,
    }
}

fn days(days: u32) -> SignedDuration {
    SignedDuration::from_hours(24 * i64::from(days))
}

fn named(overrides: &[LifetimeOverride], call: &str) -> Option<SignedDuration> {
    overrides.iter().find(|over| over.call.eq_ignore_ascii_case(call)).map(|over| days(over.days))
}

impl HousekeepingConfig {
    fn bulletin_life(&self, header: &message::Header) -> SignedDuration {
        let columns = header.dst.columns();
        named(&self.lifetime_from, &header.from.to_string())
            .or_else(|| named(&self.lifetime_to, &columns.to))
            .or_else(|| named(&self.lifetime_at, &columns.at))
            .unwrap_or(self.bulletin)
    }

    fn lives(
        &self,
        header: &message::Header,
        queued: &HashSet<message::Id>,
    ) -> (Timestamp, SignedDuration) {
        let since = |at: Option<Timestamp>| at.unwrap_or(header.created);
        match header.msg_type {
            message::Type::Personal => (
                match stage(header, queued) {
                    Stage::Read => since(header.read_at),
                    Stage::Forwarded => since(header.forwarded_at),
                    Stage::Queued | Stage::Waiting => header.created,
                },
                self.personal,
            ),
            message::Type::Bulletin => (header.created, self.bulletin_life(header)),
            message::Type::Traffic => {
                (header.forwarded_at.or(header.read_at).unwrap_or(header.created), self.traffic)
            }
        }
    }

    pub(crate) fn is_over(
        &self,
        header: &message::Header,
        queued: &HashSet<message::Id>,
        now: Timestamp,
    ) -> bool {
        if header.killed {
            return false;
        }
        if header.created > now + FUTURE_TOLERANCE {
            return true;
        }
        let (from, lasts) = self.lives(header, queued);
        from + lasts < now
    }
}

pub(crate) struct Expiry {
    pub ids: Vec<message::Id>,
    pub non_delivery_reports: Vec<(message::Header, String)>,
}

pub(crate) fn expire(
    headers: &[message::Header],
    queued: &HashSet<message::Id>,
    config: &HousekeepingConfig,
    now: Timestamp,
) -> Expiry {
    let mut expiry = Expiry { ids: Vec::new(), non_delivery_reports: Vec::new() };
    for header in headers.iter().filter(|header| config.is_over(header, queued, now)) {
        expiry.ids.push(header.id);
        if header.msg_type == message::Type::Personal
            && matches!(stage(header, queued), Stage::Waiting | Stage::Queued)
            && !header.delivered
            && !header.from.is(sysop::SYSTEM)
        {
            expiry.non_delivery_reports.push(non_delivery_report(header, now));
        }
    }
    expiry
}

fn non_delivery_report(h: &message::Header, now: Timestamp) -> (message::Header, String) {
    let body = format!(
        "Non-delivery report:\n\
         Your message #{} to {} was not delivered.\n\
         Subject: {}\n\
         Date: {}\n\
         The message has expired.\n",
        h.id, h.dst, h.subject, h.created,
    );
    sysop::from_system(
        (&h.from).into(),
        format!("NDR: Message {} to {} undelivered", h.id, h.dst),
        body,
        now,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    fn make_header(id: message::Id, mt: message::Type, created: Timestamp) -> message::Header {
        crate::test_util::header(id.0, mt, "N7LEM", "VK2DOT", "Test", created)
    }

    fn queued(ids: &[u32]) -> HashSet<message::Id> {
        ids.iter().map(|id| message::Id(*id)).collect()
    }

    fn secs(s: i64) -> SignedDuration {
        SignedDuration::from_secs(s)
    }

    fn days(d: i64) -> SignedDuration {
        SignedDuration::from_hours(24 * d)
    }

    #[test]
    fn expire_personal_old() {
        let now = ts(100_000);
        // make_header creates New status, so personal_unread applies
        let config = HousekeepingConfig {
            personal: secs(1000),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        let headers = vec![make_header(message::Id(1), message::Type::Personal, ts(98_000))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn skip_young_personal() {
        let now = ts(100_000);
        let config = HousekeepingConfig {
            personal: secs(5000),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        let headers = vec![make_header(message::Id(1), message::Type::Personal, ts(99_000))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn expire_bulletin() {
        let now = ts(100_000);
        let config = HousekeepingConfig {
            personal: days(30),
            bulletin: secs(500),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        let headers = vec![make_header(message::Id(1), message::Type::Bulletin, ts(99_000))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn expire_traffic() {
        let now = ts(100_000);
        let config = HousekeepingConfig {
            personal: days(30),
            bulletin: days(30),
            traffic: secs(500),
            bid: days(60),
            ..Default::default()
        };
        let headers = vec![make_header(message::Id(1), message::Type::Traffic, ts(99_000))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn skip_already_killed() {
        let now = ts(100_000);
        let config = HousekeepingConfig {
            personal: secs(100),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        let mut hdr = make_header(message::Id(1), message::Type::Personal, ts(99_800));
        hdr.killed = true;
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn future_date_killed() {
        let now = ts(100_000);
        let config = HousekeepingConfig::default();
        // Created 30 days in the future (well beyond 7-day tolerance)
        let headers = vec![make_header(message::Id(1), message::Type::Personal, now + days(30))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn near_future_not_killed() {
        let now = ts(100_000);
        let config = HousekeepingConfig {
            personal: days(30),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        // Created 1 day in the future (within 7-day tolerance)
        let headers = vec![make_header(message::Id(1), message::Type::Personal, now + days(1))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn mixed_types() {
        let now = ts(100_000);
        // personal=5000s, bulletin=500s, traffic=1000s
        let config = HousekeepingConfig {
            personal: secs(5000),
            bulletin: secs(500),
            traffic: secs(1000),
            bid: days(60),
            ..Default::default()
        };
        let headers = vec![
            make_header(message::Id(1), message::Type::Personal, ts(99_000)), // young, keep
            make_header(message::Id(2), message::Type::Bulletin, ts(99_000)), // old, expire
            make_header(message::Id(3), message::Type::Traffic, ts(98_000)),  // old, expire
            make_header(message::Id(4), message::Type::Personal, ts(94_000)), // old, expire
        ];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(2), message::Id(3), message::Id(4)]);
    }

    #[test]
    fn empty_store() {
        let config = HousekeepingConfig::default();
        let expired = expire(&[], &queued(&[]), &config, ts(100_000)).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn exact_boundary_not_expired() {
        let now = ts(100_000);
        let config = HousekeepingConfig {
            personal: secs(1000),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        // Exactly at boundary — age == lifetime, not > lifetime
        let headers = vec![make_header(message::Id(1), message::Type::Personal, ts(99_000))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn personal_read_uses_read_at() {
        let now = ts(100_000);
        // personal_read=500s, but message was read recently at now-100
        let config = HousekeepingConfig { personal: secs(500), ..Default::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Personal, ts(90_000));
        hdr.read_at = Some(ts(99_900)); // read recently
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        assert!(expired.is_empty(), "should not expire: read_at is recent");
    }

    #[test]
    fn personal_read_expires_from_read_at() {
        let now = ts(100_000);
        let config = HousekeepingConfig { personal: secs(500), ..Default::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Personal, ts(90_000));
        hdr.read_at = Some(ts(99_000)); // read long ago
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn personal_forwarded_uses_forwarded_at() {
        let now = ts(100_000);
        let config = HousekeepingConfig { personal: secs(500), ..Default::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Personal, ts(90_000));
        hdr.forwarded_at = Some(ts(99_900)); // forwarded recently
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        assert!(expired.is_empty(), "forwarded recently, should keep");
    }

    #[test]
    fn traffic_forwarded_uses_forwarded_at() {
        let now = ts(100_000);
        let config = HousekeepingConfig { traffic: secs(500), ..Default::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Traffic, ts(90_000));
        hdr.forwarded_at = Some(ts(99_000)); // forwarded long ago
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn traffic_delivered_uses_read_at() {
        let now = ts(100_000);
        let config = HousekeepingConfig { traffic: secs(500), ..Default::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Traffic, ts(90_000));
        hdr.read_at = Some(ts(99_900)); // delivered recently
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn bulletin_forwarded_always_uses_created() {
        let now = ts(100_000);
        let config = HousekeepingConfig { bulletin: secs(5000), ..Default::default() };
        // Bulletin forwarded: C uses datecreated, not datechanged
        let mut hdr = make_header(message::Id(1), message::Type::Bulletin, ts(90_000));
        hdr.forwarded_at = Some(ts(99_900)); // forwarded recently, but created long ago
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        // Should expire based on created (10000 > 5000), not forwarded_at
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn a_personal_message_lives_from_the_timestamp_its_stage_names() {
        let now = ts(100_000);
        let config = HousekeepingConfig { personal: secs(5000), ..Default::default() };
        let h1 = make_header(message::Id(1), message::Type::Personal, ts(97_000));
        let mut h2 = make_header(message::Id(2), message::Type::Personal, ts(80_000));
        h2.read_at = Some(ts(97_000));
        let mut h3 = make_header(message::Id(3), message::Type::Personal, ts(80_000));
        h3.forwarded_at = Some(ts(94_000));

        let expired = expire(&[h1, h2, h3], &queued(&[]), &config, now).ids;
        assert_eq!(
            expired,
            vec![message::Id(3)],
            "created 3000 ago and read 3000 ago live; forwarded 6000 ago is over"
        );
    }

    #[test]
    fn a_queued_personal_message_past_its_life_is_reported_undelivered() {
        let now = ts(100_000);
        let config = HousekeepingConfig { personal: secs(3000), ..Default::default() };
        let waiting = make_header(message::Id(1), message::Type::Personal, ts(97_500));
        let queued_young = make_header(message::Id(2), message::Type::Personal, ts(97_500));
        let queued_old = make_header(message::Id(3), message::Type::Personal, ts(96_000));

        let expiry = expire(&[waiting, queued_young, queued_old], &queued(&[2, 3]), &config, now);
        assert_eq!(expiry.ids, vec![message::Id(3)]);
        assert_eq!(
            expiry
                .non_delivery_reports
                .iter()
                .map(|(report, _)| report.subject.as_str())
                .collect::<Vec<_>>(),
            ["NDR: Message 3 to VK2DOT undelivered"]
        );
    }

    // --- lifetime_from/lifetime_to/lifetime_at override tests ---

    #[test]
    fn ltfrom_override_extends_bulletin_lifetime() {
        let now = ts(200 * 86400); // ~200 days in epoch
        let mut config = HousekeepingConfig {
            personal: days(30),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        // lifetime_from: messages from N7LEM get 90-day lifetime
        config.lifetime_from = vec![LifetimeOverride { call: "N7LEM".into(), days: 90 }];

        // Bulletin from N7LEM, 50 days old — within 90-day override, should NOT expire
        let mut h1 = make_header(message::Id(1), message::Type::Bulletin, now - days(50));
        h1.from = "N7LEM".into();
        h1.forwarded_at = Some(now - days(50));

        // Bulletin from W1AW, 50 days old — exceeds default 30 days, should expire
        let mut h2 = make_header(message::Id(2), message::Type::Bulletin, now - days(50));
        h2.from = "W1AW".into();
        h2.forwarded_at = Some(now - days(50));

        let expired = expire(&[h1, h2], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(2)], "N7LEM message should be kept (90-day override)");
    }

    #[test]
    fn ltto_override_extends_bulletin_lifetime() {
        let now = ts(200 * 86400);
        let mut config = HousekeepingConfig {
            personal: days(30),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        // lifetime_to: messages to WX get 60-day lifetime
        config.lifetime_to = vec![LifetimeOverride { call: "WX".into(), days: 60 }];

        // Bulletin to WX, 45 days old — within 60-day override
        let mut h1 = make_header(message::Id(1), message::Type::Bulletin, now - days(45));
        h1.dst = crate::test_util::station("WX", "");

        // Bulletin to ALLUSA, 45 days old — exceeds default 30 days
        let mut h2 = make_header(message::Id(2), message::Type::Bulletin, now - days(45));
        h2.dst = crate::test_util::station("ALLUSA", "");

        let expired = expire(&[h1, h2], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(2)], "WX message should be kept (60-day override)");
    }

    #[test]
    fn ltat_override_extends_bulletin_lifetime() {
        let now = ts(200 * 86400);
        let mut config = HousekeepingConfig {
            personal: days(30),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        // lifetime_at: messages at ARRL get 120-day lifetime
        config.lifetime_at = vec![LifetimeOverride { call: "ARRL".into(), days: 120 }];

        // Bulletin at ARRL, 100 days old — within 120-day override
        let mut h1 = make_header(message::Id(1), message::Type::Bulletin, now - days(100));
        h1.dst = crate::test_util::station("VK2DOT", "ARRL");

        // Bulletin at WW, 100 days old — exceeds default 30 days
        let mut h2 = make_header(message::Id(2), message::Type::Bulletin, now - days(100));
        h2.dst = crate::test_util::station("VK2DOT", "WW");

        let expired = expire(&[h1, h2], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(2)], "ARRL message should be kept (120-day override)");
    }

    #[test]
    fn ltfrom_takes_priority_over_ltto() {
        let now = ts(200 * 86400);
        let mut config = HousekeepingConfig {
            personal: days(30),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        // lifetime_from: from N7LEM gets 10 days
        config.lifetime_from = vec![LifetimeOverride { call: "N7LEM".into(), days: 10 }];
        // lifetime_to: to WX gets 90 days
        config.lifetime_to = vec![LifetimeOverride { call: "WX".into(), days: 90 }];

        // Bulletin from N7LEM to WX, 15 days old
        // lifetime_from (10 days) should take priority over lifetime_to (90 days)
        let mut h = make_header(message::Id(1), message::Type::Bulletin, now - days(15));
        h.from = "N7LEM".into();
        h.dst = crate::test_util::station("WX", "");

        let expired = expire(&[h], &queued(&[]), &config, now).ids;
        assert_eq!(
            expired,
            vec![message::Id(1)],
            "lifetime_from (10 days) takes priority, so 15-day-old msg expires"
        );
    }

    #[test]
    fn override_shortens_bulletin_lifetime() {
        let now = ts(200 * 86400);
        let mut config = HousekeepingConfig {
            personal: days(30),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        // Override: messages from SPAM get only 3-day lifetime
        config.lifetime_from = vec![LifetimeOverride { call: "SPAM".into(), days: 3 }];

        let mut h = make_header(message::Id(1), message::Type::Bulletin, now - days(5));
        h.from = "SPAM".into();

        let expired = expire(&[h], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)], "SPAM message should expire after 3 days");
    }

    #[test]
    fn override_does_not_affect_personal_messages() {
        let now = ts(200 * 86400);
        let mut config = HousekeepingConfig {
            personal: days(30),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        // lifetime_from override — only applies to bulletins
        config.lifetime_from = vec![LifetimeOverride { call: "N7LEM".into(), days: 3 }];

        // Personal message from N7LEM, 10 days old — should use default 30-day personal lifetime
        let h = make_header(message::Id(1), message::Type::Personal, now - days(10));
        // h.from is already N7LEM from make_header

        let expired = expire(&[h], &queued(&[]), &config, now).ids;
        assert!(
            expired.is_empty(),
            "personal messages should not be affected by lifetime_from override"
        );
    }

    #[test]
    fn override_applies_to_bnf_bulletins() {
        let now = ts(200 * 86400);
        let mut config = HousekeepingConfig {
            personal: days(30),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        // lifetime_to: bulletins to WX get 60-day lifetime — applies to BNF too
        config.lifetime_to = vec![LifetimeOverride { call: "WX".into(), days: 60 }];

        // Unforwarded bulletin to WX, 45 days old
        let mut h = make_header(message::Id(1), message::Type::Bulletin, now - days(45));
        h.dst = crate::test_util::station("WX", "");
        // Default state is already unforwarded (no forwarded_at) = BNF

        let expired = expire(&[h], &queued(&[]), &config, now).ids;
        assert!(expired.is_empty(), "BNF to WX should use 60-day override");
    }

    #[test]
    fn no_override_uses_default() {
        let now = ts(200 * 86400);
        let mut config = HousekeepingConfig {
            personal: days(30),
            bulletin: days(30),
            traffic: days(30),
            bid: days(60),
            ..Default::default()
        };
        // Overrides exist but don't match this message
        config.lifetime_from = vec![LifetimeOverride { call: "SOMEONE".into(), days: 90 }];

        let h = make_header(message::Id(1), message::Type::Bulletin, now - days(50));
        let expired = expire(&[h], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)], "no matching override, default 30 days applies");
    }
}
