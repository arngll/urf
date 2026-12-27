// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bstr::BString;
use bytes::Bytes;
use futures_util::future::{BoxFuture, FutureExt};
use messages_api::v1;
use messagesd_client::Client;
use messagesd_client::delivery::{Accepted, Addressed};
use messagesd_client::forward::session::Ledger;
use messagesd_client::forward::{
    Called, Decision, Handle, Partner, Queued, Queuing, Rejection, internet_gateway,
};
use messagesd_client::fwd_history::{DestinationHistory, Outcome, PartnerStats};
use messagesd_client::message::Requester;
use messagesd_client::wire::forward as codec;
use tokio::net::UnixListener;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use tonic::Request;
use urf::dial::Address;
use urf::station;
use urf::stationd::testing::serving::{self, Raw, raw, refused};
use urf::transport::Protocol;
use urf_config::{AutofwdConfig, ForwardRemoteConfig, MailConfig, MailFilterConfig};
use urf_forward::fbb::proposal::{self, Proposal};
use urf_forward::fbb::sid::Offer;
use urf_mail::message;
use urf_mail::message::testing::{originator, recipient};
use urf_mail::{Caller, Delivery, Gateway};
use userd_client::sessions::{Opening, Terminal};
use userd_client::wp;

use crate::Station;
use crate::calls::Program;
use crate::store::Stores;
use crate::test_util::{
    Served, Started, served, served_as, served_with, socket, station, stores, stores_at,
};

const WITHIN: Duration = Duration::from_secs(20);
const STOPPING: &str = "messagesd: the station is shutting down";

fn id(text: &str) -> station::Id {
    text.parse().unwrap()
}

fn delivery(bid: &str) -> Delivery {
    Delivery {
        msg_type: message::Type::Personal,
        from: originator("VK2DOT"),
        dst: urf_mail::message::testing::station("N7LEM", "WW"),
        bid: message::Bid::new(bid),
        subject: "Hello".into(),
        body: Bytes::from_static(b"body"),
        attachments: Vec::new(),
    }
}

#[tokio::test]
async fn a_session_reaches_the_schedule_through_the_socket_of_messagesd() {
    let vk2dot = id("VK2DOT");
    let partners = vec![ForwardRemoteConfig::new(vk2dot)];
    let Served { client, stores } =
        served_with(MailConfig { forward_remotes: partners, ..Default::default() });
    let messages = stores.messages;
    let forward = client.forward();
    let rain = message::New {
        msg_type: message::Type::Bulletin,
        dst: urf_mail::message::testing::station("WX", "WW"),
        bid: message::Bid::new("7_N7LEM"),
        ..super::note("WX", "Rain")
    };
    let rain = messages.create_message(rain, "rain").unwrap();
    messages.enqueue_for_remotes(rain, vec![vk2dot], super::NOW).unwrap();

    let received = forward.receive_message(Caller::OverTheAir, delivery("1_VK2DOT")).await.unwrap();
    let header = messages.get_header(received).unwrap().unwrap();
    assert_eq!(header.bid.as_bstr(), "1_VK2DOT");
    assert_eq!(header.dst, urf_mail::message::testing::station("N7LEM", "WW"));
    let refused =
        forward.receive_message(Caller::OverTheAir, delivery("1_VK2DOT")).await.unwrap_err();
    assert_eq!(refused.to_string(), "duplicate BID: 1_VK2DOT");

    let waiting = forward.tx_queue(&vk2dot).await.unwrap();
    let [entry] = &waiting[..] else { panic!("{waiting:?}") };
    assert_eq!(
        entry.proposal.header,
        proposal::Header {
            msg_type: message::Type::Bulletin,
            from: originator("N7LEM"),
            to: recipient("WX"),
            at_bbs: message::At::new("WW"),
            bid: message::Bid::new("7_N7LEM").unwrap(),
        }
    );
    assert_eq!((entry.msg_id, &entry.subject), (rain, &"Rain".into()));
    assert!(entry.body.ends_with(b"rain"), "{entry:?}");

    let proposals = vec![
        Proposal::Message(entry.proposal.clone()),
        Proposal::Encapsulated {
            bid: message::Bid::new("8_N7LEM").unwrap(),
            size: 9,
            compressed_size: 5,
        },
    ];
    let decided = forward.decide(Caller::OverTheAir, proposals).await.unwrap();
    assert_eq!(decided, [Decision::KnownBid, Decision::Accept]);

    forward.confirm_sent(rain, vk2dot).await.unwrap();
    assert_eq!(messages.pending_for_remote(&vk2dot).unwrap(), []);

    let outcome = Outcome::Delivered { rtt: Duration::from_secs(2), bytes: 4 };
    forward.session_ended(&vk2dot, vec![rain], outcome).await.unwrap();
    assert_eq!(
        client.hadr.destinations().await.unwrap(),
        [DestinationHistory {
            dst: "WW".into(),
            partners: vec![PartnerStats {
                id: vk2dot,
                avg_rtt: Duration::from_secs(2),
                success_count: 1,
                fail_count: 0,
                total_bytes: 4,
                hops: 0,
            }],
            selected_partner: None,
        }]
    );
}

async fn assert_the_second_partner_is_chosen_once_it_has_carried_two(at: &str) {
    let partners = ["N1AA", "N7LEM"].map(|partner| ForwardRemoteConfig {
        to_calls: vec![recipient("KZ2X")],
        ..ForwardRemoteConfig::new(id(partner))
    });
    let mail = MailConfig {
        forward_remotes: partners.to_vec(),
        autofwd: AutofwdConfig { enabled: true, ..Default::default() },
        ..Default::default()
    };
    let ab8pb = id("AB8PB");
    let Served { client, stores } =
        served_as(stores_at(&ab8pb), Station { mail, ..station(&ab8pb) });
    let messages = stores.messages;
    let forward = client.forward();
    let [n1aa, n7lem] = partners.map(|partner| partner.id);
    let stored = |subject| {
        let dst = urf_mail::message::testing::station("KZ2X", at);
        messages.create_message(message::New { dst, ..super::note("KZ2X", subject) }, "hi").unwrap()
    };

    let first = stored("First");
    forward.route_pending().await.unwrap();
    assert_eq!(messages.pending_for_remote(&n1aa).unwrap(), [first]);
    messages.enqueue_for_remotes(first, vec![n7lem], super::NOW).unwrap();
    for _ in 0..2 {
        let queue = forward.tx_queue(&n7lem).await.unwrap();
        let mut ledger = Ledger::open(&queue);
        ledger.answered(first);
        ledger.completed();
        ledger.close(&forward, &n7lem).await.unwrap();
    }

    let next = stored("Next");
    forward.route_pending().await.unwrap();
    assert_eq!(messages.pending_for_remote(&n1aa).unwrap(), [first]);
    assert_eq!(messages.pending_for_remote(&n7lem).unwrap(), [first, next]);
}

