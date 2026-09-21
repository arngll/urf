// SPDX-License-Identifier: MIT

//! Housekeeping — age-based message expiry, purge, BID cleanup.
//!
//! Pure logic: no I/O. The caller (ForwardEngine or tick loop) owns the
//! message store and forward state store and passes them in.

use std::collections::HashSet;

use crate::mail::sysop;
use crate::types::config::LifetimeOverride;
use crate::types::message;
use jiff::{SignedDuration, Timestamp};

/// Configuration for housekeeping lifetimes.
///
/// Granular per-status/per-type lifetimes:
/// - PR: Personal Read
/// - PUR: Personal Unread (status = New, type = Personal)
/// - PF: Personal Forwarded
/// - PNF: Personal Not Forwarded (status = New, type = Personal, no fwd pending)
/// - BF: Bulletin Forwarded
/// - BNF: Bulletin Not Forwarded
/// - NTSD: Traffic Delivered (read)
/// - NTSF: Traffic Forwarded
/// - NTSU: Traffic Unforwarded
#[derive(Debug, Clone)]
pub struct HousekeepingConfig {
    /// PR — Personal, Read by recipient.
    pub personal_read: SignedDuration,
    /// PUR — Personal, Unread (New, not forwarded).
    pub personal_unread: SignedDuration,
    /// PF — Personal, Forwarded.
    pub personal_forwarded: SignedDuration,
    /// PNF — Personal, Not Forwarded (fwd pending but not yet done).
    pub personal_not_forwarded: SignedDuration,
    /// BF — Bulletin, Forwarded.
    pub bulletin_forwarded: SignedDuration,
    /// BNF — Bulletin, Not Forwarded.
    pub bulletin_not_forwarded: SignedDuration,
    /// NTSD — Traffic, Delivered (read).
    pub traffic_delivered: SignedDuration,
    /// NTSF — Traffic, Forwarded.
    pub traffic_forwarded: SignedDuration,
    /// NTSU — Traffic, Unforwarded.
    pub traffic_unforwarded: SignedDuration,
    /// BID dedup entry lifetime.
    pub bid_lifetime: SignedDuration,
    /// Per-sender lifetime overrides (bulletin only).
    pub lifetime_from: Vec<LifetimeOverride>,
    /// Per-recipient lifetime overrides (bulletin only).
    pub lifetime_to: Vec<LifetimeOverride>,
    /// Per-BBS (via/@) lifetime overrides (bulletin only).
    pub lifetime_at: Vec<LifetimeOverride>,
}

impl Default for HousekeepingConfig {
    fn default() -> Self {
        Self {
            personal_read: SignedDuration::from_hours(24 * 30),
            personal_unread: SignedDuration::from_hours(24 * 30),
            personal_forwarded: SignedDuration::from_hours(24 * 30),
            personal_not_forwarded: SignedDuration::from_hours(24 * 30),
            bulletin_forwarded: SignedDuration::from_hours(24 * 30),
            bulletin_not_forwarded: SignedDuration::from_hours(24 * 30),
            traffic_delivered: SignedDuration::from_hours(24 * 30),
            traffic_forwarded: SignedDuration::from_hours(24 * 30),
            traffic_unforwarded: SignedDuration::from_hours(24 * 30),
            bid_lifetime: SignedDuration::from_hours(24 * 60),
            lifetime_from: Vec::new(),
            lifetime_to: Vec::new(),
            lifetime_at: Vec::new(),
        }
    }
}

impl HousekeepingConfig {
    /// Simple 4-field constructor for backward compatibility.
    pub(crate) fn simple(
        personal: SignedDuration,
        bulletin: SignedDuration,
        traffic: SignedDuration,
        bid: SignedDuration,
    ) -> Self {
        Self {
            personal_read: personal,
            personal_unread: personal,
            personal_forwarded: personal,
            personal_not_forwarded: personal,
            bulletin_forwarded: bulletin,
            bulletin_not_forwarded: bulletin,
            traffic_delivered: traffic,
            traffic_forwarded: traffic,
            traffic_unforwarded: traffic,
            bid_lifetime: bid,
            lifetime_from: Vec::new(),
            lifetime_to: Vec::new(),
            lifetime_at: Vec::new(),
        }
    }

