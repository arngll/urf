// SPDX-License-Identifier: ISC

use super::*;
use crate::housekeeping::PacketLogs;
use crate::test_util::stores_at;
use jiff::SignedDuration;
use messagesd_client::Refusal;
use std::time::Duration;
use tempfile::TempDir;
use urf::station;
use urf_config::MailFilterConfig;
use urf_config::ReverseForwarding;
use urf_mail::message::testing::{originator, recipient};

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

fn make_message(to: &str, at: &str, mt: message::Type) -> message::New {
    message::New {
        dst: urf_mail::message::testing::station(to, at),
        ..urf_mail::message::testing::new_message(mt, "N7LEM", to, "Test", Timestamp::UNIX_EPOCH)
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
        from: originator(from),
        dst: urf_mail::message::testing::station(to, at_bbs),
        bid: urf_mail::message::Bid::new(bid),
        subject: subject.into(),
        body: bytes::Bytes::copy_from_slice(body),
        attachments: Vec::new(),
    }
}

fn r_lined(body: &str) -> String {
    format!("R:700101/0000Z 1@KZ2X ubb{}\r\n\r\n{body}", env!("CARGO_PKG_VERSION"))
}

fn ts(secs: i64) -> Timestamp {
    Timestamp::from_second(secs).unwrap()
}

#[test]
fn a_reverse_partner_is_due_a_call_once_rev_fwd_interval_has_passed_since_one_reached_it() {
    let mut partner = make_partner("W1AW", 60);
    partner.reverse = Some(ReverseForwarding { interval: Some(Duration::from_secs(3600)) });
    let mut forwarding = Forwarding::new(vec![partner], id("TEST"));
    let w1aw = id("W1AW");

    assert!(forwarding.reverse_due(&w1aw, ts(1000)), "never reached");
    forwarding.reached(&w1aw, ts(1000));
    assert!(!forwarding.reverse_due(&w1aw, ts(4599)));
    assert!(forwarding.reverse_due(&w1aw, ts(4600)));
}

#[test]
fn a_partner_without_reverse_flag_is_never_due_a_reverse_call() {
    let forwarding = Forwarding::new(vec![make_partner("W1AW", 60)], id("TEST"));
    assert!(!forwarding.reverse_due(&id("W1AW"), ts(1000)));
}

#[tokio::test]
async fn route_new_message_sets_needed() {
    let store = stores_at(&id("KZ2X")).messages;

    let mut p0 = make_partner("W1AW", 60);
    p0.ha_patterns = vec!["WW".into()];
    let mut p1 = make_partner("VK2DOT", 60);
    p1.ha_patterns = vec!["WW".into()];

    let partners = vec![p0, p1];
    let forwarding = Forwarding::new(partners, id("TEST"));

    // Create a message in the store so it has a real ID
    let hdr = make_message("WX", "WW", message::Type::Bulletin);
    let msg_id = store.create_message(hdr, "wx data").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    forwarding.route_new_message_with_profiles(&msg, None, None, &store, ts(0)).await.unwrap();

    assert_eq!(store.pending_for_remote(&id("W1AW")).unwrap(), vec![msg_id]);
    assert_eq!(store.pending_for_remote(&id("VK2DOT")).unwrap(), vec![msg_id]);
}

#[tokio::test]
async fn a_disabled_partner_is_neither_called_nor_routed_to_but_still_answered() {
    let store = stores_at(&id("KZ2X")).messages;
    let partner = ForwardRemoteConfig {
        enabled: false,
        to_calls: vec![recipient("VK2DOT")],
        reverse: Some(ReverseForwarding { interval: None }),
        ..make_partner("W1AW", 60)
    };
    let forwarding = Forwarding::new(vec![partner], id("TEST"));

    assert!(!forwarding.reverse_due(&id("W1AW"), ts(1000)));
    let hdr = make_message("VK2DOT", "", message::Type::Personal);
    let msg_id = store.create_message(hdr, "body").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap();
    let queued =
        forwarding.route_new_message_with_profiles(&msg, None, None, &store, ts(0)).await.unwrap();
    assert_eq!(queued, Vec::<station::Id>::new());
    assert!(
        forwarding.remote_config(&id("W1AW")).is_some(),
        "a call from the partner is still answered"
    );
}

#[tokio::test]
async fn a_message_with_no_home_bbs_is_proposed_at_the_partner() {
    let partners = vec![ForwardRemoteConfig {
        to_calls: vec![recipient("VK2DOT")],
        ..make_partner("W1AW", 60)
    }];
    let forwarding = Forwarding::new(partners, id("KZ2X"));

    let store = stores_at(&id("KZ2X")).messages;
    let hdr = make_message("VK2DOT", "", message::Type::Personal);
    let msg_id = store.create_message(hdr, "body").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    forwarding.route_new_message_with_profiles(&msg, None, None, &store, ts(0)).await.unwrap();

    let queue = forwarding.build_tx_queue(&id("W1AW"), &store).unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(
        urf_forward::fbb::proposal::encode_proposal_line(&Proposal::Message(
            queue[0].proposal.clone()
        )),
        format!("FB P N7LEM W1AW VK2DOT 1_KZ2X {}", r_lined("body").len()),
        "an empty field would collapse the line"
    );
}

#[tokio::test]
async fn a_message_with_no_home_bbs_is_proposed_at_the_partners_callsign_without_its_ssid() {
    let partners = vec![ForwardRemoteConfig {
        to_calls: vec![recipient("VK2DOT")],
        ..make_partner("W1AW-1", 60)
    }];
    let forwarding = Forwarding::new(partners, id("KZ2X"));

    let store = stores_at(&id("KZ2X")).messages;
    let hdr = make_message("VK2DOT", "", message::Type::Personal);
    let msg_id = store.create_message(hdr, "body").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    forwarding.route_new_message_with_profiles(&msg, None, None, &store, ts(0)).await.unwrap();

    let queue = forwarding.build_tx_queue(&id("W1AW-1"), &store).unwrap();
    assert_eq!(
        urf_forward::fbb::proposal::encode_proposal_line(&Proposal::Message(
            queue[0].proposal.clone()
        )),
        format!("FB P N7LEM W1AW VK2DOT 1_KZ2X {}", r_lined("body").len()),
    );
}

