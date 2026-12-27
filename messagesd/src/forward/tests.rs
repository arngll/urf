// SPDX-License-Identifier: ISC

use bstr::BString;
use messagesd_client::forward::{Queued, Unsendable};
use messagesd_client::message::Requester;
use messagesd_client::traffic::Act;
use urf::transport::Protocol;
use urf_config::{AtCall, ForwardRemoteConfig};
use urf_mail::message::testing::{originator, recipient};
use userd_client::sessions::{Opened, Opening, Terminal};

use super::*;
use crate::test_util::{Started, absent_sessions, absent_users, forwarding_to, stores};

const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

fn id(text: &str) -> station::Id {
    text.parse().unwrap()
}

struct Scheduled {
    forward: Handle,
    messages: message_store::Handle,
    wp: wp::Handle,
    started: Arc<Started>,
}

fn setup(forwarding: Forwarding, users: userd_client::Client) -> Setup {
    Setup {
        program: Arc::new(Started::default()),
        clock: Clock::fixed(NOW),
        forwarding,
        profiles: users.profiles,
        wp: users.wp,
        sessions: absent_sessions(),
        stores: stores(),
        autofwd: AutofwdConfig::default(),
        my_id: id("N7LEM"),
        wp_config: None,
    }
}

fn scheduled(setup: Setup) -> Scheduled {
    let (messages, wp) = (setup.stores.messages.clone(), setup.wp.clone());
    let started = Arc::new(Started::default());
    let setup = Setup { program: started.clone(), ..setup };
    Scheduled { forward: spawn(setup), messages, wp, started }
}

fn scheduling(partners: Vec<ForwardRemoteConfig>, local: &str) -> Scheduled {
    let users = userd::test_util::served().client;
    scheduled(setup(forwarding_to(partners, id(local)), users))
}

fn note(to: &str, subject: &str) -> message::New {
    urf_mail::message::testing::new_message(message::Type::Personal, "N7LEM", to, subject, NOW)
}

#[tokio::test]
async fn a_partner_is_offered_what_its_block_allows() {
    use urf_forward::fbb::sid;
    let Scheduled { forward, .. } = scheduling(
        vec![ForwardRemoteConfig {
            forwarding: urf_config::Forwarding::Fbb {
                allow_b1: false,
                allow_b2: true,
                allow_didadit: true,
            },
            ..ForwardRemoteConfig::new(id("W1AW"))
        }],
        "N7LEM",
    );

    let w1aw = id("W1AW");
    let k1abc = id("K1ABC");
    assert_eq!(
        forward.offer(&w1aw).await.unwrap().map(|offer| offer.sid),
        sid::parse_sid("[ubb-0.1.0-FHB2D$]")
    );
    assert_eq!(forward.offer(&k1abc).await.unwrap(), None);
}

#[tokio::test]
async fn a_partner_calling_from_its_base_callsign_is_known_as_its_block() {
    let w1aw_bbs = id("W1AW-1");
    let Scheduled { forward, messages, .. } =
        scheduling(vec![ForwardRemoteConfig::new(w1aw_bbs)], "N7LEM");
    let header = urf_mail::message::testing::new_message(
        message::Type::Personal,
        "N7LEM",
        "W1AW",
        "Queued",
        Timestamp::UNIX_EPOCH,
    );
    let queued = messages.create_message(header, "body").unwrap();
    messages.enqueue_for_remotes(queued, vec![w1aw_bbs], Timestamp::UNIX_EPOCH).unwrap();
    let caller = id("W1AW");
    assert!(forward.offer(&caller).await.unwrap().is_some());
    let queue = forward.tx_queue(&caller).await.unwrap();
    assert_eq!(queue.iter().map(|entry| entry.msg_id).collect::<Vec<_>>(), [queued]);
    assert!(forward.offer(&id("K1ABC")).await.unwrap().is_none());
}

#[tokio::test]
async fn the_sysop_queues_messages_for_a_partner_by_hand() {
    let w1aw = id("W1AW");
    let Scheduled { forward, messages, .. } = scheduling(
        vec![ForwardRemoteConfig { fwd_interval: None, ..ForwardRemoteConfig::new(w1aw) }],
        "N7LEM",
    );
    let local = messages
        .create_message(
            urf_mail::message::testing::new_message(
                message::Type::Personal,
                "N7LEM",
                "VK2DOT",
                "Nobody routes this",
                NOW,
            ),
            "hello",
        )
        .unwrap();
    assert_eq!(
        forward.queue_for(&w1aw, vec![local, message::Id(9)]).await.unwrap(),
        Queuing::Queued(vec![Queued::Queued(local), Queued::NotFound(message::Id(9))])
    );
    assert_eq!(messages.pending_for_remote(&w1aw).unwrap(), vec![local]);
    assert_eq!(forward.queue_for(&id("K1ABC"), vec![local]).await.unwrap(), Queuing::NotAPartner);
}