#[tokio::test]
async fn what_was_sent_for_a_hierarchical_address_is_found_when_the_next_one_is_routed() {
    assert_the_second_partner_is_chosen_once_it_has_carried_two("W1AW.CT.USA.NA").await;
}

#[tokio::test]
async fn what_was_sent_for_a_callsign_with_no_bbs_is_found_when_the_next_one_is_routed() {
    assert_the_second_partner_is_chosen_once_it_has_carried_two("").await;
}

#[tokio::test]
async fn a_session_counts_once_for_each_destination_it_carried_mail_for() {
    let (served, forward) = with_a_partner();
    let messages = &served.stores.messages;
    let stored = |to: &str, at: &str| {
        let dst = urf_mail::message::testing::station(to, at);
        messages.create_message(message::New { dst, ..super::note(to, "Lunch") }, "noon").unwrap()
    };
    let sent = vec![
        stored("K1ABC", "GB7XYZ.GBR.EU"),
        stored("VK2DOT", "GB7XYZ"),
        stored("KZ2X", ""),
        message::Id(9),
    ];
    let outcome = Outcome::Failed { rtt: Duration::from_secs(2) };
    forward.session_ended(&id("W1AW"), sent, outcome).await.unwrap();
    let recorded: Vec<(BString, u32)> = served
        .client
        .hadr
        .destinations()
        .await
        .unwrap()
        .into_iter()
        .map(|history| (history.dst, history.partners[0].fail_count))
        .collect();
    assert_eq!(recorded, [("GB7XYZ".into(), 1), ("KZ2X".into(), 1)]);
}

fn w1aw_1() -> ForwardRemoteConfig {
    ForwardRemoteConfig {
        to_calls: vec![recipient("VK2DOT")],
        ..ForwardRemoteConfig::new(id("W1AW-1"))
    }
}

fn with_a_partner() -> (Served, Handle) {
    let served = served_with(MailConfig { forward_remotes: vec![w1aw_1()], ..Default::default() });
    let forward = served.client.forward();
    (served, forward)
}

#[tokio::test]
async fn the_offer_to_a_partner_has_the_largest_block_that_its_configuration_gives() {
    let w1aw = ForwardRemoteConfig { max_fbb_block_size: 2_000, ..w1aw_1() };
    let mail = MailConfig { forward_remotes: vec![w1aw], ..MailConfig::default() };
    let forward = served_with(mail).client.forward();
    let offer = forward.offer(&id("W1AW")).await.unwrap().expect("a partner has an offer");
    assert_eq!(offer.max_block_size, 2_000);
}

#[tokio::test]
async fn a_partner_is_listed_with_its_address_and_what_waits_whichever_ssid_it_calls_from() {
    let (served, forward) = with_a_partner();
    let sent = message::New { bid: None, ..super::note("VK2DOT", "Lunch") };
    let sent = served.stores.messages.create_message(sent, "noon").unwrap();
    assert_eq!(forward.route_pending().await.unwrap(), 1);

    let listed = Partner { id: id("W1AW-1"), queued: 1 };
    assert_eq!(forward.partner(&id("W1AW")).await.unwrap(), Some(listed));
    assert_eq!(forward.partners().await.unwrap(), [listed]);
    assert_eq!(forward.partner(&id("K1ABC")).await.unwrap(), None);
    assert!(forward.is_partner(&id("W1AW")).await.unwrap());
    assert!(!forward.is_partner(&id("K1ABC")).await.unwrap());

    let waiting = forward.tx_queue(&id("W1AW")).await.unwrap();
    assert_eq!(waiting.iter().map(|entry| entry.msg_id).collect::<Vec<_>>(), [sent]);
    forward.confirm_sent(sent, id("W1AW")).await.unwrap();
    assert_eq!(forward.tx_queue(&id("W1AW")).await.unwrap(), []);
}

#[tokio::test]
async fn the_sysop_queues_and_reroutes_messages_through_the_socket_of_messagesd() {
    let (served, forward) = with_a_partner();
    let (w1aw, k1abc) = (id("W1AW"), id("K1ABC"));
    assert_eq!(forward.offer(&w1aw).await.unwrap(), Some(Offer::to(Some(&w1aw_1()))));
    assert_eq!(forward.offer(&k1abc).await.unwrap(), None);
    forward.reached(&w1aw).await.unwrap();

    let sent = message::New { bid: None, ..super::note("VK2DOT", "Lunch") };
    let sent = served.stores.messages.create_message(sent, "noon").unwrap();
    assert_eq!(
        forward.queue_for(&w1aw, vec![sent, message::Id(9)]).await.unwrap(),
        Queuing::Queued(vec![Queued::Queued(sent), Queued::NotFound(message::Id(9))])
    );
    assert_eq!(forward.queue_for(&k1abc, vec![sent]).await.unwrap(), Queuing::NotAPartner);
    assert_eq!(forward.route_pending().await.unwrap(), 1);
    assert_eq!(forward.reroute().await.unwrap(), 1);
    assert_eq!(served.stores.messages.pending_for_remote(&id("W1AW-1")).unwrap(), [sent]);
}