#[tokio::test]
async fn build_tx_queue_reads_bodies() {
    let partners = vec![make_partner("W1AW", 60)];
    let forwarding = Forwarding::new(partners, id("KZ2X"));

    let store = stores_at(&id("KZ2X")).messages;
    let hdr = make_message("WX", "WW", message::Type::Bulletin);
    let msg_id = store.create_message(hdr, "wx data").unwrap();

    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    forwarding.route_new_message_with_profiles(&msg, None, None, &store, ts(0)).await.unwrap();

    let w1aw = id("W1AW");
    let queue = forwarding.build_tx_queue(&w1aw, &store).unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].msg_id, msg_id);
    assert_eq!(String::from_utf8(queue[0].body.clone()).unwrap(), r_lined("wx data"));
    assert_eq!(queue[0].proposal.header.to, "WX");
}

#[test]
fn a_body_that_is_not_utf_8_is_forwarded_as_it_arrived() {
    let forwarding = Forwarding::new(vec![make_partner("W1AW", 60)], id("KZ2X"));
    let store = stores_at(&id("KZ2X")).messages;
    let arrived = delivery(
        message::Type::Personal,
        "KD8XYZ",
        "VK2DOT",
        "W1AW",
        "1_AB8PA",
        "Hi",
        b"caf\xe9\r\n",
    );
    forwarding.receive_message(&arrived, &store, ts(0)).unwrap();
    store.enqueue_for_remotes(message::Id(1), vec![id("W1AW")], ts(0)).unwrap();

    let queue = forwarding.build_tx_queue(&id("W1AW"), &store).unwrap();
    let mut expected = r_lined("caf").into_bytes();
    expected.extend(b"\xe9\r\n");
    assert_eq!(queue[0].body, expected);
    assert_eq!(queue[0].proposal.size, expected.len());
}

#[test]
fn a_message_waits_for_its_partner_with_its_attachments() {
    let forwarding = Forwarding::new(vec![make_partner("W1AW", 60)], id("KZ2X"));
    let store = stores_at(&id("KZ2X")).messages;
    let attachments = vec![
        Attachment::new("map.gif".into(), "image/gif".into(), &b"GIF89a"[..]),
        Attachment::new("log.txt".into(), "text/plain".into(), &b"73"[..]),
    ];
    let arrived = Delivery {
        attachments: attachments.clone(),
        ..delivery(message::Type::Personal, "KD8XYZ", "VK2DOT", "W1AW", "1_AB8PA", "Hi", b"Hello")
    };
    forwarding.receive_message(&arrived, &store, ts(0)).unwrap();
    store.enqueue_for_remotes(message::Id(1), vec![id("W1AW")], ts(0)).unwrap();

    let queue = forwarding.build_tx_queue(&id("W1AW"), &store).unwrap();
    assert_eq!(queue[0].attachments, attachments);
}