#[tokio::test]
async fn a_message_to_an_internet_address_is_not_queued_for_a_partner_by_hand() {
    let w1aw = id("W1AW");
    let Scheduled { forward, messages, .. } =
        scheduling(vec![ForwardRemoteConfig::new(w1aw)], "N7LEM");
    let ann = message::Destination::Email("ann@example.org".parse().unwrap());
    let sent =
        messages.create_message(message::New { dst: ann, ..note("K1ABC", "Hello") }, "").unwrap();

    assert_eq!(
        forward.queue_for(&w1aw, vec![sent]).await.unwrap(),
        Queuing::Queued(vec![Queued::Unsendable { id: sent, why: Unsendable::ToInternet }])
    );
    assert_eq!(messages.pending_for_remote(&w1aw).unwrap(), []);
}

#[tokio::test]
async fn a_message_that_no_session_would_send_is_not_queued_for_a_partner_by_hand() {
    let w1aw = id("W1AW");
    let Scheduled { forward, messages, .. } =
        scheduling(vec![ForwardRemoteConfig::new(w1aw)], "N7LEM");
    let killed = messages.create_message(note("VK2DOT", "Killed"), "").unwrap();
    messages.kill_message(killed).unwrap();
    let held = messages.create_message(note("VK2DOT", "Held"), "").unwrap();
    messages.hold_message(held).unwrap();
    let radiogram =
        |subject| message::New { msg_type: message::Type::Traffic, ..note("19147", subject) };
    let done = messages.create_message(radiogram("Done"), "").unwrap();
    messages.mark_done(done).unwrap();
    let claimed = messages.create_message(radiogram("Claimed"), "").unwrap();
    messages.enqueue_and_mark_routed(claimed, vec![], NOW).unwrap();
    let handler = Requester::Handler(*id("K1ABC").operator());
    messages.record(&claimed.into(), Act::Claimed, handler, NOW).unwrap();

    let unsendable = |id, why| Queued::Unsendable { id, why };
    assert_eq!(
        forward.queue_for(&w1aw, vec![killed, held, done, claimed]).await.unwrap(),
        Queuing::Queued(vec![
            unsendable(killed, Unsendable::Killed),
            unsendable(held, Unsendable::Held),
            unsendable(done, Unsendable::Done),
            unsendable(claimed, Unsendable::Claimed),
        ])
    );
    messages.unkill_message(killed).unwrap();
    messages.unhold_message(held, NOW).unwrap();
    messages.record(&claimed.into(), Act::Unclaimed, handler, NOW).unwrap();
    assert_eq!(messages.pending_for_remote(&w1aw).unwrap(), []);
}

#[tokio::test]
async fn a_reroute_sends_what_waited_for_an_old_route_by_the_routes_as_they_are() {
    let w1aw = id("W1AW");
    let old = id("N0OLD");
    let Scheduled { forward, messages, .. } = scheduling(
        vec![ForwardRemoteConfig {
            fwd_interval: None,
            to_calls: vec![recipient("VK2DOT")],
            ..ForwardRemoteConfig::new(w1aw)
        }],
        "N7LEM",
    );
    let waiting = messages
        .create_message(
            urf_mail::message::testing::new_message(
                message::Type::Personal,
                "N7LEM",
                "VK2DOT",
                "Routed before W1AW took VK2DOT",
                NOW,
            ),
            "hello",
        )
        .unwrap();
    messages.enqueue_and_mark_routed(waiting, vec![old], NOW).unwrap();
    assert_eq!(forward.reroute().await.unwrap(), 1);
    assert_eq!(messages.pending_for_remote(&w1aw).unwrap(), vec![waiting]);
    assert_eq!(messages.pending_for_remote(&old).unwrap(), vec![]);
}

fn delivery(
    msg_type: message::Type,
    to: &str,
    at_bbs: &str,
    bid: &str,
    subject: impl Into<message::Subject>,
    body: &[u8],
) -> urf_mail::Delivery {
    urf_mail::Delivery {
        msg_type,
        from: originator("VK2DOT"),
        dst: urf_mail::message::testing::station(to, at_bbs),
        bid: urf_mail::message::Bid::new(bid),
        subject: subject.into(),
        body: bytes::Bytes::copy_from_slice(body),
        attachments: Vec::new(),
    }
}