#[tokio::test]
async fn what_became_of_a_call_the_sysop_asked_for_is_returned_across_the_socket() {
    let started = Arc::new(Started::default());
    let mail = MailConfig { forward_remotes: vec![w1aw_1()], ..Default::default() };
    let station = Station { mail, program: started.clone(), ..station(&id("N7LEM")) };
    let forward = served_as(stores(), station).client.forward();
    assert_eq!(forward.forward_now(&id("W1AW")).await.unwrap(), Called::Started);
    assert_eq!(forward.forward_now(&id("W1AW")).await.unwrap(), Called::AlreadyForwarding);
    assert_eq!(forward.forward_now(&id("K1ABC")).await.unwrap(), Called::NotAPartner);
    assert_eq!(started.partners(), [id("W1AW-1")]);
}

#[tokio::test]
async fn a_message_submitted_is_kept_held_or_refused_by_the_rules_messagesd_was_given() {
    let filters = MailFilterConfig {
        reject: urf_config::MailPatterns { to: vec!["BANNED".into()], ..Default::default() },
        bad_words: vec!["spam".into()],
        ..Default::default()
    };
    let Served { client, .. } = served_with(MailConfig { filters, ..Default::default() });
    let messages = &client.messages;
    let to = |to: &str, bid: &str, body: &'static [u8]| Delivery {
        dst: urf_mail::message::testing::station(to, ""),
        body: Bytes::from_static(body),
        ..delivery(bid)
    };

    assert_eq!(
        messages.submit(Caller::Proved, to("N7LEM", "1_X", b"hi")).await.unwrap(),
        Accepted::Stored(message::Id(1))
    );
    let kept = messages.get_header(message::Id(1), Requester::Station).await.unwrap();
    assert_eq!((kept.created, kept.held()), (urf_mail::message::testing::NOW, false));
    assert_eq!(
        messages.submit(Caller::Proved, to("N7LEM", "2_X", b"spam")).await.unwrap(),
        Accepted::Held(message::Id(2))
    );
    assert!(matches!(
        messages.submit(Caller::Proved, to("BANNED", "3_X", b"hi")).await,
        Err(Rejection::Filtered)
    ));
    let known = messages.submit(Caller::Proved, to("N7LEM", "1_X", b"again")).await.unwrap_err();
    assert_eq!(known.to_string(), "duplicate BID: 1_X");
}

#[tokio::test]
async fn a_personal_message_composed_here_to_an_address_with_an_ssid_is_refused() {
    let Served { client, .. } = served_with(MailConfig::default());
    let to = |msg_type, to: &str, at: &str, bid: &str| Delivery {
        msg_type,
        dst: urf_mail::message::testing::station(to, at),
        ..delivery(bid)
    };
    let personal = message::Type::Personal;
    for (addressee, at) in [("K1ABC-7", ""), ("K1ABC-7", "W1AW"), ("K1ABC-0", "")] {
        let refused =
            client.messages.submit(Caller::Proved, to(personal, addressee, at, "1_X")).await;
        assert_eq!(
            refused.unwrap_err().to_string(),
            format!("Mail goes to a callsign, and \"{addressee}\" has an SSID")
        );
    }
    assert_eq!(client.messages.message_count().await.unwrap(), 0);

    for (letter, id) in [
        (to(personal, "K1ABC", "", "2_X"), 1),
        (to(personal, "K1ABC", "W1AW-1", "3_X"), 2),
        (to(personal, "NET-CONTROL", "", "4_X"), 3),
        (to(message::Type::Bulletin, "WX-1", "", "5_X"), 4),
    ] {
        assert_eq!(
            client.messages.submit(Caller::Proved, letter).await.unwrap(),
            Accepted::Stored(message::Id(id))
        );
    }
}

#[tokio::test]
async fn a_message_composed_here_to_a_name_that_no_area_can_have_is_refused_with_the_reason() {
    let Served { client, .. } = served_with(MailConfig::default());
    for (kind, addressee) in [
        (message::Type::Personal, "SENT"),
        (message::Type::Personal, "W1AW/4"),
        (message::Type::Bulletin, "SENT"),
        (message::Type::Bulletin, "WX/NE"),
    ] {
        let dst = urf_mail::message::testing::station(addressee, "");
        let refused = client
            .messages
            .submit(Caller::Proved, Delivery { msg_type: kind, dst, ..delivery("1_X") })
            .await;
        assert_eq!(
            refused.unwrap_err().to_string(),
            format!("Mail cannot go to \"{addressee}\", because no area can have that name")
        );
    }
    assert_eq!(client.messages.message_count().await.unwrap(), 0);
}

#[tokio::test]
async fn a_message_from_a_partner_to_an_address_with_an_ssid_is_taken() {
    let Served { client, .. } = served_with(MailConfig::default());
    let dst = urf_mail::message::testing::station("K1ABC-7", "");
    let forwarded = Delivery { dst: dst.clone(), ..delivery("1_X") };
    let received = client.forward().receive_message(Caller::OverTheAir, forwarded).await.unwrap();
    let kept = client.messages.get_header(received, Requester::Station).await.unwrap();
    assert_eq!(kept.dst, dst);
}

#[tokio::test]
async fn a_message_submitted_is_queued_for_the_partner_that_takes_it() {
    let (served, _forward) = with_a_partner();
    let dst = urf_mail::message::testing::station("VK2DOT", "");
    let letter = Delivery { dst, ..delivery("1_X") };
    assert_eq!(
        served.client.messages.submit(Caller::Proved, letter).await.unwrap(),
        Accepted::Stored(message::Id(1))
    );
    assert_eq!(served.stores.messages.pending_for_remote(&id("W1AW-1")).unwrap(), [message::Id(1)]);
}

fn with_a_gateway_and_a_partner() -> Served {
    let partner = ForwardRemoteConfig {
        at_calls: vec!["*".parse().unwrap()],
        ..ForwardRemoteConfig::new(id("W1AW-1"))
    };
    let mail = MailConfig { forward_remotes: vec![partner], ..Default::default() };
    let gateway = Gateway { bbs: message::At::new("ampr.org") };
    let station = Station { mail, gateway: Some(gateway), ..station(&id("N7LEM")) };
    served_as(stores(), station)
}

