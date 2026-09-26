// SPDX-License-Identifier: MIT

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
    let mut header = crate::test_util::header(id.0, mt, "N7LEM", to, "Test", Timestamp::UNIX_EPOCH);
    header.dst = crate::test_util::station(to, at);
    header.body_length = 5;
    header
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
        dst: crate::test_util::station(to, at_bbs),
        bid: crate::types::message::Bid::new(bid),
        subject: subject.into(),
        body: bytes::Bytes::copy_from_slice(body),
        attachments: Vec::new(),
    }
}

fn r_lined(body: &str) -> String {
    format!("R:700101/0000Z 1@KZ2X noded{}\r\n\r\n{body}", env!("CARGO_PKG_VERSION"))
}

fn ts(secs: i64) -> Timestamp {
    Timestamp::from_second(secs).unwrap()
}

#[test]
fn timer_countdown() {
    let partners = vec![make_partner("W1AW", 120), make_partner("VK2DOT", 60)];
    let mut engine = ForwardEngine::new(partners, id("TEST"));

    // After 30s, nothing fires
    let ready = engine.timer_tick(Duration::from_secs(30), ts(0));
    assert!(ready.is_empty());

    // After another 30s (total 60s), VK2DOT fires
    let ready = engine.timer_tick(Duration::from_secs(30), ts(0));
    assert_eq!(ready, vec![id("VK2DOT")]);

    // After another 60s (total 120s), both fire (VK2DOT again, W1AW first time)
    let ready = engine.timer_tick(Duration::from_secs(60), ts(0));
    assert_eq!(ready, vec![id("W1AW"), id("VK2DOT")]);
}

#[test]
fn a_partner_is_called_only_inside_its_time_bands() {
    let mut partner = make_partner("W1AW", 60);
    partner.fwd_times = vec![TimeBand::parse("0800-1000").unwrap()];
    let mut engine = ForwardEngine::new(vec![partner], id("TEST"));
    let at = |hhmm: &str| format!("2026-09-17T{hhmm}:00Z").parse::<Timestamp>().unwrap();

    assert_eq!(engine.timer_tick(Duration::from_secs(60), at("07:59")), Vec::<station::Id>::new());
    assert_eq!(engine.timer_tick(Duration::from_secs(60), at("08:00")), vec![id("W1AW")]);
    assert_eq!(engine.timer_tick(Duration::from_secs(60), at("10:00")), vec![id("W1AW")]);
    assert_eq!(engine.timer_tick(Duration::from_secs(60), at("10:01")), Vec::<station::Id>::new());
}

#[test]
fn a_time_band_may_pass_midnight() {
    let mut partner = make_partner("W1AW", 60);
    partner.fwd_times = vec![TimeBand::parse("2200-0200").unwrap()];
    let mut engine = ForwardEngine::new(vec![partner], id("TEST"));
    let at = |hhmm: &str| format!("2026-09-17T{hhmm}:00Z").parse::<Timestamp>().unwrap();

    assert_eq!(engine.timer_tick(Duration::from_secs(60), at("23:00")), vec![id("W1AW")]);
    assert_eq!(engine.timer_tick(Duration::from_secs(60), at("01:30")), vec![id("W1AW")]);
    assert_eq!(engine.timer_tick(Duration::from_secs(60), at("12:00")), Vec::<station::Id>::new());
}

#[test]
fn a_reverse_partner_is_due_a_call_once_rev_fwd_interval_has_passed_since_one_reached_it() {
    let mut partner = make_partner("W1AW", 60);
    partner.reverse_flag = true;
    partner.rev_fwd_interval = Some(Duration::from_secs(3600));
    let mut engine = ForwardEngine::new(vec![partner], id("TEST"));
    let w1aw = id("W1AW");

    assert!(engine.reverse_due(&w1aw, ts(1000)), "never reached");
    engine.reached(&w1aw, ts(1000));
    assert!(!engine.reverse_due(&w1aw, ts(4599)));
    assert!(engine.reverse_due(&w1aw, ts(4600)));
}