#[tokio::test]
async fn fwd_receive_message_via_forward_handle() {
    let Scheduled { forward: fwd_handle, messages, .. } = scheduling(vec![], "N7LEM");
    let result = fwd_handle
        .receive_message(
            Caller::OverTheAir,
            delivery(
                message::Type::Personal,
                "N7LEM",
                "NOAM",
                "BID999",
                "Test",
                b"Hello from forward",
            ),
        )
        .await;
    let header = messages.get_header(result.unwrap().unwrap()).unwrap().unwrap();
    assert_eq!(header.created, Timestamp::from_second(1_700_000_000).unwrap());
}

#[tokio::test]
async fn a_sender_is_seen_while_the_white_pages_are_not_broadcast() {
    let Scheduled { forward, wp, .. } = scheduling(vec![], "N7LEM");
    forward
        .receive_message(
            Caller::OverTheAir,
            delivery(message::Type::Personal, "N7LEM", "NOAM", "BID1", "Test", b"Hello"),
        )
        .await
        .unwrap()
        .unwrap();
    let seen = wp
        .lookup(&"VK2DOT".parse::<station::Callsign>().unwrap())
        .await
        .unwrap()
        .map(|record| (record.seen_count, record.last_seen));
    assert_eq!(seen, Some((1, Some(NOW))));
}

#[tokio::test]
async fn a_white_pages_update_is_not_taken_while_the_white_pages_are_not_broadcast() {
    let Scheduled { forward, wp, .. } = scheduling(vec![], "N7LEM");
    forward
        .receive_message(
            Caller::OverTheAir,
            delivery(
                message::Type::Bulletin,
                "WP",
                "WW",
                "BID2",
                "WP Update",
                b"On 240115 N7LEM/U @ W1AW zip 98101 Dan Seattle\r\n",
            ),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wp.lookup(&"N7LEM".parse::<station::Callsign>().unwrap()).await.unwrap(), None);
}

fn taking_part_in_the_white_pages() -> Scheduled {
    let users = userd::test_util::served().client;
    scheduled(Setup {
        wp_config: Some(WpConfig { broadcast_to: Vec::new() }),
        ..setup(forwarding_to(vec![], id("N7LEM")), users)
    })
}