#[tokio::test]
async fn mail_for_the_bbs_that_the_gateway_carries_waits_for_it_and_for_no_partner() {
    let Served { client, .. } = with_a_gateway_and_a_partner();
    let dst = urf_mail::message::testing::station("VK2DOT", "AMPR.ORG");
    client.messages.submit(Caller::Proved, Delivery { dst, ..delivery("1_X") }).await.unwrap();

    let waiting = client.messages.pending_for_remote(&internet_gateway()).await.unwrap();
    assert_eq!(waiting, [message::Id(1)]);
    assert_eq!(client.messages.pending_for_remote(&id("W1AW-1")).await.unwrap(), []);
}

#[tokio::test]
async fn mail_routed_before_the_station_had_the_gateway_goes_to_it_when_routed_again() {
    let Served { client, stores } = with_a_gateway_and_a_partner();
    let stored = |dst: message::Destination, partners: Vec<station::Id>| {
        let new = message::New { bid: None, dst, ..super::note("VK2DOT", "Lunch") };
        let id = stores.messages.create_message(new, "noon").unwrap();
        stores.messages.enqueue_and_mark_routed(id, partners, super::NOW).unwrap();
        id
    };
    let to_the_bbs = urf_mail::message::testing::station("VK2DOT", "AMPR.ORG");
    let to_the_bbs = stored(to_the_bbs, vec![id("W1AW-1")]);
    let email = message::Destination::Email("ann@example.org".parse().unwrap());
    let email = stored(email, vec![]);

    assert_eq!(client.forward().reroute().await.unwrap(), 2);

    let waiting = client.messages.pending_for_remote(&internet_gateway()).await.unwrap();
    assert_eq!(waiting, [to_the_bbs, email]);
    assert_eq!(client.messages.pending_for_remote(&id("W1AW-1")).await.unwrap(), []);
}

async fn with_a_user_at_the_gateways_bbs() -> Served {
    let users = userd::test_util::served().client;
    let home = wp::UpdateInfo { homebbs: message::At::new("AMPR.ORG"), ..Default::default() };
    let k1abc = "K1ABC".parse().unwrap();
    users.wp.update(&k1abc, wp::Type::User, &home, super::NOW).await.unwrap();
    let gateway = Some(Gateway { bbs: message::At::new("ampr.org") });
    served_as(stores(), Station { gateway, users, ..station(&id("N7LEM")) })
}

fn proposed_to(to: &str) -> Proposal {
    let header = proposal::Header {
        msg_type: message::Type::Personal,
        from: originator("KZ2X"),
        to: recipient(to),
        at_bbs: None,
        bid: message::Bid::new("1_KZ2X").unwrap(),
    };
    Proposal::Message(proposal::Message { format: proposal::Kind::Ascii, header, size: 4 })
}

#[tokio::test]
async fn a_proposal_to_a_user_whose_home_bbs_the_gateway_carries_is_refused_to_who_proved_nothing()
{
    let forward = with_a_user_at_the_gateways_bbs().await.client.forward();
    let proposals = || vec![proposed_to("K1ABC"), proposed_to("VK2DOT")];

    let unproved = forward.decide(Caller::Unproved, proposals()).await.unwrap();
    assert_eq!(unproved, [Decision::Filtered, Decision::Accept]);
    for believed in [Caller::OverTheAir, Caller::Proved] {
        let decided = forward.decide(believed, proposals()).await.unwrap();
        assert_eq!(decided, [Decision::Accept, Decision::Accept], "{believed:?}");
    }
}

const NOT_PROVED: &str =
    "You have not proved who you are, so you may not send mail to the Internet";

fn letter_to(to: &str, bid: &str) -> Delivery {
    Delivery { dst: urf_mail::message::testing::station(to, ""), ..delivery(bid) }
}

#[tokio::test]
async fn mail_to_a_user_whose_home_bbs_the_gateway_carries_is_not_taken_from_who_proved_nothing() {
    let Served { client, .. } = with_a_user_at_the_gateways_bbs().await;
    let forward = client.forward();
    let unproved = Caller::Unproved;

    let submitted = client.messages.submit(unproved, letter_to("K1ABC", "1_X")).await;
    assert_eq!(submitted.unwrap_err().to_string(), NOT_PROVED);
    let received = forward.receive_message(unproved, letter_to("K1ABC", "1_X")).await;
    assert_eq!(received.unwrap_err().to_string(), NOT_PROVED);
    let email = message::Destination::Email("ann@example.org".parse().unwrap());
    let received = forward.receive_message(unproved, Delivery { dst: email, ..delivery("1_X") });
    assert_eq!(received.await.unwrap_err().to_string(), NOT_PROVED);
    assert_eq!(client.messages.message_count().await.unwrap(), 0);

    let elsewhere = client.messages.submit(unproved, letter_to("VK2DOT", "2_X")).await;
    assert_eq!(elsewhere.unwrap(), Accepted::Stored(message::Id(1)));
}

#[tokio::test]
async fn mail_from_who_proved_nothing_stays_here_when_its_addressee_moves_to_the_gateways_bbs() {
    let users = userd::test_util::served().client;
    let white_pages = users.wp.clone();
    let gateway = Some(Gateway { bbs: message::At::new("ampr.org") });
    let Served { client, .. } =
        served_as(stores(), Station { gateway, users, ..station(&id("N7LEM")) });
    let forward = client.forward();
    let callers = [Caller::Unproved, Caller::Proved, Caller::OverTheAir];
    for (caller, bid) in callers.into_iter().zip(["1_X", "2_X", "3_X"]) {
        client.messages.submit(caller, letter_to("K1ABC", bid)).await.unwrap();
    }
    for (caller, bid) in callers.into_iter().zip(["4_X", "5_X", "6_X"]) {
        forward.receive_message(caller, letter_to("K1ABC", bid)).await.unwrap();
    }
    let home = wp::UpdateInfo { homebbs: message::At::new("AMPR.ORG"), ..Default::default() };
    let k1abc = "K1ABC".parse().unwrap();
    white_pages.update(&k1abc, wp::Type::User, &home, super::NOW).await.unwrap();

    for _ in 0..2 {
        assert_eq!(forward.reroute().await.unwrap(), 6);
        let waiting = client.messages.pending_for_remote(&internet_gateway()).await.unwrap();
        assert_eq!(waiting, [2, 3, 5, 6].map(message::Id));
    }
}

