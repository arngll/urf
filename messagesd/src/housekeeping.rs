// SPDX-License-Identifier: ISC

//! Age-based expiry of messages, and the lifetimes that control it.
//!
//! This module is pure logic and does no I/O.  The caller owns the message
//! store and passes in what was read from it.

use bstr::BString;
use jiff::{SignedDuration, Timestamp};
use messagesd_client::message::Traffic;
use urf_config::{LifetimeOverride, Lifetimes};
use urf_mail::message;
use urf_store::StoreError;

use crate::store::message as message_store;
use crate::sysop;

/// Generate a traffic report showing per-type message counts.
pub(crate) fn generate_traffic_report(traffic: &Result<Traffic, StoreError>) -> String {
    let traffic = match traffic {
        Ok(traffic) => traffic,
        Err(e) => return format!("Traffic Report:\n  not known: {e}\n"),
    };
    format!(
        "Traffic Report:\n  Personal: {}\n  Bulletins: {}\n  Traffic: {}\n  Held: {}\n  Killed: {}\n  Total: {}\n",
        traffic.personal,
        traffic.bulletins,
        traffic.traffic,
        traffic.held,
        traffic.killed,
        traffic.total()
    )
}

pub(crate) fn days(days: u32) -> SignedDuration {
    SignedDuration::from_hours(24 * i64::from(days))
}

pub(crate) fn lifetimes(kept: &Lifetimes, now: Timestamp) -> message_store::Lifetimes {
    let named = |overrides: &[LifetimeOverride]| {
        overrides.iter().map(|over| (over.call.clone(), now - days(over.days))).collect()
    };
    message_store::Lifetimes {
        personal: now - days(kept.personal),
        traffic: now - days(kept.traffic),
        bulletin: now - days(kept.bulletin),
        bulletin_from: named(&kept.from),
        bulletin_to: named(&kept.to),
        bulletin_at: named(&kept.at),
    }
}

pub(crate) struct Expiry {
    pub ids: Vec<message::Id>,
    pub non_delivery_reports: Vec<(message::New, BString)>,
}

pub(crate) fn expire(expired: &[message::Entry], now: Timestamp) -> Expiry {
    let mut expiry = Expiry { ids: Vec::new(), non_delivery_reports: Vec::new() };
    for message::Entry { name, header } in expired {
        expiry.ids.push(header.id);
        if header.msg_type == message::Type::Personal
            && header.read_at.is_none()
            && header.forwarded_at.is_none()
            && !header.from.is(message::Sender::system().as_bstr())
        {
            expiry.non_delivery_reports.push(non_delivery_report(name, header, now));
        }
    }
    expiry
}

fn non_delivery_report(
    name: &message::Name,
    h: &message::Header,
    now: Timestamp,
) -> (message::New, BString) {
    let (name, dst) = (name.to_bstring(), h.dst.to_bstring());
    let body = bstr::concat([
        &b"Non-delivery report:\nYour message "[..],
        &name,
        b" to ",
        &dst,
        b" was not delivered.\nSubject: ",
        &h.subject,
        format!("\nDate: {}\nThe message has expired.\n", h.created).as_bytes(),
    ]);
    let subject = bstr::concat([&b"NDR: Message "[..], &name, b" to ", &dst, b" undelivered"]);
    sysop::from_system((&h.from).into(), subject.into(), body.into(), now)
}

#[cfg(test)]
mod tests {
    use messagesd_client::message::Requester;

    use super::*;
    use urf_mail::message::testing::originator;

    #[test]
    fn a_traffic_report_says_that_the_counts_are_not_known_when_they_cannot_be_read() {
        assert_eq!(
            generate_traffic_report(&Err(StoreError::Gone)),
            "Traffic Report:\n  not known: the store's thread is gone\n"
        );
    }

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    fn make_header(id: message::Id, mt: message::Type, created: Timestamp) -> message::Header {
        urf_mail::message::testing::header(id.0, mt, "N7LEM", "VK2DOT", "Test", created)
    }