async fn receive_wp_update(forward: &Handle, lines: &[u8]) {
    let update = delivery(message::Type::Bulletin, "WP", "WW", "BID2", "WP Update", lines);
    forward.receive_message(Caller::OverTheAir, update).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_white_pages_line_dated_after_now_is_a_change_made_now() {
    let Scheduled { forward, wp, .. } = taking_part_in_the_white_pages();
    receive_wp_update(&forward, b"On 681231 KZ2X/U @ W1AW zip ? Dan ?\r\n").await;

    let kz2x = "KZ2X".parse::<station::Callsign>().unwrap();
    let record = wp.lookup(&kz2x).await.unwrap().unwrap();
    assert_eq!((record.last_modified, record.last_seen), (Some(NOW), Some(NOW)));
    let said = broadcast::composed(&wp, broadcast::BROADCAST_AGE, NOW).await.unwrap().unwrap();
    assert_eq!(said.body, "On 231114 KZ2X/U @ W1AW zip ? Dan ?\r\n");

    let moved =
        userd_client::wp::UpdateInfo { homebbs: message::At::new("N7LEM"), ..Default::default() };
    let a_minute_later = NOW + SignedDuration::from_mins(1);
    assert!(
        wp.update(&kz2x, userd_client::wp::Type::User, &moved, a_minute_later).await.unwrap(),
        "the operator's own HOMEBBS is taken"
    );
    assert_eq!(wp.lookup_homebbs(&kz2x).await.unwrap(), message::At::new("N7LEM"));
}

#[tokio::test]
async fn a_white_pages_line_dated_before_now_keeps_its_date() {
    let Scheduled { forward, wp, .. } = taking_part_in_the_white_pages();
    receive_wp_update(&forward, b"On 231101 KZ2X/U @ W1AW zip ? Dan ?\r\n").await;

    let record = wp.lookup(&"KZ2X".parse::<station::Callsign>().unwrap()).await.unwrap().unwrap();
    let the_first_of_november = Timestamp::constant(1_698_796_800, 0);
    assert_eq!(record.last_modified, Some(the_first_of_november));
}

#[tokio::test]
async fn a_carriage_return_in_the_qth_of_a_white_pages_line_is_kept_and_broadcast_as_a_space() {
    let Scheduled { forward, wp, .. } = taking_part_in_the_white_pages();
    receive_wp_update(
        &forward,
        b"On 231113 KZ2X/U @ W1AW zip ? Dan Seattle\rOn 231113 K1ABC/U @ N7LEM zip ? Ann ?\r\n",
    )
    .await;

    let record = wp.lookup(&"KZ2X".parse::<station::Callsign>().unwrap()).await.unwrap().unwrap();
    assert_eq!(record.first_qth, "Seattle On 231113 K1ABC/U @ N7LEM zip ? Ann ?");
    assert_eq!(record.second_qth, "Seattle On 231113 K1ABC/U @ N7LEM zip ? Ann ?");
    let said = broadcast::composed(&wp, broadcast::BROADCAST_AGE, NOW).await.unwrap().unwrap();
    assert_eq!(
        said.body,
        "On 231113 KZ2X/U @ W1AW zip ? Dan Seattle On 231113 K1ABC/U @ N7LEM zip ? Ann ?\r\n"
    );
}

#[tokio::test]
async fn a_white_pages_line_that_is_not_utf_8_is_learned_and_said_again_octet_for_octet() {
    let Scheduled { forward, wp, .. } = taking_part_in_the_white_pages();
    let line = b"On 231113 KZ2X/U @ M\xDCLLER zip ? Ren\xE9 Tr\xE8s loin\r\n";
    receive_wp_update(&forward, line).await;

    let record = wp.lookup(&"KZ2X".parse::<station::Callsign>().unwrap()).await.unwrap().unwrap();
    assert_eq!(
        (record.name, record.first_qth, record.first_homebbs),
        (b"Ren\xE9".into(), b"Tr\xE8s loin".into(), message::At::new(b"M\xDCLLER"))
    );
    let said = broadcast::composed(&wp, broadcast::BROADCAST_AGE, NOW).await.unwrap().unwrap();
    assert_eq!(said.body, line);
}

fn forwarding_to_ab8pa() -> Scheduled {
    let partner = ForwardRemoteConfig {
        at_calls: vec![AtCall::Named(message::At::new("AB8PA").unwrap())],
        ..ForwardRemoteConfig::new(id("AB8PA-1"))
    };
    scheduling(vec![partner], "AB8PB")
}

async fn a_reply_is_queued_for_ab8pa(forward: &Handle, messages: &message_store::Handle, to: &str) {
    let reply = messages
        .create_message(
            urf_mail::message::testing::new_message(
                message::Type::Personal,
                "KD8QQQ",
                to,
                "Re: Playground test two",
                NOW,
            ),
            "Thanks, got it.",
        )
        .unwrap();
    forward.route_pending().await.unwrap();
    let partner = id("AB8PA-1");
    assert_eq!(messages.pending_for_remote(&partner).unwrap(), vec![reply]);
}

#[tokio::test]
async fn a_home_bbs_the_white_pages_know_routes_while_they_are_not_broadcast() {
    let Scheduled { forward, messages, wp, .. } = forwarding_to_ab8pa();
    wp.update(
        &"KD8XYZ".parse::<station::Callsign>().unwrap(),
        userd_client::wp::Type::Guessed,
        &userd_client::wp::UpdateInfo { homebbs: message::At::new("AB8PA"), ..Default::default() },
        Timestamp::constant(1_699_000_000, 0),
    )
    .await
    .unwrap();

    a_reply_is_queued_for_ab8pa(&forward, &messages, "KD8XYZ").await;
}

#[tokio::test]
async fn the_white_pages_learn_nothing_from_r_lines_dated_too_long_ago() {
    let Scheduled { forward, messages, wp, .. } = forwarding_to_ab8pa();
    let held = forward
        .receive_message(
            Caller::OverTheAir,
            delivery(
                message::Type::Personal,
                "KD8QQQ",
                "AB8PB",
                "1_AB8PA",
                "Old news",
                b"R:230816/2213Z 1@AB8PA.MI.USA.NA ubbnode0.1.0\r\n\r\nHello\n",
            ),
        )
        .await
        .unwrap()
        .unwrap();

    let home = async |call: &str| {
        wp.lookup(&call.parse::<station::Callsign>().unwrap())
            .await
            .unwrap()
            .map(|record| (record.first_homebbs, record.second_homebbs))
    };
    assert_eq!(home("VK2DOT").await, None, "the message is held");
    messages.unhold_message(held, NOW).unwrap();
    forward.released(held).await.unwrap();
    assert_eq!(home("VK2DOT").await, Some((None, None)), "seen, and nothing more");
    assert_eq!(home("AB8PA").await, None);
}

#[tokio::test]
async fn a_reply_goes_to_the_bbs_the_r_lines_say_the_sender_is_at() {
    let Scheduled { forward, messages, wp, .. } = forwarding_to_ab8pa();
    let body = format!(
        "R:231114/2200Z 1@AB8PA.MI.USA.NA ubbnode{}\r\n\r\nHello\n",
        env!("CARGO_PKG_VERSION")
    );
    forward
        .receive_message(
            Caller::OverTheAir,
            delivery(
                message::Type::Personal,
                "KD8QQQ",
                "AB8PB",
                "1_AB8PA",
                "Playground test two",
                body.as_bytes(),
            ),
        )
        .await
        .unwrap()
        .unwrap();

    let heard = Some(Timestamp::constant(1_699_999_200, 0));
    let record = async |call: &str| {
        wp.lookup(&call.parse::<station::Callsign>().unwrap()).await.unwrap().map(|record| {
            (record.wp_type, record.first_homebbs, record.second_homebbs, record.last_modified)
        })
    };
    let at = message::At::new("AB8PA.MI.USA.NA");
    assert_eq!(
        record("VK2DOT").await,
        Some((userd_client::wp::Type::Guessed, at.clone(), at.clone(), heard))
    );
    assert_eq!(
        record("AB8PA").await,
        Some((userd_client::wp::Type::Inferred, at.clone(), at, heard))
    );
    a_reply_is_queued_for_ab8pa(&forward, &messages, "VK2DOT").await;
}

#[tokio::test]
async fn fwd_confirm_sent_via_forward_handle() {
    let Scheduled { forward: fwd_handle, messages, .. } = scheduling(
        vec![ForwardRemoteConfig {
            fwd_interval: Some(Duration::from_secs(60)),
            ..ForwardRemoteConfig::new(id("W1AW"))
        }],
        "N7LEM",
    );
    let hdr = message::New {
        msg_type: message::Type::Bulletin,
        from: originator("N7LEM"),
        dst: urf_mail::message::testing::station("WX", "WW"),
        bid: None,
        subject: "Test".into(),
        created: Timestamp::UNIX_EPOCH,
        attachments: Vec::new(),
        held: false,
    };
    let msg_id = messages.create_message(hdr, "test").unwrap();
    let w1aw = id("W1AW");
    messages.enqueue_for_remotes(msg_id, vec![w1aw], Timestamp::UNIX_EPOCH).unwrap();
    assert!(!messages.pending_for_remote(&w1aw).unwrap().is_empty());

    fwd_handle.confirm_sent(msg_id, w1aw).await.unwrap();

    assert!(messages.pending_for_remote(&w1aw).unwrap().is_empty());
}

#[tokio::test]
async fn fwd_receive_duplicate_bid_rejected() {
    let Scheduled { forward: fwd_handle, .. } = scheduling(vec![], "N7LEM");
    let result1 = fwd_handle
        .receive_message(
            Caller::OverTheAir,
            delivery(message::Type::Bulletin, "WX", "WW", "DUPBID", "Weather", b"data"),
        )
        .await;
    assert!(matches!(result1, Ok(Ok(_))), "{result1:?}");

    let result2 = fwd_handle
        .receive_message(
            Caller::OverTheAir,
            delivery(message::Type::Bulletin, "WX", "WW", "DUPBID", "Weather2", b"data2"),
        )
        .await;
    assert_eq!(result2.unwrap().unwrap_err().to_string(), "duplicate BID: DUPBID");
}

#[tokio::test]
async fn forward_handle_run_housekeeping() {
    let Scheduled { forward: handle, .. } = scheduling(vec![], "N7LEM");
    let result = handle.run_housekeeping().await.unwrap();
    assert_eq!(result, HousekeepingResult::default(), "nothing to expire in an empty store");
}

async fn with_a_changed_white_pages_record(wp_enabled: bool) -> Scheduled {
    let users = userd::test_util::served().client;
    let broadcast_to = vec!["WP@W1AW".parse().unwrap(), "WP@VK2DOT".parse().unwrap()];
    let schedule = scheduled(Setup {
        wp_config: wp_enabled.then_some(WpConfig { broadcast_to }),
        ..setup(forwarding_to(vec![], id("N7LEM")), users)
    });
    schedule
        .wp
        .update(
            &"VK2DOT".parse::<station::Callsign>().unwrap(),
            userd_client::wp::Type::User,
            &userd_client::wp::UpdateInfo {
                name: Some("Dan".into()),
                homebbs: message::At::new("W1AW"),
                qth: Some("Seattle".into()),
                zip: Some("98101".into()),
            },
            NOW,
        )
        .await
        .unwrap();
    schedule
}

async fn housekeeping_with_white_pages(wp_enabled: bool) -> Scheduled {
    let schedule = with_a_changed_white_pages_record(wp_enabled).await;
    schedule.forward.run_housekeeping().await.unwrap();
    schedule
}

#[tokio::test]
async fn housekeeping_sends_the_white_pages_to_each_configured_address() {
    let Scheduled { forward: handle, messages, .. } = housekeeping_with_white_pages(true).await;

    let headers = messages.all_headers().unwrap();
    let sent: Vec<_> = headers
        .iter()
        .map(|h| (h.msg_type, h.from.clone(), h.dst.clone(), h.subject.as_bstr()))
        .collect();
    assert_eq!(
        sent,
        [
            (
                message::Type::Personal,
                originator("SYSTEM"),
                urf_mail::message::testing::station("SYSOP", ""),
                "Housekeeping".into()
            ),
            (
                message::Type::Bulletin,
                originator("N7LEM"),
                urf_mail::message::testing::station("WP", "W1AW"),
                "WP Update".into()
            ),
            (
                message::Type::Bulletin,
                originator("N7LEM"),
                urf_mail::message::testing::station("WP", "VK2DOT"),
                "WP Update".into()
            ),
        ],
        "the report to the sysop, then one bulletin per address"
    );
    let date = urf::time::utc(NOW, "%y%m%d");
    assert_eq!(
        messages.read_body(headers[1].id).unwrap(),
        format!("On {date} VK2DOT/U @ W1AW zip 98101 Dan Seattle\r\n")
    );
    handle.run_housekeeping().await.unwrap();
    let broadcasts = messages
        .all_headers()
        .unwrap()
        .iter()
        .filter(|h| h.subject.as_bstr() == "WP Update")
        .count();
    assert_eq!(broadcasts, 2, "nothing changed since, so nothing more is sent");
}

#[tokio::test]
async fn white_pages_changes_are_kept_for_the_next_broadcast_when_this_one_is_not_stored() {
    let Scheduled { forward: handle, messages, wp, .. } =
        with_a_changed_white_pages_record(true).await;
    messages.forget_bids_for_tests().unwrap();

    handle.run_housekeeping().await.unwrap();

    assert_eq!(messages.message_count().unwrap(), 0);
    assert_eq!(
        broadcast::composed(&wp, broadcast::BROADCAST_AGE, NOW).await.unwrap().unwrap().body,
        "On 231114 VK2DOT/U @ W1AW zip 98101 Dan Seattle\r\n"
    );
}

#[tokio::test]
async fn white_pages_changes_past_the_limit_of_one_broadcast_are_said_in_the_next() {
    let Scheduled { forward: handle, messages, wp, .. } =
        with_a_changed_white_pages_record(true).await;
    for call in ["K1ABC", "N7LEM"] {
        let info = userd_client::wp::UpdateInfo {
            homebbs: message::At::new("W1AW"),
            qth: Some("x".repeat(60_000).into()),
            ..Default::default()
        };
        let call = call.parse::<station::Callsign>().unwrap();
        wp.update(&call, userd_client::wp::Type::User, &info, NOW).await.unwrap();
    }
    let still_changed = async || -> Vec<String> {
        let records = wp.all_records().await.unwrap();
        records.iter().filter(|r| r.changed).map(|r| r.callsign.to_string()).collect()
    };

    handle.run_housekeeping().await.unwrap();
    assert_eq!(still_changed().await, ["VK2DOT"]);

    handle.run_housekeeping().await.unwrap();
    assert_eq!(still_changed().await, Vec::<String>::new());
    let headers = messages.all_headers().unwrap();
    let last = headers.iter().rfind(|h| h.subject.as_bstr() == "WP Update").unwrap();
    assert_eq!(
        messages.read_body(last.id).unwrap(),
        "On 231114 VK2DOT/U @ W1AW zip 98101 Dan Seattle\r\n"
    );
}

#[tokio::test]
async fn housekeeping_sends_no_white_pages_while_the_station_does_not_take_part() {
    let Scheduled { messages, .. } = housekeeping_with_white_pages(false).await;
    let headers = messages.all_headers().unwrap();
    let subjects: Vec<&BStr> = headers.iter().map(|h| h.subject.as_bstr()).collect();
    assert_eq!(subjects, ["Housekeeping"]);
}

#[tokio::test]
async fn a_message_waits_unrouted_until_the_users_it_depends_on_can_be_asked() {
    let partner = ForwardRemoteConfig {
        to_calls: vec![recipient("W1AW")],
        ..ForwardRemoteConfig::new(id("W1AW"))
    };
    let forwarding = forwarding_to(vec![partner], id("N7LEM"));
    let Scheduled { forward, messages, .. } = scheduled(setup(forwarding, absent_users()));
    let unknown = messages.create_message(note("VK2DOT", "Where are you"), "hello").unwrap();

    let refused = forward.route_pending().await.unwrap_err().to_string();

    assert!(refused.starts_with("forward: userd: "), "{refused}");
    assert_eq!(messages.unrouted().unwrap(), [unknown]);
}

#[tokio::test]
async fn a_message_is_taken_while_userd_does_not_answer() {
    let forwarding = forwarding_to(vec![], id("N7LEM"));
    let Scheduled { forward, messages, .. } = scheduled(setup(forwarding, absent_users()));

    let kept = forward
        .receive_message(
            Caller::OverTheAir,
            delivery(message::Type::Personal, "KD8QQQ", "", "BID3", "Hi", b"Hello"),
        )
        .await
        .unwrap()
        .unwrap();

    assert_eq!(messages.read_body(kept).unwrap(), "Hello");
    assert_eq!(messages.unrouted().unwrap(), [kept]);
}

fn w1aw_takes_vk2dots_mail(send_new: bool) -> Scheduled {
    let partner = ForwardRemoteConfig {
        to_calls: vec![recipient("VK2DOT")],
        send_new,
        ..ForwardRemoteConfig::new(id("W1AW"))
    };
    scheduling(vec![partner], "N7LEM")
}

#[tokio::test]
async fn a_partner_whose_queue_is_run_is_called_only_when_something_waits_for_it() {
    let Scheduled { forward, messages, started, .. } = w1aw_takes_vk2dots_mail(false);
    forward.run_queue(&id("W1AW")).await.unwrap();
    assert_eq!(started.partners(), [], "nothing waits");

    messages.create_message(note("VK2DOT", "Lunch"), "noon").unwrap();
    assert_eq!(forward.route_pending().await.unwrap(), 1);
    assert_eq!(started.partners(), [], "routing alone calls nobody");
    forward.run_queue(&id("W1AW")).await.unwrap();
    assert_eq!(started.partners(), [id("W1AW")]);
}

#[tokio::test]
async fn a_partner_that_is_sent_new_mail_at_once_is_called_as_the_message_is_routed() {
    let Scheduled { forward, messages, started, .. } = w1aw_takes_vk2dots_mail(true);
    messages.create_message(note("VK2DOT", "Lunch"), "noon").unwrap();
    assert_eq!(forward.route_pending().await.unwrap(), 1);
    assert_eq!(started.partners(), [id("W1AW")]);
}

#[tokio::test]
async fn a_partner_is_called_when_the_sysop_asks_and_not_again_while_the_program_runs() {
    let Scheduled { forward, started, messages, .. } = w1aw_takes_vk2dots_mail(true);
    let w1aw = id("W1AW");
    assert_eq!(forward.forward_now(&w1aw).await.unwrap(), Called::Started);
    assert_eq!(forward.forward_now(&w1aw).await.unwrap(), Called::AlreadyForwarding);
    messages.create_message(note("VK2DOT", "Lunch"), "noon").unwrap();
    assert_eq!(forward.route_pending().await.unwrap(), 1);
    forward.run_queue(&w1aw).await.unwrap();
    assert_eq!(forward.forward_now(&id("K1ABC")).await.unwrap(), Called::NotAPartner);
    assert_eq!(started.partners(), [w1aw]);
}

#[tokio::test]
async fn a_forward_task_that_has_ended_is_an_error_to_whoever_asks_it() {
    let (handle, received) = Handle::channel();
    drop(received);
    let gone = handle.partners().await.unwrap_err();
    assert!(matches!(gone, Error::Gone), "{gone:?}");
    assert_eq!(gone.to_string(), "forward task gone");
}

async fn connected(sessions: &Sessions, caller: &str) -> Opened {
    let opening = Opening {
        number: None,
        caller: id(caller),
        protocol: Protocol::Telnet,
        service: "bbs".to_owned(),
        pid: None,
        since: NOW,
        remote: None,
        port: None,
        terminal: Terminal::Holder,
    };
    sessions.open(&opening).await.unwrap()
}

fn telling(sessions: &Sessions) -> Scheduled {
    let partner = ForwardRemoteConfig {
        fwd_interval: None,
        ha_patterns: vec!["WW".into()],
        ..ForwardRemoteConfig::new(id("W1AW"))
    };
    let forwarding = forwarding_to(vec![partner], id("N7LEM"));
    let users = userd::test_util::served().client;
    scheduled(Setup { sessions: sessions.clone(), ..setup(forwarding, users) })
}

async fn next_told(opened: &mut Opened) -> Option<BString> {
    let told = tokio::time::timeout(Duration::from_secs(20), opened.told.next());
    told.await.expect("the session is told something").unwrap()
}

#[tokio::test]
async fn the_addressee_of_a_message_from_a_partner_is_told_of_it() {
    let sessions = userd::test_util::sessions();
    let mut kz2x = connected(&sessions, "KZ2X-7").await;
    let Scheduled { forward, .. } = telling(&sessions);

    let lunch = delivery(message::Type::Personal, "KZ2X", "", "BID1", "Lunch", b"noon");
    forward.receive_message(Caller::OverTheAir, lunch).await.unwrap().unwrap();

    assert_eq!(
        next_told(&mut kz2x).await,
        Some("\n*** N7LEM: new message from VK2DOT: Lunch\n".into())
    );
}

#[tokio::test]
async fn the_addressee_is_told_of_a_subject_as_the_octets_it_is() {
    let sessions = userd::test_util::sessions();
    let mut kz2x = connected(&sessions, "KZ2X-7").await;
    let Scheduled { forward, .. } = telling(&sessions);

    let subject = b"Tr\xE8s bien";
    let mail = delivery(message::Type::Personal, "KZ2X", "", "BID1", subject, b"oui");
    forward.receive_message(Caller::OverTheAir, mail).await.unwrap().unwrap();

    assert_eq!(
        next_told(&mut kz2x).await,
        Some(b"\n*** N7LEM: new message from VK2DOT: Tr\xE8s bien\n".into())
    );
}

#[tokio::test]
async fn the_addressee_of_a_message_at_our_hierarchical_address_is_told_of_it() {
    let sessions = userd::test_util::sessions();
    let mut kz2x = connected(&sessions, "KZ2X-7").await;
    let Scheduled { forward, messages, .. } = telling(&sessions);

    let personal = message::Type::Personal;
    let lunch = delivery(personal, "KZ2X", "N7LEM.CT.USA.NOAM", "BID1", "Lunch", b"noon");
    forward.receive_message(Caller::OverTheAir, lunch).await.unwrap().unwrap();

    assert_eq!(messages.pending_for_remote(&id("W1AW")).unwrap(), []);
    assert_eq!(
        next_told(&mut kz2x).await,
        Some("\n*** N7LEM: new message from VK2DOT: Lunch\n".into())
    );
}

#[tokio::test]
async fn nobody_is_told_of_a_message_that_is_not_new_personal_mail_for_a_user_here() {
    let sessions = userd::test_util::sessions();
    let mut vk2dot = connected(&sessions, "VK2DOT").await;
    let Scheduled { forward, messages, .. } = telling(&sessions);
    let create = |new: message::New| messages.create_message(new, "text").unwrap();
    let bulletin = message::Type::Bulletin;
    create(message::New { msg_type: bulletin, ..note("VK2DOT", "A bulletin") });
    let onward = urf_mail::message::testing::station("VK2DOT", "W1AW");
    let onward = create(message::New { dst: onward, ..note("VK2DOT", "For W1AW's BBS") });
    create(message::New { from: originator("VK2DOT"), ..note("K1ABC", "The sender's copy") });
    create(message::New { held: true, ..note("VK2DOT", "Held") });
    create(message::New { from: originator("VK2DOT"), ..note("VK2DOT", "To myself") });

    assert_eq!(forward.route_pending().await.unwrap(), 5);

    assert_eq!(messages.pending_for_remote(&id("W1AW")).unwrap(), [onward]);
    assert_eq!(
        next_told(&mut vk2dot).await,
        Some("\n*** N7LEM: new message from VK2DOT: To myself\n".into())
    );
    vk2dot.seat.hang_up().await.unwrap();
    assert_eq!(next_told(&mut vk2dot).await, None, "one line and no more");
}

#[tokio::test]
async fn a_message_that_is_routed_again_is_not_told_again() {
    let sessions = userd::test_util::sessions();
    let mut vk2dot = connected(&sessions, "VK2DOT").await;
    let Scheduled { forward, messages, .. } = telling(&sessions);
    messages.create_message(note("VK2DOT", "Lunch"), "noon").unwrap();
    assert_eq!(forward.route_pending().await.unwrap(), 1);
    assert_eq!(
        next_told(&mut vk2dot).await,
        Some("\n*** N7LEM: new message from N7LEM: Lunch\n".into())
    );

    messages.create_message(note("VK2DOT", "Dinner"), "six").unwrap();
    assert_eq!(forward.reroute().await.unwrap(), 1);

    assert_eq!(
        next_told(&mut vk2dot).await,
        Some("\n*** N7LEM: new message from N7LEM: Dinner\n".into())
    );
    vk2dot.seat.hang_up().await.unwrap();
    assert_eq!(next_told(&mut vk2dot).await, None, "one line and no more");
}

#[tokio::test]
async fn a_message_is_stored_and_routed_without_waiting_for_userd_to_tell_its_addressee() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("userd");
    let _silent = tokio::net::UnixListener::bind(&path).unwrap();
    let sessions = Sessions::at(&urf::dial::Address::Unix(path));
    let Scheduled { forward, messages, .. } = telling(&sessions);

    let lunch = delivery(message::Type::Personal, "KZ2X", "", "BID1", "Lunch", b"noon");
    let receiving = tokio::time::timeout(
        urf::dial::REPLY / 2,
        forward.receive_message(Caller::OverTheAir, lunch),
    );
    let received = receiving.await.expect("userd is not waited for").unwrap().unwrap();

    assert_eq!(messages.read_body(received).unwrap(), "noon");
    assert_eq!(messages.unrouted().unwrap(), []);
}