#[tokio::test]
async fn a_message_submitted_is_stored_with_the_home_bbs_of_its_addressee() {
    let Served { client, .. } = with_a_user_at_the_gateways_bbs().await;
    let submitted = client.messages.submit(Caller::Proved, letter_to("K1ABC", "1_X")).await;
    assert_eq!(submitted.unwrap(), Accepted::Stored(message::Id(1)));
    let kept = client.messages.get_header(message::Id(1), Requester::Station).await.unwrap();
    assert_eq!(kept.dst, urf_mail::message::testing::station("K1ABC", "AMPR.ORG"));
    let waiting = client.messages.pending_for_remote(&internet_gateway()).await.unwrap();
    assert_eq!(waiting, [message::Id(1)]);
}

#[tokio::test]
async fn whether_a_caller_may_send_is_answered_before_there_is_a_message() {
    let Served { client, .. } = with_a_user_at_the_gateways_bbs().await;
    let station = urf_mail::message::testing::station;
    let personal = message::Type::Personal;
    let address = async |caller, dst: message::Destination| {
        client.messages.address(caller, personal, &dst).await.unwrap()
    };

    let from = Some(userd_client::profile::Source::WhitePages);
    let home = Addressed { dst: station("K1ABC", "AMPR.ORG"), home: from };
    assert_eq!(address(Caller::Proved, station("K1ABC", "")).await, Ok(home));
    let as_written = Addressed { dst: station("K1ABC", "GB7XYZ"), home: None };
    assert_eq!(address(Caller::Unproved, as_written.dst.clone()).await, Ok(as_written));

    for (dst, why) in [
        (station("K1ABC", ""), NOT_PROVED),
        (station("VK2DOT", "AMPR.ORG"), NOT_PROVED),
        (station("K1ABC-7", ""), "Mail goes to a callsign, and \"K1ABC-7\" has an SSID"),
        (station("SENT", ""), "Mail cannot go to \"SENT\", because no area can have that name"),
    ] {
        assert_eq!(address(Caller::Unproved, dst).await.unwrap_err().to_string(), why);
    }
    assert_eq!(client.messages.message_count().await.unwrap(), 0);
}