    fn expire_in_store(headers: &[message::Header], config: &Lifetimes, now: Timestamp) -> Expiry {
        let store = crate::test_util::stores().messages;
        for header in headers {
            let new = message::New {
                msg_type: header.msg_type,
                from: header.from.clone(),
                dst: header.dst.clone(),
                bid: None,
                subject: header.subject.clone(),
                created: header.created,
                attachments: Vec::new(),
                held: header.held(),
            };
            let id = store.create_message(new, "").unwrap();
            assert_eq!(id, header.id, "headers are numbered from 1 in order");
            store.set_times(id, header.read_at, header.forwarded_at).unwrap();
            if header.killed {
                store.kill_by_ids(&[id], Requester::Station).unwrap();
            }
        }
        expire(&store.expired(&lifetimes(config, now)).unwrap(), now)
    }

    fn day(number: i64) -> Timestamp {
        ts(number * 86_400)
    }

    #[test]
    fn expire_personal_old() {
        let now = day(1000);
        // The message has not been read, so its age counts from when it
        // was created.
        let config =
            Lifetimes { personal: 10, bulletin: 30, traffic: 30, bid: 60, ..Default::default() };
        let headers = vec![make_header(message::Id(1), message::Type::Personal, day(980))];
        let expired = expire_in_store(&headers, &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn skip_young_personal() {
        let now = day(1000);
        let config =
            Lifetimes { personal: 50, bulletin: 30, traffic: 30, bid: 60, ..Default::default() };
        let headers = vec![make_header(message::Id(1), message::Type::Personal, day(990))];
        let expired = expire_in_store(&headers, &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn expire_bulletin() {
        let now = day(1000);
        let config =
            Lifetimes { personal: 30, bulletin: 5, traffic: 30, bid: 60, ..Default::default() };
        let headers = vec![make_header(message::Id(1), message::Type::Bulletin, day(990))];
        let expired = expire_in_store(&headers, &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn expire_traffic() {
        let now = day(1000);
        let config =
            Lifetimes { personal: 30, bulletin: 30, traffic: 5, bid: 60, ..Default::default() };
        let headers = vec![make_header(message::Id(1), message::Type::Traffic, day(990))];
        let expired = expire_in_store(&headers, &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn skip_already_killed() {
        let now = day(1000);
        let config =
            Lifetimes { personal: 1, bulletin: 30, traffic: 30, bid: 60, ..Default::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Personal, day(998));
        hdr.killed = true;
        let expired = expire_in_store(&[hdr], &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn a_message_created_after_the_present_time_is_kept() {
        let now = day(1000);
        let config = Lifetimes::default();
        let headers = vec![
            make_header(message::Id(1), message::Type::Personal, now + days(1)),
            make_header(message::Id(2), message::Type::Personal, now + days(30)),
            make_header(message::Id(3), message::Type::Bulletin, now + days(30)),
            make_header(message::Id(4), message::Type::Traffic, now + days(30)),
        ];
        let expired = expire_in_store(&headers, &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn mixed_types() {
        let now = day(1000);
        // personal=50 days, bulletin=5 days, traffic=10 days
        let config =
            Lifetimes { personal: 50, bulletin: 5, traffic: 10, bid: 60, ..Default::default() };
        let headers = vec![
            make_header(message::Id(1), message::Type::Personal, day(990)), // young, keep
            make_header(message::Id(2), message::Type::Bulletin, day(990)), // old, expire
            make_header(message::Id(3), message::Type::Traffic, day(980)),  // old, expire
            make_header(message::Id(4), message::Type::Personal, day(940)), // old, expire
        ];
        let expired = expire_in_store(&headers, &config, now).ids;
        assert_eq!(expired, vec![message::Id(2), message::Id(3), message::Id(4)]);
    }

    #[test]
    fn empty_store() {
        let config = Lifetimes::default();
        let expired = expire_in_store(&[], &config, day(1000)).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn exact_boundary_not_expired() {
        let now = day(1000);
        let config =
            Lifetimes { personal: 10, bulletin: 30, traffic: 30, bid: 60, ..Default::default() };
        // Exactly at boundary — age == lifetime, not > lifetime
        let headers = vec![make_header(message::Id(1), message::Type::Personal, day(990))];
        let expired = expire_in_store(&headers, &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn personal_read_uses_read_at() {
        let now = day(1000);
        // The lifetime is 5 days, but the message was read 1 day ago.
        let config = Lifetimes { personal: 5, ..Default::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Personal, day(900));
        hdr.read_at = Some(day(999)); // read recently
        let expired = expire_in_store(&[hdr], &config, now).ids;
        assert!(expired.is_empty(), "should not expire: read_at is recent");
    }

    #[test]
    fn personal_read_expires_from_read_at() {
        let now = day(1000);
        let config = Lifetimes { personal: 5, ..Default::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Personal, day(900));
        hdr.read_at = Some(day(990)); // read long ago
        let expired = expire_in_store(&[hdr], &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn personal_forwarded_uses_forwarded_at() {
        let now = day(1000);
        let config = Lifetimes { personal: 5, ..Default::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Personal, day(900));
        hdr.forwarded_at = Some(day(999)); // forwarded recently
        let expired = expire_in_store(&[hdr], &config, now).ids;
        assert!(expired.is_empty(), "forwarded recently, should keep");
    }

    #[test]
    fn traffic_forwarded_uses_forwarded_at() {
        let now = day(1000);
        let config = Lifetimes { traffic: 5, ..Default::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Traffic, day(900));
        hdr.forwarded_at = Some(day(990)); // forwarded long ago
        let expired = expire_in_store(&[hdr], &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn traffic_delivered_uses_read_at() {
        let now = day(1000);
        let config = Lifetimes { traffic: 5, ..Default::default() };
        let mut hdr = make_header(message::Id(1), message::Type::Traffic, day(900));
        hdr.read_at = Some(day(999)); // delivered recently
        let expired = expire_in_store(&[hdr], &config, now).ids;
        assert!(expired.is_empty());
    }

    #[test]
    fn bulletin_forwarded_always_uses_created() {
        let now = day(1000);
        let config = Lifetimes { bulletin: 50, ..Default::default() };
        // LinBPQ also uses datecreated, not datechanged, for a forwarded
        // bulletin.
        let mut hdr = make_header(message::Id(1), message::Type::Bulletin, day(900));
        hdr.forwarded_at = Some(day(999)); // forwarded recently, but created long ago
        let expired = expire_in_store(&[hdr], &config, now).ids;
        // Should expire based on created (100 days > 50 days), not forwarded_at
        assert_eq!(expired, vec![message::Id(1)]);
    }

    #[test]
    fn a_personal_message_lives_from_the_timestamp_its_stage_names() {
        let now = day(1000);
        let config = Lifetimes { personal: 50, ..Default::default() };
        let h1 = make_header(message::Id(1), message::Type::Personal, day(970));
        let mut h2 = make_header(message::Id(2), message::Type::Personal, day(800));
        h2.read_at = Some(day(970));
        let mut h3 = make_header(message::Id(3), message::Type::Personal, day(800));
        h3.forwarded_at = Some(day(940));

        let expired = expire_in_store(&[h1, h2, h3], &config, now).ids;
        assert_eq!(
            expired,
            vec![message::Id(3)],
            "created 30 days ago and read 30 days ago live; forwarded 60 days ago is over"
        );
    }

    #[test]
    fn a_personal_message_past_its_life_is_reported_undelivered() {
        let now = day(1000);
        let config = Lifetimes { personal: 30, ..Default::default() };
        let young = make_header(message::Id(1), message::Type::Personal, day(975));
        let old = make_header(message::Id(2), message::Type::Personal, day(960));

        let expiry = expire_in_store(&[young, old], &config, now);
        assert_eq!(expiry.ids, vec![message::Id(2)]);
        assert_eq!(
            expiry
                .non_delivery_reports
                .iter()
                .map(|(report, _)| report.subject.as_bstr())
                .collect::<Vec<_>>(),
            ["NDR: Message /VK2DOT/2 to VK2DOT undelivered"]
        );
    }

    #[test]
    fn a_personal_message_that_was_read_or_forwarded_expires_without_a_report() {
        let now = day(1000);
        let config = Lifetimes { personal: 30, ..Default::default() };
        let old = |id| make_header(message::Id(id), message::Type::Personal, day(900));
        let read = message::Header { read_at: Some(day(910)), ..old(1) };
        let forwarded = message::Header { forwarded_at: Some(day(910)), ..old(2) };

        let expiry = expire_in_store(&[read, forwarded], &config, now);
        assert_eq!(expiry.ids, vec![message::Id(1), message::Id(2)]);
        assert_eq!(expiry.non_delivery_reports.len(), 0);
    }

    // --- lifetime_from/lifetime_to/lifetime_at override tests ---

    #[test]
    fn ltfrom_override_extends_bulletin_lifetime() {
        let now = ts(200 * 86400); // ~200 days in epoch
        let mut config =
            Lifetimes { personal: 30, bulletin: 30, traffic: 30, bid: 60, ..Default::default() };
        // lifetime_from: messages from N7LEM get 90-day lifetime
        config.from = vec![LifetimeOverride { call: "N7LEM".into(), days: 90 }];

        // Bulletin from N7LEM, 50 days old — within 90-day override, should NOT expire
        let mut h1 = make_header(message::Id(1), message::Type::Bulletin, now - days(50));
        h1.from = originator("N7LEM");
        h1.forwarded_at = Some(now - days(50));

        // Bulletin from W1AW, 50 days old — exceeds default 30 days, should expire
        let mut h2 = make_header(message::Id(2), message::Type::Bulletin, now - days(50));
        h2.from = originator("W1AW");
        h2.forwarded_at = Some(now - days(50));

        let expired = expire_in_store(&[h1, h2], &config, now).ids;
        assert_eq!(expired, vec![message::Id(2)], "N7LEM message should be kept (90-day override)");
    }

    #[test]
    fn ltto_override_extends_bulletin_lifetime() {
        let now = ts(200 * 86400);
        let mut config =
            Lifetimes { personal: 30, bulletin: 30, traffic: 30, bid: 60, ..Default::default() };
        // lifetime_to: messages to WX get 60-day lifetime
        config.to = vec![LifetimeOverride { call: "WX".into(), days: 60 }];

        // Bulletin to WX, 45 days old — within 60-day override
        let mut h1 = make_header(message::Id(1), message::Type::Bulletin, now - days(45));
        h1.dst = urf_mail::message::testing::station("WX", "");

        // Bulletin to ALLUSA, 45 days old — exceeds default 30 days
        let mut h2 = make_header(message::Id(2), message::Type::Bulletin, now - days(45));
        h2.dst = urf_mail::message::testing::station("ALLUSA", "");

        let expired = expire_in_store(&[h1, h2], &config, now).ids;
        assert_eq!(expired, vec![message::Id(2)], "WX message should be kept (60-day override)");
    }

    #[test]
    fn ltat_override_extends_bulletin_lifetime() {
        let now = ts(200 * 86400);
        let mut config =
            Lifetimes { personal: 30, bulletin: 30, traffic: 30, bid: 60, ..Default::default() };
        // lifetime_at: messages at ARRL get 120-day lifetime
        config.at = vec![LifetimeOverride { call: "ARRL".into(), days: 120 }];

        // Bulletin at ARRL, 100 days old — within 120-day override
        let mut h1 = make_header(message::Id(1), message::Type::Bulletin, now - days(100));
        h1.dst = urf_mail::message::testing::station("VK2DOT", "ARRL");

        // Bulletin at WW, 100 days old — exceeds default 30 days
        let mut h2 = make_header(message::Id(2), message::Type::Bulletin, now - days(100));
        h2.dst = urf_mail::message::testing::station("VK2DOT", "WW");

        let expired = expire_in_store(&[h1, h2], &config, now).ids;
        assert_eq!(expired, vec![message::Id(2)], "ARRL message should be kept (120-day override)");
    }

    #[test]
    fn ltfrom_takes_priority_over_ltto() {
        let now = ts(200 * 86400);
        let mut config =
            Lifetimes { personal: 30, bulletin: 30, traffic: 30, bid: 60, ..Default::default() };
        // lifetime_from: from N7LEM gets 10 days
        config.from = vec![LifetimeOverride { call: "N7LEM".into(), days: 10 }];
        // lifetime_to: to WX gets 90 days
        config.to = vec![LifetimeOverride { call: "WX".into(), days: 90 }];

        // Bulletin from N7LEM to WX, 15 days old
        // lifetime_from (10 days) should take priority over lifetime_to (90 days)
        let mut h = make_header(message::Id(1), message::Type::Bulletin, now - days(15));
        h.from = originator("N7LEM");
        h.dst = urf_mail::message::testing::station("WX", "");

        let expired = expire_in_store(&[h], &config, now).ids;
        assert_eq!(
            expired,
            vec![message::Id(1)],
            "lifetime_from (10 days) takes priority, so 15-day-old msg expires"
        );
    }

    #[test]
    fn override_shortens_bulletin_lifetime() {
        let now = ts(200 * 86400);
        let mut config =
            Lifetimes { personal: 30, bulletin: 30, traffic: 30, bid: 60, ..Default::default() };
        // Override: messages from SPAM get only 3-day lifetime
        config.from = vec![LifetimeOverride { call: "SPAM".into(), days: 3 }];

        let mut h = make_header(message::Id(1), message::Type::Bulletin, now - days(5));
        h.from = originator("SPAM");

        let expired = expire_in_store(&[h], &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)], "SPAM message should expire after 3 days");
    }

    #[test]
    fn override_does_not_affect_personal_messages() {
        let now = ts(200 * 86400);
        let mut config =
            Lifetimes { personal: 30, bulletin: 30, traffic: 30, bid: 60, ..Default::default() };
        // lifetime_from override — only applies to bulletins
        config.from = vec![LifetimeOverride { call: "N7LEM".into(), days: 3 }];

        // Personal message from N7LEM, 10 days old — should use default 30-day personal lifetime
        let h = make_header(message::Id(1), message::Type::Personal, now - days(10));
        // h.from is already N7LEM from make_header

        let expired = expire_in_store(&[h], &config, now).ids;
        assert!(
            expired.is_empty(),
            "personal messages should not be affected by lifetime_from override"
        );
    }

    #[test]
    fn override_applies_to_bnf_bulletins() {
        let now = ts(200 * 86400);
        let mut config =
            Lifetimes { personal: 30, bulletin: 30, traffic: 30, bid: 60, ..Default::default() };
        // lifetime_to: bulletins to WX get 60-day lifetime — applies to BNF too
        config.to = vec![LifetimeOverride { call: "WX".into(), days: 60 }];

        // Unforwarded bulletin to WX, 45 days old
        let mut h = make_header(message::Id(1), message::Type::Bulletin, now - days(45));
        h.dst = urf_mail::message::testing::station("WX", "");
        // Default state is already unforwarded (no forwarded_at) = BNF

        let expired = expire_in_store(&[h], &config, now).ids;
        assert!(expired.is_empty(), "BNF to WX should use 60-day override");
    }

    #[test]
    fn no_override_uses_default() {
        let now = ts(200 * 86400);
        let mut config =
            Lifetimes { personal: 30, bulletin: 30, traffic: 30, bid: 60, ..Default::default() };
        // Overrides exist but don't match this message
        config.from = vec![LifetimeOverride { call: "SOMEONE".into(), days: 90 }];

        let h = make_header(message::Id(1), message::Type::Bulletin, now - days(50));
        let expired = expire_in_store(&[h], &config, now).ids;
        assert_eq!(expired, vec![message::Id(1)], "no matching override, default 30 days applies");
    }
}