#[test]
fn a_forwarded_body_starts_with_this_bbss_r_line_and_its_size_counts_it() {
    let forwarding = Forwarding::with_routing(
        vec![make_partner("W1AW", 60)],
        id("AB8PA"),
        routing::Settings {
            hierarchical_address: urf_mail::ha::Address::of_route(
                "AB8PA.MI.USA.NA",
                urf_mail::ha::Continents::TwoLetter,
            ),
            ..Default::default()
        },
    );
    let store = stores_at(&id("KZ2X")).messages;
    let mut hdr = make_message("VK2DOT", "W1AW", message::Type::Personal);
    hdr.created = "2026-09-26T14:32:59Z".parse().unwrap();
    let msg_id = store.create_message(hdr, "Hello\n").unwrap();
    store.enqueue_for_remotes(msg_id, vec![id("W1AW")], ts(0)).unwrap();

    let queue = forwarding.build_tx_queue(&id("W1AW"), &store).unwrap();
    let body =
        format!("R:260926/1432Z 1@AB8PA.MI.USA.NA ubb{}\r\n\r\nHello\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(String::from_utf8(queue[0].body.clone()).unwrap(), body);
    assert_eq!(queue[0].proposal.size, body.len());
}

#[tokio::test]
async fn build_tx_queue_reports_a_message_whose_body_is_gone() {
    let forwarding = Forwarding::new(vec![make_partner("W1AW", 60)], id("KZ2X"));
    let store = stores_at(&id("KZ2X")).messages;
    let hdr = make_message("WX", "WW", message::Type::Bulletin);
    let msg_id = store.create_message(hdr, "wx data").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    forwarding.route_new_message_with_profiles(&msg, None, None, &store, ts(0)).await.unwrap();
    store.drop_body_for_tests(msg_id).unwrap();
    assert!(matches!(
        forwarding.build_tx_queue(&id("W1AW"), &store),
        Err(store::Error::Refused(Refusal::NotFound(id))) if id == msg_id
    ));
}

#[tokio::test]
async fn build_tx_queue_skips_killed() {
    let partners = vec![make_partner("W1AW", 60)];
    let forwarding = Forwarding::new(partners, id("KZ2X"));

    let store = stores_at(&id("KZ2X")).messages;
    let hdr = make_message("WX", "WW", message::Type::Bulletin);
    let msg_id = store.create_message(hdr, "wx data").unwrap();

    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    forwarding.route_new_message_with_profiles(&msg, None, None, &store, ts(0)).await.unwrap();

    store.kill_message(msg_id).unwrap();

    let w1aw = id("W1AW");
    let queue = forwarding.build_tx_queue(&w1aw, &store).unwrap();
    assert!(queue.is_empty());
}

#[tokio::test]
async fn confirm_sent_clears_pending() {
    let partners = vec![make_partner("W1AW", 60)];
    let forwarding = Forwarding::new(partners, id("TEST"));

    let store = stores_at(&id("KZ2X")).messages;
    let hdr = make_message("WX", "WW", message::Type::Bulletin);
    let msg_id = store.create_message(hdr, "wx data").unwrap();

    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    forwarding.route_new_message_with_profiles(&msg, None, None, &store, ts(0)).await.unwrap();

    let w1aw = id("W1AW");
    assert!(!store.pending_for_remote(&w1aw).unwrap().is_empty());

    store.confirm_sent(msg_id, &w1aw, ts(0)).unwrap();
    assert!(store.pending_for_remote(&w1aw).unwrap().is_empty());
}

fn received_at_ab8pa(body: &[u8]) -> (message::Header, Option<(message::Header, String)>) {
    let forwarding = Forwarding::new(vec![], id("AB8PA"));
    let store = stores_at(&id("AB8PA")).messages;
    let id = forwarding
        .receive_message(
            &delivery(
                message::Type::Personal,
                "KD8XYZ",
                "KD8QQQ",
                "AB8PC",
                "1_AB8PA",
                "Round",
                body,
            ),
            &store,
            "2026-09-26T21:05:00Z".parse().unwrap(),
        )
        .unwrap()
        .id();
    let text = |id| String::from_utf8(store.read_body(id).unwrap().into()).unwrap();
    let notice = store
        .get_header(message::Id(id.0 + 1))
        .unwrap()
        .map(|notice| (notice.clone(), text(notice.id)));
    (store.get_header(id).unwrap().unwrap(), notice)
}

#[test]
fn a_message_whose_r_lines_name_us_twice_is_held_as_looping() {
    let (header, notice) = received_at_ab8pa(
        b"R:260926/2102Z 2@AB8PB ubb0.1.0\r\n\
          R:260926/2101Z 1@AB8PA.MI.USA.NA ubb0.1.0\r\n\
          R:260926/2100Z 9@AB8PB ubb0.1.0\r\n\
          R:260926/2059Z 7@AB8PA ubb0.1.0\r\n\r\nHello\n",
    );
    assert!(header.held());
    let (notice, text) = notice.expect("a notice");
    assert_eq!(
        (notice.from, notice.dst, notice.subject.as_str()),
        (
            originator("SYSTEM"),
            urf_mail::message::testing::station("SYSOP", ""),
            "Held message /KD8QQQ/1"
        )
    );
    assert_eq!(text, "Held message /KD8QQQ/1: it may be looping\nFrom KD8XYZ to KD8QQQ: Round\n");
}

#[test]
fn a_message_whose_r_lines_name_us_once_is_taken() {
    let (header, notice) = received_at_ab8pa(
        b"R:260926/2102Z 2@AB8PB ubb0.1.0\r\n\
          R:260926/2101Z 1@AB8PA.MI.USA.NA ubb0.1.0\r\n\r\nHello\n",
    );
    assert!(!header.held());
    assert_eq!(notice, None);
}

fn held_at_ab8pa(r_line: &str) -> Option<String> {
    let (header, notice) = received_at_ab8pa(format!("{r_line}\r\n\r\nHi\n").as_bytes());
    assert_eq!(header.held(), notice.is_some());
    notice.map(|(_, text)| text)
}

#[test]
fn a_message_its_r_lines_date_more_than_a_week_ahead_is_held() {
    assert_eq!(
        held_at_ab8pa("R:261004/2106Z 1@AB8PB ubb0.1.0").as_deref(),
        Some(
            "Held message /KD8QQQ/1: its R: lines date it more than a week ahead\nFrom KD8XYZ to KD8QQQ: Round\n"
        )
    );
    assert_eq!(held_at_ab8pa("R:261004/2104Z 1@AB8PB ubb0.1.0"), None, "seven days ahead is not");
}

#[test]
fn a_message_its_r_lines_date_older_than_the_bid_lifetime_or_max_age_is_held() {
    assert_eq!(
        held_at_ab8pa("R:260826/2105Z 1@AB8PB ubb0.1.0").as_deref(),
        Some(
            "Held message /KD8QQQ/1: its R: lines date it too long ago\nFrom KD8XYZ to KD8QQQ: Round\n"
        )
    );
    assert_eq!(held_at_ab8pa("R:260826/2106Z 1@AB8PB ubb0.1.0"), None, "thirty days is not");
}

#[test]
fn a_message_whose_first_r_line_date_cannot_be_read_is_held() {
    assert_eq!(
        held_at_ab8pa("R:260926/2100Z 2@AB8PB ubb0.1.0\r\nR:2609/2059Z 1@AB8PC").as_deref(),
        Some(
            "Held message /KD8QQQ/1: the date on its R: lines cannot be read\nFrom KD8XYZ to KD8QQQ: Round\n"
        )
    );
}

#[test]
fn the_oldest_r_line_date_taken_is_the_shorter_of_the_bid_lifetime_and_max_age() {
    let mut config = urf_config::testing::config_with_bbs();
    config.services.as_mut().and_then(|s| s.bbs.as_mut()).unwrap().lifetimes.max_age = 10;
    let forwarding = Forwarding::of(config.mail().unwrap(), id("AB8PA"));
    let store = stores_at(&id("AB8PA")).messages;
    let received = |r_line: &str, bid: &str| {
        let id = forwarding
            .receive_message(
                &delivery(
                    message::Type::Personal,
                    "KD8XYZ",
                    "KD8QQQ",
                    "AB8PC",
                    bid,
                    "Round",
                    format!("{r_line}\r\n\r\nHi\n").as_bytes(),
                ),
                &store,
                "2026-09-26T21:05:00Z".parse().unwrap(),
            )
            .unwrap()
            .id();
        store.get_header(id).unwrap().unwrap().held()
    };
    assert!(received("R:260915/2105Z 1@AB8PB", "1_AB8PB"), "eleven days");
    assert!(!received("R:260916/2106Z 2@AB8PB", "2_AB8PB"), "under ten days");
}

#[test]
fn a_forwarded_message_the_mail_filters_hold_is_held() {
    let mut config = urf_config::testing::config_with_bbs();
    let mail = config.services.as_mut().and_then(|s| s.bbs.as_mut()).unwrap();
    mail.filters.bad_words = vec!["spam".into()];
    let forwarding = Forwarding::of(config.mail().unwrap(), id("N7LEM"));
    let store = stores_at(&id("KZ2X")).messages;

    let id = forwarding
        .receive_message(
            &delivery(
                message::Type::Personal,
                "VK2DOT",
                "N7LEM",
                "",
                "1_VK2DOT",
                "Offer",
                b"cheap spam here",
            ),
            &store,
            "2026-09-26T21:05:00Z".parse().unwrap(),
        )
        .unwrap()
        .id();

    assert!(store.get_header(id).unwrap().unwrap().held());
}

#[test]
fn a_forwarded_message_held_is_noticed_to_the_station_callsign_when_configured() {
    let mut config = urf_config::testing::config_with_bbs();
    let mail = config.services.as_mut().and_then(|s| s.bbs.as_mut()).unwrap();
    mail.filters.bad_words = vec!["spam".into()];
    mail.sys_messages_to_sysop = true;
    let forwarding = Forwarding::of(config.mail().unwrap(), id("N7LEM"));
    let store = stores_at(&id("KZ2X")).messages;

    let id = forwarding
        .receive_message(
            &delivery(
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
        .unwrap()
        .id();

    let notice = store.get_header(message::Id(id.0 + 1)).unwrap().expect("a notice");
    assert_eq!(
        (notice.from, notice.dst, notice.subject.as_str()),
        (
            originator("SYSTEM"),
            urf_mail::message::testing::station("N7LEM", ""),
            "Held message /KZ2X/1"
        )
    );
    assert_eq!(
        store.read_body(notice.id).unwrap(),
        "Held message /KZ2X/1: a hold filter matched\nFrom VK2DOT to KZ2X: Offer\n"
    );
}

#[test]
fn a_bulletin_from_an_email_address_that_a_partner_forwards_is_not_held() {
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let store = stores_at(&id("KZ2X")).messages;
    let from = "SMTP:ann@example.org";
    let bulletin = delivery(message::Type::Bulletin, from, "WX", "", "1_W1AW", "Snow", b"deep");

    let id = forwarding.receive_message(&bulletin, &store, ts(100_000)).unwrap().id();

    assert!(!store.get_header(id).unwrap().unwrap().held());
}

#[test]
fn a_bulletin_from_the_internet_is_held() {
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let store = stores_at(&id("KZ2X")).messages;
    let from = "SMTP:ann@example.org";
    let bulletin = delivery(message::Type::Bulletin, from, "WX", "", "ISP_1", "Snow", b"deep");

    let id = forwarding.receive_from_internet(&bulletin, &store, ts(100_000)).unwrap();

    assert!(store.get_header(id).unwrap().unwrap().held());
}

#[test]
fn receive_message_creates_in_store() {
    let partners = vec![make_partner("W1AW", 60)];
    let forwarding = Forwarding::new(partners, id("TEST"));

    let store = stores_at(&id("KZ2X")).messages;
    let id = forwarding
        .receive_message(
            &delivery(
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
        .unwrap()
        .id();

    let hdr = store.get_header(id).unwrap().unwrap();
    assert_eq!(hdr.from.to_string(), "VK2DOT");
    assert_eq!(hdr.dst, urf_mail::message::testing::station("N7LEM", "NOAM"));
    assert_eq!(hdr.bid.as_str(), "BID123");
    assert!(store.has_bid(&message::Bid::new("BID123").unwrap()).unwrap());
}

#[test]
fn a_known_bid_is_declined_and_the_rest_accepted() {
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let store = stores_at(&id("KZ2X")).messages;
    forwarding
        .receive_message(
            &delivery(message::Type::Bulletin, "VK2DOT", "WX", "WW", "KNOWN", "Weather", b"data"),
            &store,
            ts(100_000),
        )
        .unwrap();
    let proposal = |bid: &str| {
        Proposal::Message(proposal::Message {
            format: Kind::Binary,
            header: proposal::Header {
                msg_type: message::Type::Bulletin,
                from: originator("VK2DOT"),
                to: recipient("WX"),
                at_bbs: urf_mail::message::At::new("WW"),
                bid: urf_mail::message::Bid::new(bid).unwrap(),
            },
            size: 4,
        })
    };

    let decided = forwarding.dispositions(&[proposal("KNOWN"), proposal("NEW")], &store);

    assert_eq!(decided, vec![Disposition::Reject, Disposition::Accept]);
}

#[test]
fn a_proposal_from_a_name_with_a_slash_is_declined() {
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let store = stores_at(&id("KZ2X")).messages;
    let slashed = Proposal::Message(proposal::Message {
        format: Kind::Binary,
        header: proposal::Header {
            msg_type: message::Type::Bulletin,
            from: originator("W1AW/4"),
            to: recipient("WX"),
            at_bbs: urf_mail::message::At::new("WW"),
            bid: urf_mail::message::Bid::new("1_W1AW").unwrap(),
        },
        size: 4,
    });

    assert_eq!(forwarding.dispositions(&[slashed], &store), vec![Disposition::Reject]);
}

#[test]
fn a_message_entered_here_and_proposed_back_is_declined() {
    let forwarding = Forwarding::new(vec![], id("KZ2X"));
    let store = stores_at(&id("KZ2X")).messages;
    store.create_message(make_message("VK2DOT", "", message::Type::Personal), "a").unwrap();
    let back = Proposal::Message(proposal::Message {
        format: Kind::Binary,
        header: proposal::Header {
            msg_type: message::Type::Personal,
            from: originator("N7LEM"),
            to: recipient("VK2DOT"),
            at_bbs: urf_mail::message::At::new("KZ2X"),
            bid: urf_mail::message::Bid::new("1_KZ2X").unwrap(),
        },
        size: 4,
    });

    assert_eq!(forwarding.dispositions(&[back], &store), vec![Disposition::Reject]);
}

#[test]
fn a_bid_the_store_cannot_check_is_deferred_not_taken() {
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let store = stores_at(&id("KZ2X")).messages;
    store.forget_bids_for_tests().unwrap();
    let proposal = |bid: &str| {
        Proposal::Message(proposal::Message {
            format: Kind::Binary,
            header: proposal::Header {
                msg_type: message::Type::Bulletin,
                from: originator("VK2DOT"),
                to: recipient("WX"),
                at_bbs: urf_mail::message::At::new("WW"),
                bid: urf_mail::message::Bid::new(bid).unwrap(),
            },
            size: 4,
        })
    };

    assert_eq!(forwarding.dispositions(&[proposal("UNCHECKED")], &store), vec![Disposition::Defer]);
}

#[test]
fn receive_message_bid_dedup() {
    let partners = vec![make_partner("W1AW", 60)];
    let forwarding = Forwarding::new(partners, id("TEST"));

    let store = stores_at(&id("KZ2X")).messages;
    forwarding
        .receive_message(
            &delivery(message::Type::Bulletin, "VK2DOT", "WX", "WW", "BID123", "Weather", b"data"),
            &store,
            ts(100_000),
        )
        .unwrap();

    // Second message with same BID should fail
    let result = forwarding.receive_message(
        &delivery(message::Type::Bulletin, "VK2DOT", "WX", "WW", "BID123", "Weather2", b"data2"),
        &store,
        ts(100_000),
    );
    match result {
        Err(Rejection::DuplicateBid(bid)) => assert_eq!(bid.as_str(), "BID123"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn routing_names_the_partners_a_message_was_queued_for() {
    let store = stores_at(&id("KZ2X")).messages;
    let mut partner = make_partner("W1AW", 60);
    partner.to_calls = vec![recipient("N7LEM")];
    let forwarding = Forwarding::new(vec![partner, make_partner("VK2DOT", 60)], id("TEST"));
    let hdr = make_message("N7LEM", "", message::Type::Personal);
    let msg_id = store.create_message(hdr, "body").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();

    let queued: Vec<station::Id> =
        forwarding.route_new_message_with_profiles(&msg, None, None, &store, ts(0)).await.unwrap();

    assert_eq!(queued, vec![id("W1AW")]);
    assert_eq!(store.pending_for_remote(&id("W1AW")).unwrap(), vec![msg_id]);
}

#[test]
fn the_partners_are_listed_in_order_with_what_waits_for_them() {
    let store = stores_at(&id("KZ2X")).messages;
    let partners = vec![make_partner("W1AW", 60), make_partner("VK2DOT", 120)];
    let forwarding = Forwarding::new(partners, id("TEST"));
    let listed: Vec<(station::Id, usize)> = forwarding
        .partners(&store)
        .unwrap()
        .into_iter()
        .map(|(id, partner)| (id, partner.queued))
        .collect();
    assert_eq!(listed, [(id("W1AW"), 0), (id("VK2DOT"), 0)]);
    assert_eq!(forwarding.partner(&store, &id("K1ABC")).unwrap(), None);
}

#[tokio::test]
async fn route_new_message_with_wp_fallback() {
    use userd_client::wp;

    let store = stores_at(&id("KZ2X")).messages;

    let mut p0 = make_partner("W1AW", 60);
    p0.at_calls = vec!["RELAY".parse().unwrap()];

    let partners = vec![p0];
    let forwarding = Forwarding::new(partners, id("TEST"));

    // Create WP store with mapping
    let profiles = userd::test_util::served().client.profiles;
    let wp = profiles.white_pages();
    wp.update(
        &urf::station::Callsign::new("VK2DOT").unwrap(),
        wp::Type::User,
        &wp::UpdateInfo { homebbs: message::At::new("RELAY"), ..Default::default() },
        jiff::Timestamp::UNIX_EPOCH,
    )
    .await
    .unwrap();

    // Create a message in the store so it has a real ID
    let hdr = make_message("VK2DOT", "", message::Type::Personal);
    let msg_id = store.create_message(hdr, "test").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();

    forwarding
        .route_new_message_with_profiles(&msg, Some(&profiles), None, &store, ts(0))
        .await
        .unwrap();
    assert_eq!(store.pending_for_remote(&id("W1AW")).unwrap(), vec![msg_id]);
}

#[tokio::test]
async fn route_new_message_without_wp_no_match() {
    let store = stores_at(&id("KZ2X")).messages;

    let mut p0 = make_partner("W1AW", 60);
    p0.at_calls = vec!["RELAY".parse().unwrap()];

    let partners = vec![p0];
    let forwarding = Forwarding::new(partners, id("TEST"));

    // Create a message in the store so it has a real ID
    let hdr = make_message("VK2DOT", "", message::Type::Personal);
    let msg_id = store.create_message(hdr, "test").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();

    forwarding.route_new_message_with_profiles(&msg, None, None, &store, ts(0)).await.unwrap();
    assert_eq!(store.pending_for_remote(&id("W1AW")).unwrap(), vec![]);
}

#[test]
fn run_housekeeping_expires_old_messages() {
    let partners = vec![make_partner("W1AW", 60)];
    let forwarding = Forwarding::new(partners, id("TEST"));
    let store = stores_at(&id("KZ2X")).messages;

    // Create an old personal message
    let mut hdr = make_message("VK2DOT", "NOAM", message::Type::Personal);
    hdr.created = ts(1000); // very old
    let msg_id = store.create_message(hdr, "old msg").unwrap();

    store.enqueue_for_remotes(msg_id, vec![id("W1AW")], ts(0)).unwrap();

    let config = HousekeepingConfig {
        personal: SignedDuration::from_secs(5000),
        bulletin: SignedDuration::from_hours(24 * 30),
        traffic: SignedDuration::from_hours(24 * 30),
        bid: SignedDuration::from_hours(24 * 60),
        ..Default::default()
    };
    let now = ts(100_000);

    let result = forwarding.run_housekeeping(&store, &config, now);
    assert_eq!(result.expired, 1);
    assert_eq!(result.purged, 1);
    // Housekeeping also removes a purged message from the send queue.
    assert!(store.pending_for_remote(&id("W1AW")).unwrap().is_empty());
}

#[test]
fn packet_logs_past_their_days_are_pruned_and_the_rest_kept() {
    let dir = TempDir::new().unwrap();
    let store = stores_at(&id("KZ2X")).messages;
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let now = ts(20 * 86_400);
    let logs = dir.path().join("logs");
    std::fs::create_dir(&logs).unwrap();
    let aged = |name: &str, days_ago: i64| {
        let path = logs.join(name);
        std::fs::write(&path, "x").unwrap();
        let at = std::time::SystemTime::try_from(now - SignedDuration::from_hours(24 * days_ago))
            .unwrap();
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

    let result = forwarding.run_housekeeping(&store, &config, now);

    assert_eq!(result.old_logs_deleted, 1);
    let mut left: Vec<String> = std::fs::read_dir(&logs)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["PacketLog_2024-01-09.log", "notes.log"]);
}

#[test]
fn expired_personal_messages_nobody_read_are_reported_undelivered() {
    let forwarding = Forwarding::new(vec![make_partner("W1AW", 60)], id("TEST"));
    let store = stores_at(&id("KZ2X")).messages;
    let mut hdr = make_message("VK2DOT", "NOAM", message::Type::Personal);
    hdr.created = ts(1000);
    let queued = store.create_message(hdr.clone(), "queued").unwrap();
    store.enqueue_for_remotes(queued, vec![id("W1AW")], ts(0)).unwrap();
    let unread = store.create_message(hdr, "unread").unwrap();
    let config =
        HousekeepingConfig { personal: SignedDuration::from_secs(500), ..Default::default() };

    let result = forwarding.run_housekeeping(&store, &config, ts(100_000));

    assert_eq!(
        (result.expired, result.purged, result.non_delivery_reports),
        (2, 2, 2),
        "both are over their life and neither was delivered"
    );
    assert!(store.get_header(queued).unwrap().is_none());
    assert!(store.get_header(unread).unwrap().is_none());
}

#[test]
fn messages_expire_and_are_reported_when_the_forwarding_queue_cannot_be_read() {
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("messages.db");
    let store = message_store::Handle::open(&path, &id("KZ2X")).unwrap();
    let mut hdr = make_message("VK2DOT", "NOAM", message::Type::Personal);
    hdr.created = ts(1000);
    let unread = store.create_message(hdr, "are you there").unwrap();
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("DROP TABLE send_queue;").unwrap();
    let config =
        HousekeepingConfig { personal: SignedDuration::from_secs(500), ..Default::default() };

    let result = forwarding.run_housekeeping(&store, &config, ts(100_000));

    assert_eq!((result.expired, result.non_delivery_reports), (1, 1));
    assert!(store.get_header(unread).unwrap().unwrap().killed);
}

#[test]
fn an_expired_message_that_cannot_be_killed_is_reported_once_and_only_when_it_is_killed() {
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("messages.db");
    let store = message_store::Handle::open(&path, &id("KZ2X")).unwrap();
    let mut hdr = make_message("VK2DOT", "NOAM", message::Type::Personal);
    hdr.created = ts(1000);
    store.create_message(hdr, "are you there").unwrap();
    let config =
        HousekeepingConfig { personal: SignedDuration::from_secs(500), ..Default::default() };
    let run = |at: i64| {
        let result = forwarding.run_housekeeping(&store, &config, ts(at));
        (result.expired, result.non_delivery_reports)
    };
    let reports = || -> Vec<String> {
        let headers = store.all_headers().unwrap();
        headers.into_iter().filter(|h| h.dst.names("N7LEM")).map(|h| h.subject.into()).collect()
    };
    let other = rusqlite::Connection::open(&path).unwrap();
    other
        .execute_batch(
            "CREATE TRIGGER fail_kill BEFORE UPDATE OF killed ON message_headers \
             BEGIN SELECT RAISE(ABORT, 'no kill'); END;",
        )
        .unwrap();

    assert_eq!(run(100_000), (0, 0));
    assert_eq!(run(100_100), (0, 0));
    assert_eq!(reports(), Vec::<String>::new());

    other.execute_batch("DROP TRIGGER fail_kill;").unwrap();
    assert_eq!(run(100_200), (1, 1));
    assert_eq!(run(100_300), (0, 0));
    assert_eq!(reports(), ["NDR: Message /VK2DOT/1 to VK2DOT undelivered"]);
}

#[test]
fn run_housekeeping_keeps_young() {
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let store = stores_at(&id("KZ2X")).messages;

    let mut hdr = make_message("VK2DOT", "NOAM", message::Type::Personal);
    hdr.created = ts(99_000); // recent
    store.create_message(hdr, "new msg").unwrap();

    let config = HousekeepingConfig {
        personal: SignedDuration::from_secs(5000),
        bulletin: SignedDuration::from_hours(24 * 30),
        traffic: SignedDuration::from_hours(24 * 30),
        bid: SignedDuration::from_hours(24 * 60),
        ..Default::default()
    };
    let result = forwarding.run_housekeeping(&store, &config, ts(100_000));
    assert_eq!(result.expired, 0);
    assert_eq!(result.purged, 0);
}

#[test]
fn housekeeping_with_the_clock_a_month_behind_deletes_no_message() {
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let store = stores_at(&id("KZ2X")).messages;
    let now = ts(200 * 86_400);
    let mut hdr = make_message("VK2DOT", "NOAM", message::Type::Personal);
    hdr.created = now + SignedDuration::from_hours(24 * 30);
    let msg_id = store.create_message(hdr, "are you there").unwrap();

    let result = forwarding.run_housekeeping(&store, &HousekeepingConfig::default(), now);

    assert_eq!(result, HousekeepingResult::default());
    assert_eq!(store.read_body(msg_id).unwrap(), "are you there");
}

#[test]
fn run_housekeeping_expires_bids() {
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let store = stores_at(&id("KZ2X")).messages;

    // Manually insert old BIDs
    let mut hdr = make_message("WX", "WW", message::Type::Bulletin);
    hdr.bid = urf_mail::message::Bid::new("OLD_BID");
    hdr.created = ts(1000);
    store.create_message(hdr, "old").unwrap();

    let config = HousekeepingConfig {
        bulletin: SignedDuration::from_secs(500),
        bid: SignedDuration::from_secs(5000),
        ..Default::default()
    };

    assert_eq!(
        forwarding.run_housekeeping(&store, &config, ts(100_000)),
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
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let store = stores_at(&id("KZ2X")).messages;

    let config = HousekeepingConfig::default();
    let result = forwarding.run_housekeeping(&store, &config, ts(100_000));
    assert_eq!(result.expired, 0);
    assert_eq!(result.purged, 0);
    assert_eq!(result.bids_removed, 0);
}

#[test]
fn run_housekeeping_mixed_types() {
    let forwarding = Forwarding::new(vec![], id("TEST"));
    let store = stores_at(&id("KZ2X")).messages;

    // Old bulletin (should expire)
    let mut hdr = make_message("WX", "WW", message::Type::Bulletin);
    hdr.created = ts(1000);
    store.create_message(hdr, "old bulletin").unwrap();

    // Young personal (should keep)
    let mut hdr = make_message("VK2DOT", "NOAM", message::Type::Personal);
    hdr.created = ts(99_000);
    store.create_message(hdr, "new personal").unwrap();

    // Old traffic (should expire)
    let mut hdr = make_message("DEST", "NOAM", message::Type::Traffic);
    hdr.created = ts(2000);
    store.create_message(hdr, "old traffic").unwrap();

    let config = HousekeepingConfig {
        personal: SignedDuration::from_secs(50_000),
        bulletin: SignedDuration::from_secs(5000),
        traffic: SignedDuration::from_secs(5000),
        bid: SignedDuration::from_hours(24 * 60),
        ..Default::default()
    };
    let result = forwarding.run_housekeeping(&store, &config, ts(100_000));
    assert_eq!(result.expired, 2); // bulletin + traffic
    assert_eq!(result.purged, 2);
    let left = store.all_headers().unwrap();
    assert!(left.iter().any(|h| h.msg_type == message::Type::Personal && h.dst.names("VK2DOT")));
    assert!(
        left.iter().any(|h| h.dst.names("SYSOP") && h.subject.as_str() == "Housekeeping"),
        "a run says what it did"
    );
}

#[test]
fn auto_generate_bid() {
    let forwarding = Forwarding::new(vec![], id("KZ2X"));
    let store = stores_at(&id("KZ2X")).messages;
    let hdr = urf_mail::message::testing::new_message(
        message::Type::Personal,
        "N7LEM",
        "VK2DOT",
        "Test",
        Timestamp::UNIX_EPOCH,
    );
    let msg_id = store.create_message(hdr, "hello").unwrap();

    store.enqueue_for_remotes(msg_id, vec![id("W1AW")], ts(0)).unwrap();

    let w1aw = id("W1AW");
    let queue = forwarding.build_tx_queue(&w1aw, &store).unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(
        proposal::encode_proposal_line(&Proposal::Message(queue[0].proposal.clone())),
        format!("FB P N7LEM W1AW VK2DOT 1_KZ2X {}", r_lined("hello").len())
    );
}

#[test]
fn a_queue_with_a_message_whose_stored_addressee_is_not_one_is_the_stores_error() {
    let dir = TempDir::new().unwrap();
    let store = crate::store::Stores::open(dir.path(), &id("KZ2X")).unwrap().messages;
    let msg_id =
        store.create_message(make_message("ALL", "", message::Type::Bulletin), "hello").unwrap();
    store.enqueue_for_remotes(msg_id, vec![id("W1AW")], ts(0)).unwrap();
    rusqlite::Connection::open(dir.path().join("messages.db"))
        .unwrap()
        .execute("UPDATE message_headers SET to_call = ?1", ["ALL\rK 1"])
        .unwrap();

    let queue = Forwarding::new(vec![], id("KZ2X")).build_tx_queue(&id("W1AW"), &store);

    assert_eq!(
        queue.unwrap_err().to_string(),
        "database: Conversion error from type Text at index: 0, \
         message 1: to_call: \"ALL\\rK 1\" is not an addressee"
    );
}

// --- Forward display command tests ---

#[test]
fn remote_config_access() {
    let partners = vec![make_partner("W1AW", 60)];
    let forwarding = Forwarding::new(partners, id("TEST"));

    let w1aw = id("W1AW");
    let cfg = forwarding.remote_config(&w1aw).unwrap();
    assert_eq!(cfg.id, w1aw);
    assert!(forwarding.remote_config(&id("NOBODY")).is_none());
}

#[test]
fn a_proposal_the_filters_would_refuse_is_refused_before_its_body_comes() {
    let store = stores_at(&id("KZ2X")).messages;
    let mut forwarding = Forwarding::new(Vec::new(), id("N7LEM"));
    forwarding.rules.filters = MailFilterConfig {
        rej_from: vec!["W1AW".into()],
        fbb_filters: vec![urf_config::FbbFilterConfig {
            action: FilterResult::Reject,
            msg_type: Some(message::Type::Bulletin),
            min_len: Some(5000),
            ..Default::default()
        }],
        ..MailFilterConfig::default()
    };

    let proposed = |kind, from: &str, size| {
        Proposal::Message(proposal::Message {
            format: Kind::Ascii,
            header: proposal::Header {
                msg_type: kind,
                from: originator(from),
                to: recipient("ALL"),
                at_bbs: urf_mail::message::At::new("NOAM"),
                bid: urf_mail::message::Bid::new(&format!("{from}_{size}")).unwrap(),
            },
            size,
        })
    };

    assert_eq!(
        forwarding.dispositions(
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
    let forwarding = Forwarding::new(Vec::new(), id("N7LEM"));
    let store = stores_at(&id("KZ2X")).messages;

    let mut unread = make_message("VK2DOT", "NOAM", message::Type::Personal);
    unread.from = originator("K1ABC");
    unread.subject = "are you there".into();
    unread.created = ts(100_000);
    store.create_message(unread, "hello?").unwrap();

    let config = HousekeepingConfig {
        personal: SignedDuration::from_hours(30),
        bulletin: SignedDuration::from_hours(24 * 30),
        traffic: SignedDuration::from_hours(24 * 30),
        bid: SignedDuration::from_hours(24 * 60),
        ..Default::default()
    };
    let result = forwarding.run_housekeeping(&store, &config, ts(100_000 + 29 * 3600));
    assert_eq!((result.expired, result.non_delivery_reports), (0, 0));

    let result = forwarding.run_housekeeping(&store, &config, ts(100_000 + 31 * 3600));
    assert_eq!((result.expired, result.non_delivery_reports), (1, 1));
    let all = store.all_headers().unwrap();
    let ndr =
        all.iter().find(|h| h.dst.names("K1ABC")).expect("its sender is told it was not delivered");
    assert_eq!(ndr.from.to_string(), "SYSTEM");
    assert_eq!(ndr.subject.as_str(), "NDR: Message /VK2DOT/1 to VK2DOT undelivered");
    assert_eq!(
        store.read_body(ndr.id).unwrap(),
        "Non-delivery report:\nYour message /VK2DOT/1 to VK2DOT was not delivered.\n\
             Subject: are you there\nDate: 1970-01-02T03:46:40Z\nThe message has expired.\n"
    );

    let report = all
        .iter()
        .filter(|h| h.dst.names("SYSOP"))
        .max_by_key(|h| h.id.0)
        .expect("the sysop is told what the run did");
    assert_eq!(report.subject.as_str(), "Housekeeping");
    assert_eq!(
        store.read_body(report.id).unwrap(),
        "expired=1, purged=1, bids_removed=0, logs_deleted=0, ndr=1\n\n\
         Traffic Report:\n  Personal: 2\n  Bulletins: 0\n  Traffic: 0\n  Held: 0\n  Killed: 0\n  Total: 2\n"
    );

    let result = forwarding.run_housekeeping(&store, &config, ts(100_000 + 32 * 3600));
    assert_eq!((result.expired, result.non_delivery_reports), (0, 0));

    let result = forwarding.run_housekeeping(&store, &config, ts(100_000 + 200 * 3600));
    assert_eq!(
        (result.expired, result.non_delivery_reports),
        (4, 0),
        "SYSTEM's own notices expire without being reported on"
    );
}

#[test]
fn a_partners_queue_is_due_when_a_message_can_be_sent_or_a_reverse_call_is_owed() {
    let store = stores_at(&id("KZ2X")).messages;
    let calling = |call: &str, reverse| ForwardRemoteConfig { reverse, ..make_partner(call, 60) };
    let partners =
        vec![calling("W1AW", None), calling("VK2DOT", Some(ReverseForwarding { interval: None }))];
    let forwarding = Forwarding::new(partners, id("TEST"));
    let due = |call: &str| forwarding.is_due(&id(call), &store, ts(1000)).unwrap();
    assert_eq!((due("W1AW"), due("VK2DOT"), due("K1ABC")), (false, true, false));

    let held = message::New { held: true, ..make_message("WX", "WW", message::Type::Bulletin) };
    let held = store.create_message(held, "wx data").unwrap();
    store.enqueue_for_remotes(held, vec![id("W1AW")], ts(0)).unwrap();
    assert!(!due("W1AW"), "a held message waits for the sysop");

    store.unhold_message(held, ts(1000)).unwrap();
    assert!(due("W1AW"));
}

#[test]
fn a_message_to_an_internet_address_is_not_sent_to_a_partner_or_counted_for_it() {
    let store = stores_at(&id("KZ2X")).messages;
    let forwarding = Forwarding::new(vec![make_partner("W1AW", 60)], id("TEST"));
    let ann = message::Destination::Email("ann@example.org".parse().unwrap());
    let new = message::New { dst: ann, ..make_message("K1ABC", "", message::Type::Personal) };
    let queued = store.create_message(new, "hello").unwrap();
    let w1aw = id("W1AW");
    store.enqueue_for_remotes(queued, vec![w1aw], ts(0)).unwrap();

    assert_eq!(forwarding.build_tx_queue(&w1aw, &store).unwrap(), []);
    assert!(!forwarding.is_due(&w1aw, &store, ts(1000)).unwrap());
    assert_eq!(forwarding.partner(&store, &w1aw).unwrap().unwrap().queued, 0);
    assert_eq!(forwarding.partners(&store).unwrap()[0].1.queued, 0);
}