#[test]
fn a_malformed_question_about_an_address_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw(socket());
    let mut messages = v1::messages_client::MessagesClient::new(channel);
    let whole = || v1::AddressRequest {
        caller: v1::Caller::Proved.into(),
        r#type: v1::MessageType::Personal.into(),
        dst: None,
    };
    for (malformed, why) in [
        (v1::AddressRequest { caller: 0, ..whole() }, "caller: is absent"),
        (v1::AddressRequest { r#type: 0, ..whole() }, "type: is absent"),
        (whole(), "dst: is absent"),
    ] {
        assert_eq!(refused(runtime.block_on(messages.address(Request::new(malformed)))), why);
    }
}

#[tokio::test]
async fn while_userd_does_not_answer_only_who_proved_nothing_waits_to_send_beside_a_gateway() {
    let gateway = Some(Gateway { bbs: message::At::new("ampr.org") });
    let Served { client, .. } = served_as(stores(), Station { gateway, ..station(&id("N7LEM")) });
    let forward = client.forward();
    let unproved = Caller::Unproved;

    let decided = forward.decide(unproved, vec![proposed_to("K1ABC")]).await.unwrap();
    assert_eq!(decided, [Decision::Defer]);
    let submitted = client.messages.submit(unproved, letter_to("K1ABC", "1_X")).await;
    assert_eq!(
        submitted.unwrap_err().to_string(),
        "The station cannot find out now where the addressee reads mail"
    );
    let decided = forward.decide(Caller::Proved, vec![proposed_to("K1ABC")]).await.unwrap();
    assert_eq!(decided, [Decision::Accept]);
    let submitted = client.messages.submit(Caller::Proved, letter_to("K1ABC", "1_X")).await;
    assert_eq!(submitted.unwrap(), Accepted::Stored(message::Id(1)));
}

fn placed_at_ab8pa(call: &str, wp_type: wp::Type) -> wp::Record {
    let dated = Some(jiff::Timestamp::constant(1_699_992_000, 0));
    let at = message::At::new("AB8PA.MI.USA.NA");
    wp::Record {
        wp_type,
        changed: true,
        seen_count: 1,
        last_modified: dated,
        last_seen: dated,
        first_homebbs: at.clone(),
        second_homebbs: at,
        ..wp::Record::new(call.parse().unwrap())
    }
}

#[tokio::test]
async fn the_white_pages_learn_from_the_r_lines_of_a_message_a_user_submits() {
    let users = userd::test_util::served().client;
    let station = Station { users: users.clone(), ..station(&id("N7LEM")) };
    let Served { client, .. } = served_as(stores(), station);
    let body = "R:231114/2000Z 1@AB8PA.MI.USA.NA ubb\r\n\r\nWhat is this?\r\n";
    let question = Delivery { body: Bytes::from_static(body.as_bytes()), ..delivery("1_X") };

    let submitted = client.messages.submit(Caller::Proved, question).await.unwrap();

    assert_eq!(submitted, Accepted::Stored(message::Id(1)));
    let known = async |call: &str| {
        let call = call.parse::<station::Callsign>().unwrap();
        users.wp.lookup(&call).await.unwrap()
    };
    assert_eq!(known("VK2DOT").await, Some(placed_at_ab8pa("VK2DOT", wp::Type::Guessed)));
    assert_eq!(known("AB8PA").await, Some(placed_at_ab8pa("AB8PA", wp::Type::Inferred)));
}

#[tokio::test]
async fn the_white_pages_learn_from_a_users_message_that_a_filter_held_once_it_is_released() {
    let users = userd::test_util::served().client;
    let filters = MailFilterConfig { bad_words: vec!["spam".into()], ..Default::default() };
    let mail = MailConfig { filters, ..Default::default() };
    let station = Station { mail, users: users.clone(), ..station(&id("N7LEM")) };
    let Served { client, .. } = served_as(stores(), station);
    let body = "R:231114/2000Z 1@AB8PA.MI.USA.NA ubb\r\n\r\nspam\r\n";
    let offer = Delivery { body: Bytes::from_static(body.as_bytes()), ..delivery("1_X") };

    let submitted = client.messages.submit(Caller::Proved, offer).await.unwrap();

    assert_eq!(submitted, Accepted::Held(message::Id(1)));
    let known = async |call: &str| {
        let call = call.parse::<station::Callsign>().unwrap();
        users.wp.lookup(&call).await.unwrap()
    };
    assert_eq!((known("VK2DOT").await, known("AB8PA").await), (None, None));
    client.messages.unhold_message(message::Id(1), Requester::Station).await.unwrap();
    assert_eq!(known("VK2DOT").await, Some(placed_at_ab8pa("VK2DOT", wp::Type::Guessed)));
    assert_eq!(known("AB8PA").await, Some(placed_at_ab8pa("AB8PA", wp::Type::Inferred)));
}

#[tokio::test]
async fn a_message_a_user_submits_is_held_when_its_r_lines_name_this_station_twice() {
    let users = userd::test_util::served().client;
    let station = Station { users: users.clone(), ..station(&id("N7LEM")) };
    let Served { client, .. } = served_as(stores(), station);
    let body = "R:231114/2200Z 3@N7LEM.CT.USA.NA ubb\r\n\
                R:231114/2100Z 2@N7LEM.CT.USA.NA ubb\r\n\
                R:231114/2000Z 1@AB8PA.MI.USA.NA ubb\r\n\r\nWhat are these?\r\n";
    let question = Delivery { body: Bytes::from_static(body.as_bytes()), ..delivery("1_X") };

    let submitted = client.messages.submit(Caller::Proved, question).await.unwrap();

    assert_eq!(submitted, Accepted::Held(message::Id(1)));
    let notice = client.messages.read_body(message::Id(2), Requester::Station).await.unwrap();
    assert_eq!(notice, "Held message /N7LEM/1: it may be looping\nFrom VK2DOT to N7LEM: Hello\n");
    for call in ["VK2DOT", "AB8PA"] {
        let call = call.parse::<station::Callsign>().unwrap();
        assert_eq!(users.wp.lookup(&call).await.unwrap(), None);
    }
}

#[test]
fn a_malformed_message_to_submit_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw(socket());
    let mut messages = v1::messages_client::MessagesClient::new(channel);
    let nobodys = v1::SubmitRequest::default();
    let nobodys = runtime.block_on(messages.submit(Request::new(nobodys)));
    assert_eq!(refused(nobodys), "caller: is absent");
    let absent = v1::SubmitRequest { delivery: None, caller: v1::Caller::Proved.into() };
    let absent = runtime.block_on(messages.submit(Request::new(absent)));
    assert_eq!(refused(absent), "delivery: is absent");
    let whole = || codec::delivery(delivery("1_VK2DOT"));
    let nobody =
        v1::Destination { destination: Some(v1::destination::Destination::Email("nobody".into())) };
    let two_lines = v1::Destination {
        destination: Some(v1::destination::Destination::Station(v1::StationDestination {
            to: "ALL\rK 1".into(),
            at: Vec::new(),
        })),
    };
    let cases = [
        (
            v1::Delivery { from: "KZ2X\rK 1".into(), ..whole() },
            r#"delivery.from: "KZ2X\rK 1" is not a sender"#,
        ),
        (
            v1::Delivery { dst: Some(two_lines), ..whole() },
            r#"delivery.dst.station.to: "ALL\rK 1" is not an addressee"#,
        ),
        (v1::Delivery { r#type: 0, ..whole() }, "delivery.type: is absent"),
        (v1::Delivery { r#type: 9, ..whole() }, "delivery.type: is absent"),
        (v1::Delivery { dst: None, ..whole() }, "delivery.dst: is absent"),
        (
            v1::Delivery { dst: Some(nobody), ..whole() },
            "delivery.dst.email: \"nobody\" is not an Internet address",
        ),
        (
            v1::Delivery { bid: Some("much too long a BID".into()), ..whole() },
            "delivery.bid: \"much too long a BID\" is not a BID",
        ),
    ];
    for (malformed, why) in cases {
        let request =
            v1::SubmitRequest { delivery: Some(malformed), caller: v1::Caller::Proved.into() };
        assert_eq!(refused(runtime.block_on(messages.submit(Request::new(request)))), why);
    }
}

#[test]
fn a_malformed_request_about_forwarding_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw(socket());
    let mut forward = v1::forward_client::ForwardClient::new(channel);
    let partner = || "?".to_owned();
    let not_a_partner = "partner: \"?\" is not an address";

    let nobodys = v1::ReceiveRequest::default();
    let nobodys = runtime.block_on(forward.receive(Request::new(nobodys)));
    assert_eq!(refused(nobodys), "caller: is absent");
    let absent = v1::ReceiveRequest { delivery: None, caller: v1::Caller::OverTheAir.into() };
    let absent = runtime.block_on(forward.receive(Request::new(absent)));
    assert_eq!(refused(absent), "delivery: is absent");
    let absent = v1::ReceiveFromInternetRequest::default();
    let absent = runtime.block_on(forward.receive_from_internet(Request::new(absent)));
    assert_eq!(refused(absent), "delivery: is absent");
    let proposals = vec![v1::Proposal { proposal: None }];
    let nobodys = v1::DecideRequest { proposals: Vec::new(), caller: 0 };
    let decided = runtime.block_on(forward.decide(Request::new(nobodys)));
    assert_eq!(refused(decided), "caller: is absent");
    let empty = v1::DecideRequest { proposals, caller: v1::Caller::Proved.into() };
    let decided = runtime.block_on(forward.decide(Request::new(empty)));
    assert_eq!(refused(decided), "proposals[0].proposal: is absent");
    let found = v1::GetPartnerRequest { partner: partner() };
    assert_eq!(refused(runtime.block_on(forward.get_partner(Request::new(found)))), not_a_partner);
    let offered = v1::GetOfferRequest { partner: partner() };
    assert_eq!(refused(runtime.block_on(forward.get_offer(Request::new(offered)))), not_a_partner);
    let listed = v1::ListOutgoingRequest { partner: partner() };
    let listed = runtime.block_on(forward.list_outgoing(Request::new(listed)));
    assert_eq!(refused(listed.map(|_| ())), not_a_partner);
    let sent = v1::ConfirmSentRequest { id: 1, partner: partner() };
    assert_eq!(refused(runtime.block_on(forward.confirm_sent(Request::new(sent)))), not_a_partner);
    let reached = v1::NoteReachedRequest { partner: partner() };
    let reached = runtime.block_on(forward.note_reached(Request::new(reached)));
    assert_eq!(refused(reached), not_a_partner);
    let queued = v1::QueueForRequest { partner: partner(), ids: vec![1] };
    assert_eq!(refused(runtime.block_on(forward.queue_for(Request::new(queued)))), not_a_partner);
    let called = v1::ForwardNowRequest { partner: partner() };
    assert_eq!(refused(runtime.block_on(forward.forward_now(Request::new(called)))), not_a_partner);
    let run = v1::RunQueueRequest { partner: partner() };
    assert_eq!(refused(runtime.block_on(forward.run_queue(Request::new(run)))), not_a_partner);

    let ended = |outcome| v1::EndSessionRequest { partner: "W1AW".into(), ids: vec![1], outcome };
    let unfinished = runtime.block_on(forward.end_session(Request::new(ended(None))));
    assert_eq!(refused(unfinished), "outcome: is absent");
    let failed = v1::end_session_request::Outcome::Failed(v1::FailedOutcome::default());
    let untimed = runtime.block_on(forward.end_session(Request::new(ended(Some(failed)))));
    assert!(refused(untimed).ends_with("round_trip: is absent"));
}

#[tokio::test]
async fn a_message_that_needs_userd_to_be_routed_fails_naming_it_when_it_does_not_answer() {
    let Served { client, stores } = served();
    stores.messages.create_message(super::note("VK2DOT", "Lunch"), "noon").unwrap();
    let error = client.forward().route_pending().await.unwrap_err().to_string();
    assert!(error.starts_with("messagesd: userd: "), "{error}");
}

#[tokio::test]
async fn once_told_to_start_no_new_forward_no_partner_is_called_and_a_session_goes_on() {
    let (served, forward) = with_a_partner();
    let sent = message::New { bid: None, ..super::note("VK2DOT", "Lunch") };
    let sent = served.stores.messages.create_message(sent, "noon").unwrap();
    assert_eq!(forward.route_pending().await.unwrap(), 1);

    forward.stop_forwarding().await.unwrap();

    forward.run_queue(&id("W1AW")).await.unwrap();
    assert_eq!(
        forward.forward_now(&id("W1AW")).await.unwrap(),
        Called::Failed("the station is shutting down".to_owned())
    );

    let waiting = forward.tx_queue(&id("W1AW")).await.unwrap();
    assert_eq!(waiting.iter().map(|entry| entry.msg_id).collect::<Vec<_>>(), [sent]);
    forward.confirm_sent(sent, id("W1AW")).await.unwrap();
    assert_eq!(forward.tx_queue(&id("W1AW")).await.unwrap(), []);
}

#[tokio::test]
async fn a_user_is_told_of_a_message_as_soon_as_another_submits_it() {
    let sessions = userd::test_util::sessions();
    let opening = Opening {
        number: None,
        caller: id("KZ2X"),
        protocol: Protocol::Telnet,
        service: "bbs".to_owned(),
        pid: None,
        since: super::NOW,
        remote: None,
        port: None,
        terminal: Terminal::Holder,
    };
    let mut kz2x = sessions.open(&opening).await.unwrap();
    let users = userd::test_util::served().client;
    let Served { client, .. } =
        served_as(stores(), Station { users, sessions, ..station(&id("N7LEM")) });
    let dst = urf_mail::message::testing::station("KZ2X", "");

    client.messages.submit(Caller::Proved, Delivery { dst, ..delivery("1_VK2DOT") }).await.unwrap();

    let told = tokio::time::timeout(WITHIN, kz2x.told.next()).await.expect("KZ2X is told");
    assert_eq!(told.unwrap(), Some("\n*** N7LEM: new message from VK2DOT: Hello\n".into()));
}

#[tokio::test]
async fn the_white_pages_learn_from_a_message_that_a_filter_holds_when_it_is_released() {
    let users = userd::test_util::served().client;
    let filters = MailFilterConfig { bad_words: vec!["spam".into()], ..Default::default() };
    let mail = MailConfig { filters, ..Default::default() };
    let station = Station { mail, users: users.clone(), ..station(&id("N7LEM")) };
    let Served { client, .. } = served_as(stores(), station);
    let body = "R:231114/2200Z 1@AB8PA.MI.USA.NA ubbnode0.1.0\r\n\r\nspam\r\n";
    let offer = Delivery { body: Bytes::from_static(body.as_bytes()), ..delivery("1_AB8PA") };
    let known = async |call: &str| {
        let call = call.parse::<station::Callsign>().unwrap();
        let record = users.wp.lookup(&call).await.unwrap();
        record.map(|record| (record.first_homebbs, record.last_seen, record.seen_count))
    };

    let held = client.forward().receive_message(Caller::OverTheAir, offer).await.unwrap();
    assert_eq!((known("VK2DOT").await, known("AB8PA").await), (None, None));

    client.messages.unhold_message(held, Requester::Station).await.unwrap();
    let at = message::At::new("AB8PA.MI.USA.NA");
    let dated = Some(jiff::Timestamp::constant(1_699_999_200, 0));
    let learned = Some((at, dated, 1));
    assert_eq!((known("VK2DOT").await, known("AB8PA").await), (learned.clone(), learned.clone()));

    client.messages.unhold_message(held, Requester::Station).await.unwrap();
    assert_eq!(known("VK2DOT").await, learned, "it was not held");
}

fn messagesd_asking(userd: PathBuf, stores: Stores) -> UnixStream {
    serving::over_a_pair("messagesd", move || {
        let users = userd_client::Client::at_within(&Address::Unix(userd), WITHIN);
        crate::router(stores, Station { users, ..station(&id("N7LEM")) }).unwrap()
    })
}

#[derive(Default)]
struct SlowToStop {
    told: Arc<Notify>,
    ended: Arc<Notify>,
}

#[tonic::async_trait]
impl Program for SlowToStop {
    async fn start(
        &self,
        _: &station::Id,
        stopping: CancellationToken,
    ) -> std::io::Result<BoxFuture<'static, ()>> {
        let (told, ended) = (self.told.clone(), self.ended.clone());
        let running = async move {
            stopping.cancelled().await;
            told.notify_one();
            ended.notified().await;
        };
        Ok(running.boxed())
    }
}

#[tokio::test]
async fn quiescing_takes_what_a_program_still_has_to_say_until_the_program_has_ended() {
    let program = Arc::new(SlowToStop::default());
    let w1aw = id("W1AW");
    let mail = MailConfig {
        forward_remotes: vec![ForwardRemoteConfig::new(w1aw)],
        ..MailConfig::default()
    };
    let station = Station { mail, program: program.clone(), ..station(&id("N7LEM")) };
    let Served { client, stores } = served_as(stores(), station);
    let forward = client.forward();
    let sent = stores.messages.create_message(super::note("VK2DOT", "Lunch"), "noon").unwrap();
    stores.messages.enqueue_for_remotes(sent, vec![w1aw], super::NOW).unwrap();
    assert_eq!(forward.forward_now(&w1aw).await.unwrap(), Called::Started);

    let quiescing = tokio::spawn({
        let client = client.clone();
        async move { client.quiesce().await }
    });
    tokio::time::timeout(WITHIN, program.told.notified()).await.expect("the program is told");
    forward.confirm_sent(sent, w1aw).await.unwrap();
    let delivered = Outcome::Delivered { rtt: Duration::from_secs(2), bytes: 4 };
    forward.session_ended(&w1aw, vec![sent], delivered).await.unwrap();
    assert!(!quiescing.is_finished(), "the program still runs");

    program.ended.notify_one();
    let quiesced = tokio::time::timeout(WITHIN, quiescing).await.expect("the program has ended");
    quiesced.unwrap().unwrap();
    assert_eq!(stores.messages.pending_for_remote(&w1aw).unwrap(), []);
    let late = forward.confirm_sent(sent, w1aw).await.unwrap_err();
    assert_eq!(late.to_string(), STOPPING);
}

#[tokio::test]
async fn quiescing_waits_for_the_request_in_progress_and_takes_no_more_once_it_has_answered() {
    let dir = tempfile::tempdir().unwrap();
    let userd = UnixListener::bind(dir.path().join("userd")).unwrap();
    let stores = stores();
    let socket = messagesd_asking(dir.path().join("userd"), stores.clone());
    let client = Client::over(socket).unwrap();
    let forward = client.forward();
    let receiving = tokio::spawn({
        let forward = forward.clone();
        async move { forward.receive_message(Caller::OverTheAir, delivery("1_VK2DOT")).await }
    });
    let asking = tokio::time::timeout(WITHIN, userd.accept()).await.expect("userd is asked");
    let quiescing = tokio::spawn({
        let client = client.clone();
        async move { client.quiesce().await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!quiescing.is_finished(), "the message is not answered yet");

    drop((userd, asking));
    assert_eq!(receiving.await.unwrap().unwrap(), message::Id(1));
    let quiesced = tokio::time::timeout(WITHIN, quiescing).await.expect("it has nothing to do");
    quiesced.unwrap().unwrap();
    let late = forward.receive_message(Caller::OverTheAir, delivery("2_VK2DOT")).await.unwrap_err();
    assert_eq!(late.to_string(), STOPPING);
    let created = client.messages.next_id().await.unwrap_err();
    assert_eq!(created.to_string(), STOPPING);
    assert_eq!(stores.messages.message_count().unwrap(), 1, "the late message is not stored");
    client.quiesce().await.unwrap();
}

#[tokio::test]
async fn quiescing_waits_for_a_request_whose_caller_has_stopped_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let userd = UnixListener::bind(dir.path().join("userd")).unwrap();
    let stores = stores();
    let socket = messagesd_asking(dir.path().join("userd"), stores.clone());
    socket.set_nonblocking(true).unwrap();
    let channel = urf::dial::over(tokio::net::UnixStream::from_std(socket).unwrap());
    let mut forward = v1::forward_client::ForwardClient::new(channel.clone());
    let mut control = v1::control_client::ControlClient::new(channel);
    let request = v1::ReceiveRequest {
        delivery: Some(codec::delivery(delivery("1_VK2DOT"))),
        caller: v1::Caller::OverTheAir.into(),
    };
    let asked = tokio::spawn(async move { forward.receive(request).await });
    let asking = tokio::time::timeout(WITHIN, userd.accept()).await.expect("userd is asked");
    asked.abort();
    let quiescing = tokio::spawn(async move { control.quiesce(v1::QuiesceRequest {}).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!quiescing.is_finished(), "the message is not answered yet");
    drop((userd, asking));
    let quiesced = tokio::time::timeout(WITHIN, quiescing).await.expect("it has nothing to do");
    quiesced.unwrap().unwrap();
    assert_eq!(stores.messages.message_count().unwrap(), 1);
}