    /// Build housekeeping configuration from station config.
    ///
    /// Returns `None` if `mail` is `None` (BBS disabled).
    pub fn from_station_config(config: &crate::types::station::Config) -> Option<Self> {
        let m = config.mail()?;
        let mut hk = Self::simple(
            SignedDuration::from_hours(24 * m.personal_lifetime_days as i64),
            SignedDuration::from_hours(24 * m.bulletin_lifetime_days as i64),
            SignedDuration::from_hours(24 * m.traffic_lifetime_days as i64),
            SignedDuration::from_hours(24 * m.bid_lifetime_days as i64),
        );
        hk.lifetime_from = m.lifetime_from.clone();
        hk.lifetime_to = m.lifetime_to.clone();
        hk.lifetime_at = m.lifetime_at.clone();
        Some(hk)
    }
}

/// Results of a housekeeping run.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HousekeepingResult {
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

/// Find log files older than `max_age` in `log_dir`.
///
/// Scans for `*.log` files whose mtime exceeds the given age threshold.
/// Returns the list of paths to delete; the caller is responsible for
/// performing the actual filesystem deletions at the IO boundary.
pub fn find_old_log_files(
    log_dir: &std::path::Path,
    max_age: std::time::Duration,
    now: std::time::SystemTime,
) -> Vec<std::path::PathBuf> {
    use std::fs;
    let mut old_files = Vec::new();

    let entries = match fs::read_dir(log_dir) {
        Ok(e) => e,
        Err(_) => return old_files,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "log")
            && let Ok(meta) = fs::metadata(&path)
            && let Ok(modified) = meta.modified()
            && let Ok(age) = now.duration_since(modified)
            && age > max_age
        {
            old_files.push(path);
        }
    }

    old_files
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
    match (header.read, header.forwarded_at.is_some(), queued.contains(&header.id)) {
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
    fn bulletin_life(
        &self,
        header: &message::Header,
        queued: &HashSet<message::Id>,
    ) -> SignedDuration {
        named(&self.lifetime_from, &header.from)
            .or_else(|| named(&self.lifetime_to, &header.to))
            .or_else(|| named(&self.lifetime_at, &header.at))
            .unwrap_or(match stage(header, queued) {
                Stage::Waiting | Stage::Queued => self.bulletin_not_forwarded,
                Stage::Read | Stage::Forwarded => self.bulletin_forwarded,
            })
    }

    fn lives(
        &self,
        header: &message::Header,
        queued: &HashSet<message::Id>,
    ) -> (Timestamp, SignedDuration) {
        let since = |at: Option<Timestamp>| at.unwrap_or(header.created);
        match header.msg_type {
            message::Type::Personal => match stage(header, queued) {
                Stage::Read => (since(header.read_at), self.personal_read),
                Stage::Forwarded => (since(header.forwarded_at), self.personal_forwarded),
                Stage::Queued => (header.created, self.personal_not_forwarded),
                Stage::Waiting => (header.created, self.personal_unread),
            },
            message::Type::Bulletin => (header.created, self.bulletin_life(header, queued)),
            message::Type::Traffic => match (header.forwarded_at, stage(header, queued)) {
                (Some(at), _) => (at, self.traffic_forwarded),
                (None, Stage::Read) => (since(header.read_at), self.traffic_delivered),
                (None, _) => (header.created, self.traffic_unforwarded),
            },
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
            && header.from != sysop::SYSTEM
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
        h.id, h.to, h.subject, h.created,
    );
    sysop::from_system(
        h.from.clone(),
        format!("NDR: Message {} to {} undelivered", h.id, h.to),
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
        message::Header {
            id,
            msg_type: mt,
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            at: String::new(),
            bid: String::new(),
            subject: "Test".into(),
            body_length: 0,
            created,
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        }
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
        let config = HousekeepingConfig::simple(secs(1000), days(30), days(30), days(60));
        let headers = vec![make_header(message::Id(1), message::Type::Personal, ts(98_000))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn skip_young_personal() {
        let now = ts(100_000);
        let config = HousekeepingConfig::simple(secs(5000), days(30), days(30), days(60));
        let headers = vec![make_header(message::Id(1), message::Type::Personal, ts(99_000))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn expire_bulletin() {
        let now = ts(100_000);
        let config = HousekeepingConfig::simple(days(30), secs(500), days(30), days(60));
        let headers = vec![make_header(message::Id(1), message::Type::Bulletin, ts(99_000))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn expire_traffic() {
        let now = ts(100_000);
        let config = HousekeepingConfig::simple(days(30), days(30), secs(500), days(60));
        let headers = vec![make_header(message::Id(1), message::Type::Traffic, ts(99_000))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn skip_already_killed() {
        let now = ts(100_000);
        let config = HousekeepingConfig::simple(secs(100), days(30), days(30), days(60));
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
        let config = HousekeepingConfig::simple(days(30), days(30), days(30), days(60));
        // Created 1 day in the future (within 7-day tolerance)
        let headers = vec![make_header(message::Id(1), message::Type::Personal, now + days(1))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn mixed_types() {
        let now = ts(100_000);
        // personal=5000s, bulletin=500s, traffic=1000s
        let config = HousekeepingConfig::simple(secs(5000), secs(500), secs(1000), days(60));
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
        let config = HousekeepingConfig::simple(secs(1000), days(30), days(30), days(60));
        // Exactly at boundary — age == lifetime, not > lifetime
        let headers = vec![make_header(message::Id(1), message::Type::Personal, ts(99_000))];
        let expired = expire(&headers, &queued(&[]), &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn personal_read_uses_read_at() {
        let now = ts(100_000);
        // personal_read=500s, but message was read recently at now-100
        let config = HousekeepingConfig {
            personal_read: secs(500),
            ..HousekeepingConfig::simple(secs(500), days(30), days(30), days(60))
        };
        let mut hdr = make_header(message::Id(1), message::Type::Personal, ts(90_000));
        hdr.read = true;
        hdr.read_at = Some(ts(99_900)); // read recently
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        assert!(expired.is_empty(), "should not expire: read_at is recent");
    }

    #[test]
    fn personal_read_expires_from_read_at() {
        let now = ts(100_000);
        let config =
            HousekeepingConfig { personal_read: secs(500), ..HousekeepingConfig::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Personal, ts(90_000));
        hdr.read = true;
        hdr.read_at = Some(ts(99_000)); // read long ago
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn personal_forwarded_uses_forwarded_at() {
        let now = ts(100_000);
        let config =
            HousekeepingConfig { personal_forwarded: secs(500), ..HousekeepingConfig::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Personal, ts(90_000));
        hdr.forwarded_at = Some(ts(99_900)); // forwarded recently
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        assert!(expired.is_empty(), "forwarded recently, should keep");
    }

    #[test]
    fn traffic_forwarded_uses_forwarded_at() {
        let now = ts(100_000);
        let config =
            HousekeepingConfig { traffic_forwarded: secs(500), ..HousekeepingConfig::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Traffic, ts(90_000));
        hdr.forwarded_at = Some(ts(99_000)); // forwarded long ago
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn traffic_delivered_uses_read_at() {
        let now = ts(100_000);
        let config =
            HousekeepingConfig { traffic_delivered: secs(500), ..HousekeepingConfig::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Traffic, ts(90_000));
        hdr.read = true;
        hdr.read_at = Some(ts(99_900)); // delivered recently
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn bulletin_forwarded_always_uses_created() {
        let now = ts(100_000);
        let config =
            HousekeepingConfig { bulletin_forwarded: secs(5000), ..HousekeepingConfig::default() };
        // Bulletin forwarded: C uses datecreated, not datechanged
        let mut hdr = make_header(message::Id(1), message::Type::Bulletin, ts(90_000));
        hdr.forwarded_at = Some(ts(99_900)); // forwarded recently, but created long ago
        let expired = expire(&[hdr], &queued(&[]), &config, now).ids;
        // Should expire based on created (10000 > 5000), not forwarded_at
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn granular_personal_status_lifetimes() {
        let now = ts(100_000);
        let config = HousekeepingConfig {
            personal_read: secs(10_000),
            personal_unread: secs(2000),
            personal_forwarded: secs(5000),
            personal_not_forwarded: secs(3000),
            ..Default::default()
        };
        // Unread personal, age 3000 > unread limit 2000 -> expire
        let h1 = make_header(message::Id(1), message::Type::Personal, ts(97_000));
        // Read personal, read_at 3000 ago < read limit 10000 -> keep
        let mut h2 = make_header(message::Id(2), message::Type::Personal, ts(80_000));
        h2.read = true;
        h2.read_at = Some(ts(97_000));
        // Forwarded personal, forwarded_at 6000 ago > fwd limit 5000 -> expire
        let mut h3 = make_header(message::Id(3), message::Type::Personal, ts(80_000));
        h3.forwarded_at = Some(ts(94_000));

        let expired = expire(&[h1, h2, h3], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1), message::Id(3)]);
    }

    #[test]
    fn a_personal_message_queued_for_a_partner_lives_by_personal_not_forwarded() {
        let now = ts(100_000);
        let config = HousekeepingConfig {
            personal_unread: secs(2000),
            personal_not_forwarded: secs(3000),
            ..Default::default()
        };
        let waiting = make_header(message::Id(1), message::Type::Personal, ts(97_500));
        let queued_young = make_header(message::Id(2), message::Type::Personal, ts(97_500));
        let queued_old = make_header(message::Id(3), message::Type::Personal, ts(96_000));

        let expiry = expire(&[waiting, queued_young, queued_old], &queued(&[2, 3]), &config, now);
        assert_eq!(expiry.ids, vec![message::Id(1), message::Id(3)]);
        assert_eq!(
            expiry
                .non_delivery_reports
                .iter()
                .map(|(report, _)| report.subject.as_str())
                .collect::<Vec<_>>(),
            ["NDR: Message 1 to VK2DOT undelivered", "NDR: Message 3 to VK2DOT undelivered"]
        );
    }

    // --- lifetime_from/lifetime_to/lifetime_at override tests ---

    #[test]
    fn ltfrom_override_extends_bulletin_lifetime() {
        let now = ts(200 * 86400); // ~200 days in epoch
        let mut config = HousekeepingConfig::simple(days(30), days(30), days(30), days(60));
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
        let mut config = HousekeepingConfig::simple(days(30), days(30), days(30), days(60));
        // lifetime_to: messages to WX get 60-day lifetime
        config.lifetime_to = vec![LifetimeOverride { call: "WX".into(), days: 60 }];

        // Bulletin to WX, 45 days old — within 60-day override
        let mut h1 = make_header(message::Id(1), message::Type::Bulletin, now - days(45));
        h1.to = "WX".into();

        // Bulletin to ALLUSA, 45 days old — exceeds default 30 days
        let mut h2 = make_header(message::Id(2), message::Type::Bulletin, now - days(45));
        h2.to = "ALLUSA".into();

        let expired = expire(&[h1, h2], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(2)], "WX message should be kept (60-day override)");
    }

    #[test]
    fn ltat_override_extends_bulletin_lifetime() {
        let now = ts(200 * 86400);
        let mut config = HousekeepingConfig::simple(days(30), days(30), days(30), days(60));
        // lifetime_at: messages at ARRL get 120-day lifetime
        config.lifetime_at = vec![LifetimeOverride { call: "ARRL".into(), days: 120 }];

        // Bulletin at ARRL, 100 days old — within 120-day override
        let mut h1 = make_header(message::Id(1), message::Type::Bulletin, now - days(100));
        h1.at = "ARRL".into();

        // Bulletin at WW, 100 days old — exceeds default 30 days
        let mut h2 = make_header(message::Id(2), message::Type::Bulletin, now - days(100));
        h2.at = "WW".into();

        let expired = expire(&[h1, h2], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(2)], "ARRL message should be kept (120-day override)");
    }

    #[test]
    fn ltfrom_takes_priority_over_ltto() {
        let now = ts(200 * 86400);
        let mut config = HousekeepingConfig::simple(days(30), days(30), days(30), days(60));
        // lifetime_from: from N7LEM gets 10 days
        config.lifetime_from = vec![LifetimeOverride { call: "N7LEM".into(), days: 10 }];
        // lifetime_to: to WX gets 90 days
        config.lifetime_to = vec![LifetimeOverride { call: "WX".into(), days: 90 }];

        // Bulletin from N7LEM to WX, 15 days old
        // lifetime_from (10 days) should take priority over lifetime_to (90 days)
        let mut h = make_header(message::Id(1), message::Type::Bulletin, now - days(15));
        h.from = "N7LEM".into();
        h.to = "WX".into();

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
        let mut config = HousekeepingConfig::simple(days(30), days(30), days(30), days(60));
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
        let mut config = HousekeepingConfig::simple(days(30), days(30), days(30), days(60));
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
        let mut config = HousekeepingConfig::simple(days(30), days(30), days(30), days(60));
        // lifetime_to: bulletins to WX get 60-day lifetime — applies to BNF too
        config.lifetime_to = vec![LifetimeOverride { call: "WX".into(), days: 60 }];

        // Unforwarded bulletin to WX, 45 days old
        let mut h = make_header(message::Id(1), message::Type::Bulletin, now - days(45));
        h.to = "WX".into();
        // Default state is already unforwarded (no forwarded_at) = BNF

        let expired = expire(&[h], &queued(&[]), &config, now).ids;
        assert!(expired.is_empty(), "BNF to WX should use 60-day override");
    }

    #[test]
    fn no_override_uses_default() {
        let now = ts(200 * 86400);
        let mut config = HousekeepingConfig::simple(days(30), days(30), days(30), days(60));
        // Overrides exist but don't match this message
        config.lifetime_from = vec![LifetimeOverride { call: "SOMEONE".into(), days: 90 }];

        let h = make_header(message::Id(1), message::Type::Bulletin, now - days(50));
        let expired = expire(&[h], &queued(&[]), &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)], "no matching override, default 30 days applies");
    }
}