#[test]
fn a_partner_without_reverse_flag_is_never_due_a_reverse_call() {
    let engine = ForwardEngine::new(vec![make_partner("W1AW", 60)], id("TEST"));
    assert!(!engine.reverse_due(&id("W1AW"), ts(1000)));
}

#[test]
fn route_new_message_sets_needed() {
    let dir = TempDir::new().unwrap();
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();

    let mut p0 = make_partner("W1AW", 60);
    p0.ha_patterns = vec!["WW".into()];
    let mut p1 = make_partner("VK2DOT", 60);
    p1.ha_patterns = vec!["WW".into()];

    let partners = vec![p0, p1];
    let engine = ForwardEngine::new(partners, id("TEST"));

    // Create a message in the store so it has a real ID
    let hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
    let msg_id = store.create_message(hdr, "wx data").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    engine.route_new_message_with_profiles(&msg, None, None, None, &store, ts(0)).unwrap();

    assert_eq!(store.pending_for_remote(&id("W1AW")).unwrap(), vec![msg_id]);
    assert_eq!(store.pending_for_remote(&id("VK2DOT")).unwrap(), vec![msg_id]);
}

#[test]
fn a_disabled_partner_is_neither_called_nor_routed_to_but_still_answered() {
    let dir = TempDir::new().unwrap();
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let partner = ForwardRemoteConfig {
        enabled: false,
        to_calls: vec!["VK2DOT".into()],
        reverse_flag: true,
        ..make_partner("W1AW", 60)
    };
    let mut engine = ForwardEngine::new(vec![partner], id("TEST"));

    assert_eq!(engine.timer_tick(Duration::from_secs(60), ts(0)), Vec::<station::Id>::new());
    assert!(!engine.reverse_due(&id("W1AW"), ts(1000)));
    let hdr = make_header(message::Id(0), "VK2DOT", "", message::Type::Personal);
    let msg_id = store.create_message(hdr, "body").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap();
    let queued =
        engine.route_new_message_with_profiles(&msg, None, None, None, &store, ts(0)).unwrap();
    assert_eq!(queued, Vec::<station::Id>::new());
    assert!(
        engine.remote_config(&id("W1AW")).is_some(),
        "a call from the partner is still answered"
    );
}

#[test]
fn a_message_with_no_home_bbs_is_proposed_at_the_partner() {
    let dir = TempDir::new().unwrap();
    let partners =
        vec![ForwardRemoteConfig { to_calls: vec!["VK2DOT".into()], ..make_partner("W1AW", 60) }];
    let engine = ForwardEngine::new(partners, id("KZ2X"));

    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let hdr = make_header(message::Id(0), "VK2DOT", "", message::Type::Personal);
    let msg_id = store.create_message(hdr, "body").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    engine.route_new_message_with_profiles(&msg, None, None, None, &store, ts(0)).unwrap();

    let queue = engine.build_tx_queue(&id("W1AW"), &store).unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(
        crate::mail::fbb::proposal::encode_proposal_line(&Proposal::Message(
            queue[0].proposal.clone()
        )),
        format!("FB P N7LEM W1AW VK2DOT 1_KZ2X {}", r_lined("body").len()),
        "an empty field would collapse the line"
    );
}

#[test]
#[ignore = "usrv-6so.225"]
fn a_message_with_no_home_bbs_is_proposed_at_the_partners_callsign_without_its_ssid() {
    let dir = TempDir::new().unwrap();
    let partners =
        vec![ForwardRemoteConfig { to_calls: vec!["VK2DOT".into()], ..make_partner("W1AW-1", 60) }];
    let engine = ForwardEngine::new(partners, id("KZ2X"));

    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let hdr = make_header(message::Id(0), "VK2DOT", "", message::Type::Personal);
    let msg_id = store.create_message(hdr, "body").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    engine.route_new_message_with_profiles(&msg, None, None, None, &store, ts(0)).unwrap();

    let queue = engine.build_tx_queue(&id("W1AW-1"), &store).unwrap();
    assert_eq!(
        crate::mail::fbb::proposal::encode_proposal_line(&Proposal::Message(
            queue[0].proposal.clone()
        )),
        format!("FB P N7LEM W1AW VK2DOT 1_KZ2X {}", r_lined("body").len()),
    );
}

#[test]
fn build_tx_queue_reads_bodies() {
    let dir = TempDir::new().unwrap();
    let partners = vec![make_partner("W1AW", 60)];
    let engine = ForwardEngine::new(partners, id("KZ2X"));

    // Create a message in the store
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
    let msg_id = store.create_message(hdr, "wx data").unwrap();

    // Route it
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    engine.route_new_message_with_profiles(&msg, None, None, None, &store, ts(0)).unwrap();

    // Build TX queue
    let w1aw = id("W1AW");
    let queue = engine.build_tx_queue(&w1aw, &store).unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].msg_id, msg_id);
    assert_eq!(String::from_utf8(queue[0].body.clone()).unwrap(), r_lined("wx data"));
    assert_eq!(queue[0].proposal.to, "WX");
}

#[test]
fn a_forwarded_body_starts_with_this_bbss_r_line_and_its_size_counts_it() {
    let dir = TempDir::new().unwrap();
    let engine = ForwardEngine::with_routing(
        vec![make_partner("W1AW", 60)],
        id("AB8PA"),
        routing::Settings {
            hierarchical_address: crate::mail::ha::Address::of_route("AB8PA.MI.USA.NA", false),
            ..Default::default()
        },
    );
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let mut hdr = make_header(message::Id(0), "VK2DOT", "W1AW", message::Type::Personal);
    hdr.created = "2026-09-26T14:32:59Z".parse().unwrap();
    let msg_id = store.create_message(hdr, "Hello\n").unwrap();
    store.enqueue_for_remotes(msg_id, vec![id("W1AW")], ts(0)).unwrap();

    let queue = engine.build_tx_queue(&id("W1AW"), &store).unwrap();
    let body = format!(
        "R:260926/1432Z 1@AB8PA.MI.USA.NA noded{}\r\n\r\nHello\n",
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(String::from_utf8(queue[0].body.clone()).unwrap(), body);
    assert_eq!(queue[0].proposal.size, body.len());
}

#[test]
fn build_tx_queue_reports_a_message_whose_body_is_gone() {
    let dir = TempDir::new().unwrap();
    let engine = ForwardEngine::new(vec![make_partner("W1AW", 60)], id("KZ2X"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
    let msg_id = store.create_message(hdr, "wx data").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    engine.route_new_message_with_profiles(&msg, None, None, None, &store, ts(0)).unwrap();
    store.drop_body_for_tests(msg_id).unwrap();
    assert!(matches!(
        engine.build_tx_queue(&id("W1AW"), &store),
        Err(StoreError::NotFound(id)) if id == msg_id
    ));
}

#[test]
fn build_tx_queue_skips_killed() {
    let dir = TempDir::new().unwrap();
    let partners = vec![make_partner("W1AW", 60)];
    let engine = ForwardEngine::new(partners, id("KZ2X"));

    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
    let msg_id = store.create_message(hdr, "wx data").unwrap();

    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    engine.route_new_message_with_profiles(&msg, None, None, None, &store, ts(0)).unwrap();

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
    let engine = ForwardEngine::new(partners, id("TEST"));

    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
    let msg_id = store.create_message(hdr, "wx data").unwrap();

    let msg = store.get_header(msg_id).unwrap().unwrap().clone();
    engine.route_new_message_with_profiles(&msg, None, None, None, &store, ts(0)).unwrap();

    let w1aw = id("W1AW");
    assert!(!store.pending_for_remote(&w1aw).unwrap().is_empty());

    store.confirm_sent(msg_id, &w1aw, ts(0)).unwrap();
    assert!(store.pending_for_remote(&w1aw).unwrap().is_empty());
}

fn received_at_ab8pa(body: &[u8]) -> (message::Header, Option<(message::Header, String)>) {
    let dir = TempDir::new().unwrap();
    let engine = ForwardEngine::new(vec![], id("AB8PA"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("AB8PA")).unwrap();
    let id = engine
        .receive_message(
            delivery(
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
        .unwrap();
    let notice = store
        .get_header(message::Id(id.0 + 1))
        .unwrap()
        .map(|notice| (notice.clone(), store.read_body(notice.id).unwrap()));
    (store.get_header(id).unwrap().unwrap(), notice)
}

#[test]
fn a_message_whose_r_lines_name_us_twice_is_held_as_looping() {
    let (header, notice) = received_at_ab8pa(
        b"R:260926/2102Z 2@AB8PB noded0.1.0\r\n\
          R:260926/2101Z 1@AB8PA.MI.USA.NA noded0.1.0\r\n\
          R:260926/2100Z 9@AB8PB noded0.1.0\r\n\
          R:260926/2059Z 7@AB8PA noded0.1.0\r\n\r\nHello\n",
    );
    assert!(header.held);
    let (notice, text) = notice.expect("a notice");
    assert_eq!(
        (notice.from, notice.dst, notice.subject.as_str()),
        ("SYSTEM".into(), crate::test_util::station("SYSOP", ""), "Held message 1")
    );
    assert_eq!(text, "Held message 1: it may be looping\nFrom KD8XYZ to KD8QQQ: Round\n");
}

#[test]
fn a_message_whose_r_lines_name_us_once_is_taken() {
    let (header, notice) = received_at_ab8pa(
        b"R:260926/2102Z 2@AB8PB noded0.1.0\r\n\
          R:260926/2101Z 1@AB8PA.MI.USA.NA noded0.1.0\r\n\r\nHello\n",
    );
    assert!(!header.held);
    assert_eq!(notice, None);
}

fn held_at_ab8pa(r_line: &str) -> Option<String> {
    let (header, notice) = received_at_ab8pa(format!("{r_line}\r\n\r\nHi\n").as_bytes());
    assert_eq!(header.held, notice.is_some());
    notice.map(|(_, text)| text)
}

#[test]
fn a_message_its_r_lines_date_more_than_a_week_ahead_is_held() {
    assert_eq!(
        held_at_ab8pa("R:261004/2106Z 1@AB8PB noded0.1.0").as_deref(),
        Some(
            "Held message 1: its R: lines date it more than a week ahead\nFrom KD8XYZ to KD8QQQ: Round\n"
        )
    );
    assert_eq!(held_at_ab8pa("R:261004/2104Z 1@AB8PB noded0.1.0"), None, "seven days ahead is not");
}

#[test]
fn a_message_its_r_lines_date_older_than_the_bid_lifetime_or_max_age_is_held() {
    assert_eq!(
        held_at_ab8pa("R:260826/2105Z 1@AB8PB noded0.1.0").as_deref(),
        Some("Held message 1: its R: lines date it too long ago\nFrom KD8XYZ to KD8QQQ: Round\n")
    );
    assert_eq!(held_at_ab8pa("R:260826/2106Z 1@AB8PB noded0.1.0"), None, "thirty days is not");
}

#[test]
fn a_message_whose_first_r_line_date_cannot_be_read_is_held() {
    assert_eq!(
        held_at_ab8pa("R:260926/2100Z 2@AB8PB noded0.1.0\r\nR:2609/2059Z 1@AB8PC").as_deref(),
        Some(
            "Held message 1: the date on its R: lines cannot be read\nFrom KD8XYZ to KD8QQQ: Round\n"
        )
    );
}

#[test]
fn the_oldest_r_line_date_taken_is_the_shorter_of_the_bid_lifetime_and_max_age() {
    let dir = TempDir::new().unwrap();
    let mut config = crate::test_util::test_config_with_bbs();
    config.services.as_mut().and_then(|s| s.bbs.as_mut()).unwrap().lifetimes.max_age = 10;
    let engine = ForwardEngine::from_station_config(&config, id("AB8PA"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("AB8PA")).unwrap();
    let received = |r_line: &str, bid: &str| {
        let id = engine
            .receive_message(
                delivery(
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
            .unwrap();
        store.get_header(id).unwrap().unwrap().held
    };
    assert!(received("R:260915/2105Z 1@AB8PB", "1_AB8PB"), "eleven days");
    assert!(!received("R:260916/2106Z 2@AB8PB", "2_AB8PB"), "under ten days");
}

#[test]
fn a_forwarded_message_the_mail_filters_hold_is_held() {
    let dir = TempDir::new().unwrap();
    let mut config = crate::test_util::test_config_with_bbs();
    let mail = config.services.as_mut().and_then(|s| s.bbs.as_mut()).unwrap();
    mail.filters.bad_words = vec!["spam".into()];
    let engine = ForwardEngine::from_station_config(&config, id("N7LEM"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();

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
            "2026-09-26T21:05:00Z".parse().unwrap(),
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
    let engine = ForwardEngine::from_station_config(&config, id("N7LEM"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();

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
        (notice.from, notice.dst, notice.subject.as_str()),
        ("SYSTEM".into(), crate::test_util::station("N7LEM", ""), "Held message 1")
    );
    assert_eq!(
        store.read_body(notice.id).unwrap(),
        "Held message 1: a hold filter matched\nFrom VK2DOT to KZ2X: Offer\n"
    );
}

#[test]
fn receive_message_creates_in_store() {
    let dir = TempDir::new().unwrap();
    let partners = vec![make_partner("W1AW", 60)];
    let engine = ForwardEngine::new(partners, id("TEST"));

    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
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
    assert_eq!(hdr.from.to_string(), "VK2DOT");
    assert_eq!(hdr.dst, crate::test_util::station("N7LEM", "NOAM"));
    assert_eq!(hdr.bid.as_deref(), Some("BID123"));
    assert!(store.has_bid(&message::Bid::new("BID123").unwrap()).unwrap());
}

#[test]
fn a_known_bid_is_declined_and_the_rest_accepted() {
    let dir = TempDir::new().unwrap();
    let engine = ForwardEngine::new(vec![], id("TEST"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    engine
        .receive_message(
            delivery(message::Type::Bulletin, "VK2DOT", "WX", "WW", "KNOWN", "Weather", b"data"),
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
            at_bbs: crate::types::message::At::new("WW"),
            bid: crate::types::message::Bid::new(bid).unwrap(),
            size: 4,
        })
    };

    let decided = engine.dispositions(&[proposal("KNOWN"), proposal("NEW")], &store);

    assert_eq!(decided, vec![Disposition::Reject, Disposition::Accept]);
}

#[test]
fn a_message_entered_here_and_proposed_back_is_declined() {
    let dir = TempDir::new().unwrap();
    let engine = ForwardEngine::new(vec![], id("KZ2X"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    store
        .create_message(make_header(message::Id(0), "VK2DOT", "", message::Type::Personal), "a")
        .unwrap();
    let back = Proposal::Message(proposal::Message {
        format: Kind::Binary,
        msg_type: message::Type::Personal,
        from: "N7LEM".into(),
        to: "VK2DOT".into(),
        at_bbs: crate::types::message::At::new("KZ2X"),
        bid: crate::types::message::Bid::new("1_KZ2X").unwrap(),
        size: 4,
    });

    assert_eq!(engine.dispositions(&[back], &store), vec![Disposition::Reject]);
}

#[test]
fn a_bid_the_store_cannot_check_is_deferred_not_taken() {
    let dir = TempDir::new().unwrap();
    let engine = ForwardEngine::new(vec![], id("TEST"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    store.forget_bids_for_tests().unwrap();
    let proposal = |bid: &str| {
        Proposal::Message(proposal::Message {
            format: Kind::Binary,
            msg_type: message::Type::Bulletin,
            from: "VK2DOT".into(),
            to: "WX".into(),
            at_bbs: crate::types::message::At::new("WW"),
            bid: crate::types::message::Bid::new(bid).unwrap(),
            size: 4,
        })
    };

    assert_eq!(engine.dispositions(&[proposal("UNCHECKED")], &store), vec![Disposition::Defer]);
}

#[test]
fn receive_message_bid_dedup() {
    let dir = TempDir::new().unwrap();
    let partners = vec![make_partner("W1AW", 60)];
    let engine = ForwardEngine::new(partners, id("TEST"));

    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    engine
        .receive_message(
            delivery(message::Type::Bulletin, "VK2DOT", "WX", "WW", "BID123", "Weather", b"data"),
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
        Err(Rejection::DuplicateBid(bid)) => assert_eq!(bid.as_str(), "BID123"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn routing_names_the_partners_a_message_was_queued_for() {
    let dir = TempDir::new().unwrap();
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let mut partner = make_partner("W1AW", 60);
    partner.to_calls = vec!["N7LEM".into()];
    let engine = ForwardEngine::new(vec![partner, make_partner("VK2DOT", 60)], id("TEST"));
    let hdr = make_header(message::Id(0), "N7LEM", "", message::Type::Personal);
    let msg_id = store.create_message(hdr, "body").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();

    let queued: Vec<station::Id> =
        engine.route_new_message_with_profiles(&msg, None, None, None, &store, ts(0)).unwrap();

    assert_eq!(queued, vec![id("W1AW")]);
    assert_eq!(store.pending_for_remote(&id("W1AW")).unwrap(), vec![msg_id]);
}

#[test]
fn no_remotes_returns_empty() {
    let engine = ForwardEngine::new(vec![], id("TEST"));
    assert_eq!(engine.remote_count(), 0);
}

#[test]
fn the_partners_are_listed_in_order_with_what_waits_for_them() {
    let dir = TempDir::new().unwrap();
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let partners = vec![make_partner("W1AW", 60), make_partner("VK2DOT", 120)];
    let engine = ForwardEngine::new(partners, id("TEST"));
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
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();

    let mut p0 = make_partner("W1AW", 60);
    p0.at_calls = vec!["RELAY".parse().unwrap()];

    let partners = vec![p0];
    let engine = ForwardEngine::new(partners, id("TEST"));

    // Create WP store with mapping
    let wp = crate::store::wp::Handle::open(&dir.path().join("wp.db")).unwrap();
    wp.update(
        &crate::types::station::Callsign::new("VK2DOT").unwrap(),
        wp::Type::User,
        &wp::UpdateInfo { homebbs: message::At::new("RELAY"), ..Default::default() },
        jiff::Timestamp::UNIX_EPOCH,
    )
    .unwrap();

    // Create a message in the store so it has a real ID
    let hdr = make_header(message::Id(0), "VK2DOT", "", message::Type::Personal);
    let msg_id = store.create_message(hdr, "test").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();

    engine.route_new_message_with_profiles(&msg, Some(&wp), None, None, &store, ts(0)).unwrap();
    assert_eq!(store.pending_for_remote(&id("W1AW")).unwrap(), vec![msg_id]);
}

#[test]
fn route_new_message_without_wp_no_match() {
    let dir = TempDir::new().unwrap();
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();

    let mut p0 = make_partner("W1AW", 60);
    p0.at_calls = vec!["RELAY".parse().unwrap()];

    let partners = vec![p0];
    let engine = ForwardEngine::new(partners, id("TEST"));

    // Create a message in the store so it has a real ID
    let hdr = make_header(message::Id(0), "VK2DOT", "", message::Type::Personal);
    let msg_id = store.create_message(hdr, "test").unwrap();
    let msg = store.get_header(msg_id).unwrap().unwrap().clone();

    engine.route_new_message_with_profiles(&msg, None, None, None, &store, ts(0)).unwrap();
    assert_eq!(store.pending_for_remote(&id("W1AW")).unwrap(), vec![]);
}

#[test]
fn run_housekeeping_expires_old_messages() {
    let dir = TempDir::new().unwrap();
    let partners = vec![make_partner("W1AW", 60)];
    let engine = ForwardEngine::new(partners, id("TEST"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();

    // Create an old personal message
    let mut hdr = make_header(message::Id(0), "VK2DOT", "NOAM", message::Type::Personal);
    hdr.created = ts(1000); // very old
    let msg_id = store.create_message(hdr, "old msg").unwrap();

    // Enqueue it for a remote
    store.enqueue_for_remotes(msg_id, vec![id("W1AW")], ts(0)).unwrap();

    let config = HousekeepingConfig {
        personal: SignedDuration::from_secs(5000),
        bulletin: SignedDuration::from_hours(24 * 30),
        traffic: SignedDuration::from_hours(24 * 30),
        bid: SignedDuration::from_hours(24 * 60),
        ..Default::default()
    };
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
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let engine = ForwardEngine::new(vec![], id("TEST"));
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
fn expired_personal_messages_nobody_read_are_reported_undelivered() {
    let dir = TempDir::new().unwrap();
    let engine = ForwardEngine::new(vec![make_partner("W1AW", 60)], id("TEST"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let mut hdr = make_header(message::Id(0), "VK2DOT", "NOAM", message::Type::Personal);
    hdr.created = ts(1000);
    let queued = store.create_message(hdr.clone(), "queued").unwrap();
    store.enqueue_for_remotes(queued, vec![id("W1AW")], ts(0)).unwrap();
    let unread = store.create_message(hdr, "unread").unwrap();
    let config =
        HousekeepingConfig { personal: SignedDuration::from_secs(500), ..Default::default() };

    let result = engine.run_housekeeping(&store, &config, ts(100_000));

    assert_eq!(
        (result.expired, result.purged, result.non_delivery_reports),
        (2, 2, 2),
        "both are over their life and neither was delivered"
    );
    assert!(store.get_header(queued).unwrap().is_none());
    assert!(store.get_header(unread).unwrap().is_none());
}

#[test]
fn run_housekeeping_keeps_young() {
    let dir = TempDir::new().unwrap();
    let engine = ForwardEngine::new(vec![], id("TEST"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();

    let mut hdr = make_header(message::Id(0), "VK2DOT", "NOAM", message::Type::Personal);
    hdr.created = ts(99_000); // recent
    store.create_message(hdr, "new msg").unwrap();

    let config = HousekeepingConfig {
        personal: SignedDuration::from_secs(5000),
        bulletin: SignedDuration::from_hours(24 * 30),
        traffic: SignedDuration::from_hours(24 * 30),
        bid: SignedDuration::from_hours(24 * 60),
        ..Default::default()
    };
    let result = engine.run_housekeeping(&store, &config, ts(100_000));
    assert_eq!(result.expired, 0);
    assert_eq!(result.purged, 0);
}

#[test]
fn run_housekeeping_expires_bids() {
    let dir = TempDir::new().unwrap();
    let engine = ForwardEngine::new(vec![], id("TEST"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();

    // Manually insert old BIDs
    let mut hdr = make_header(message::Id(0), "WX", "WW", message::Type::Bulletin);
    hdr.bid = crate::types::message::Bid::new("OLD_BID");
    hdr.created = ts(1000);
    store.create_message(hdr, "old").unwrap();

    let config = HousekeepingConfig {
        bulletin: SignedDuration::from_secs(500),
        bid: SignedDuration::from_secs(5000),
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
    let engine = ForwardEngine::new(vec![], id("TEST"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();

    let config = HousekeepingConfig::default();
    let result = engine.run_housekeeping(&store, &config, ts(100_000));
    assert_eq!(result.expired, 0);
    assert_eq!(result.purged, 0);
    assert_eq!(result.bids_removed, 0);
}

#[test]
fn run_housekeeping_mixed_types() {
    let dir = TempDir::new().unwrap();
    let engine = ForwardEngine::new(vec![], id("TEST"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();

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
        personal: SignedDuration::from_secs(50_000),
        bulletin: SignedDuration::from_secs(5000),
        traffic: SignedDuration::from_secs(5000),
        bid: SignedDuration::from_hours(24 * 60),
        ..Default::default()
    };
    let result = engine.run_housekeeping(&store, &config, ts(100_000));
    assert_eq!(result.expired, 2); // bulletin + traffic
    assert_eq!(result.purged, 2);
    let left = store.all_headers().unwrap();
    assert!(left.iter().any(|h| h.msg_type == message::Type::Personal && h.dst.names("VK2DOT")));
    assert!(
        left.iter().any(|h| h.dst.names("SYSOP") && h.subject == "Housekeeping"),
        "a run says what it did"
    );
}

#[test]
fn auto_generate_bid() {
    let engine = ForwardEngine::new(vec![], id("KZ2X"));
    let dir = TempDir::new().unwrap();
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();
    let hdr = message::Header {
        id: message::Id(0),
        msg_type: message::Type::Personal,
        from: "N7LEM".into(),
        dst: crate::test_util::station("VK2DOT", ""),
        bid: None,
        subject: "Test".into(),
        body_length: 5,
        created: Timestamp::UNIX_EPOCH,
        ..Default::default()
    };
    let msg_id = store.create_message(hdr, "hello").unwrap();

    // Enqueue via the store
    store.enqueue_for_remotes(msg_id, vec![id("W1AW")], ts(0)).unwrap();

    let w1aw = id("W1AW");
    let queue = engine.build_tx_queue(&w1aw, &store).unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(
        proposal::encode_proposal_line(&Proposal::Message(queue[0].proposal.clone())),
        format!("FB P N7LEM W1AW VK2DOT 1_KZ2X {}", r_lined("hello").len())
    );
}

// --- Forward display command tests ---

#[test]
fn remote_config_access() {
    let partners = vec![make_partner("W1AW", 60)];
    let engine = ForwardEngine::new(partners, id("TEST"));

    let w1aw = id("W1AW");
    let cfg = engine.remote_config(&w1aw).unwrap();
    assert_eq!(cfg.id, w1aw);
    assert!(engine.remote_config(&id("NOBODY")).is_none());
}

#[test]
fn a_proposal_the_filters_would_refuse_is_refused_before_its_body_comes() {
    let dir = TempDir::new().unwrap();
    let store = message_store::Handle::open(&dir.path().join("mail.db"), &id("KZ2X")).unwrap();
    let mut engine = ForwardEngine::new(Vec::new(), id("N7LEM"));
    engine.filters = MailFilterConfig {
        rej_from: vec!["W1AW".into()],
        fbb_filters: vec![crate::types::config::FbbFilterConfig {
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
            msg_type: kind,
            from: from.into(),
            to: "ALL".into(),
            at_bbs: crate::types::message::At::new("NOAM"),
            bid: crate::types::message::Bid::new(&format!("{from}_{size}")).unwrap(),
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
    let engine = ForwardEngine::new(Vec::new(), id("N7LEM"));
    let store = message_store::Handle::open(&dir.path().join("test.db"), &id("KZ2X")).unwrap();

    let mut unread = make_header(message::Id(0), "VK2DOT", "NOAM", message::Type::Personal);
    unread.from = "K1ABC".into();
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
    let result = engine.run_housekeeping(&store, &config, ts(100_000 + 29 * 3600));
    assert_eq!((result.expired, result.non_delivery_reports), (0, 0));

    let result = engine.run_housekeeping(&store, &config, ts(100_000 + 31 * 3600));
    assert_eq!((result.expired, result.non_delivery_reports), (1, 1));
    let all = store.all_headers().unwrap();
    let ndr =
        all.iter().find(|h| h.dst.names("K1ABC")).expect("its sender is told it was not delivered");
    assert_eq!(ndr.from.to_string(), "SYSTEM");
    assert_eq!(ndr.subject, "NDR: Message 1 to VK2DOT undelivered");
    assert_eq!(
        store.read_body(ndr.id).unwrap(),
        "Non-delivery report:\nYour message #1 to VK2DOT was not delivered.\n\
             Subject: are you there\nDate: 1970-01-02T03:46:40Z\nThe message has expired.\n"
    );

    let report = all
        .iter()
        .filter(|h| h.dst.names("SYSOP"))
        .max_by_key(|h| h.id.0)
        .expect("the sysop is told what the run did");
    assert_eq!(report.subject, "Housekeeping");
    assert_eq!(
        store.read_body(report.id).unwrap(),
        "expired=1, purged=1, bids_removed=0, logs_deleted=0, ndr=1\n\n\
         Traffic Report:\n  Personal: 2\n  Bulletins: 0\n  Traffic: 0\n  Held: 0\n  Killed: 0\n  Total: 2\n"
    );

    let result = engine.run_housekeeping(&store, &config, ts(100_000 + 32 * 3600));
    assert_eq!((result.expired, result.non_delivery_reports), (0, 0));

    let result = engine.run_housekeeping(&store, &config, ts(100_000 + 200 * 3600));
    assert_eq!(
        (result.expired, result.non_delivery_reports),
        (4, 0),
        "SYSTEM's own notices expire without being reported on"
    );
}
