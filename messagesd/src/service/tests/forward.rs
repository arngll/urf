// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use messages_api::v1;
use messagesd_client::Client;
use messagesd_client::delivery::Accepted;
use messagesd_client::forward::{Called, Command, Handle, Rejection};
use messagesd_client::fwd_history::Outcome;
use messagesd_client::message::Requester;
use messagesd_client::wire::forward as codec;
use tokio::sync::mpsc;
use tonic::Request;
use urf::mail::message;
use urf::station;
use urf::stationd::testing::serving::{self, Raw, raw, refused};
use urf::time::Clock;
use urf_config::{ForwardRemoteConfig, MailConfig, MailFilterConfig};
use urf_forward::fbb::proposal::{Disposition, Proposal};
use urf_forward::session::TxEntry;
use urf_mail::Delivery;

use crate::service::Taking;
use crate::test_util::{Served, served, served_with, socket, stores};

const WITHIN: Duration = Duration::from_secs(20);
const STOPPING: &str = "forward: messagesd: the station is shutting down";

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn delivery(bid: &str) -> Delivery {
    Delivery {
        msg_type: message::Type::Personal,
        from: "VK2DOT".into(),
        dst: message::Columns { to: "N7LEM".into(), at: "WW".into() }.into(),
        bid: message::Bid::new(bid),
        subject: "Hello".into(),
        body: Bytes::from_static(b"body"),
        attachments: Vec::new(),
    }
}

fn entry() -> TxEntry {
    let mut entry = urf_forward::test_util::tx_entry(7, "7_N7LEM", "WX", b"rain");
    entry.proposal.header.msg_type = message::Type::Bulletin;
    entry.proposal.header.at_bbs = message::At::new("WW");
    entry.subject = "Rain".into();
    entry
}

async fn schedule(mut commands: mpsc::Receiver<Command>, log: mpsc::UnboundedSender<String>) {
    let heard = &log;
    while let Some(command) = commands.recv().await {
        match command {
            Command::ReceiveMessage { delivery, reply } => {
                let _ =
                    heard.send(format!("receive {:?} {:?}", delivery.bid, delivery.dst.columns()));
                let answer = match delivery.bid.as_ref().map(message::Bid::as_str) {
                    Some("1_VK2DOT") => Ok(message::Id(3)),
                    _ => Err(Rejection::DuplicateBid(delivery.bid.clone().unwrap())),
                };
                let _ = reply.send(answer);
            }
            Command::Dispositions { proposals, reply } => {
                let _ = heard.send(format!("dispositions {}", proposals.len()));
                let _ = reply.send(Ok(vec![Disposition::Accept, Disposition::Restart(512)]));
            }
            Command::TxQueue { remote, reply } => {
                let _ = heard.send(format!("queue {remote}"));
                let _ = reply.send(Ok(vec![entry()]));
            }
            Command::SessionEnded { remote, destinations, outcome, reply } => {
                let _ = heard.send(format!("ended {remote} {destinations:?} {outcome:?}"));
                let _ = reply.send(Ok(()));
            }
            Command::ConfirmSent { msg_id, remote, reply } => {
                let _ = heard.send(format!("sent {msg_id} {remote}"));
                let _ = reply.send(Ok(()));
            }
            _ => {
                let _ = heard.send("other".into());
            }
        }
    }
}

fn messagesd_with(commands: mpsc::Sender<Command>) -> UnixStream {
    let stores = stores();
    let taking = Taking {
        store: stores.messages.clone(),
        rules: Arc::default(),
        clock: Clock::fixed(super::NOW),
        isp_gateway: false,
    };
    serving::over_a_pair("messagesd", || {
        crate::service::router(stores, taking, Handle::new(commands))
    })
}

fn client_of(commands: mpsc::Sender<Command>) -> Client {
    Client::over(messagesd_with(commands)).unwrap()
}

#[tokio::test]
async fn a_session_reaches_the_schedule_through_the_socket_of_messagesd() {
    let (commands, received) = mpsc::channel(4);
    let (log, mut logged) = mpsc::unbounded_channel();
    tokio::spawn(schedule(received, log));
    let client = client_of(commands);
    let forward = client.forward(&[]);

    assert_eq!(forward.receive_message(delivery("1_VK2DOT")).await.unwrap(), message::Id(3));
    let refused = forward.receive_message(delivery("2_VK2DOT")).await.unwrap_err();
    assert_eq!(refused.to_string(), "forward: duplicate BID: 2_VK2DOT");
    let proposals = vec![
        Proposal::Message(entry().proposal),
        Proposal::Encapsulated {
            bid: message::Bid::new("8_N7LEM").unwrap(),
            size: 9,
            compressed_size: 5,
        },
    ];
    assert_eq!(
        forward.dispositions(proposals).await.unwrap(),
        [Disposition::Accept, Disposition::Restart(512)]
    );
    assert_eq!(forward.tx_queue(&id("VK2DOT")).await.unwrap(), [entry()]);
    forward.confirm_sent(message::Id(7), id("VK2DOT")).await.unwrap();
    let outcome = Outcome::Delivered { rtt: std::time::Duration::from_secs(2), bytes: 4 };
    forward
        .session_ended(&id("VK2DOT"), vec![message::At::new("WW").unwrap()], outcome)
        .await
        .unwrap();
    let mut heard = Vec::new();
    while let Ok(line) = logged.try_recv() {
        heard.push(line);
    }
    assert_eq!(
        heard,
        [
            "receive Some(Bid(\"1_VK2DOT\")) Columns { to: \"N7LEM\", at: \"WW\" }",
            "receive Some(Bid(\"2_VK2DOT\")) Columns { to: \"N7LEM\", at: \"WW\" }",
            "dispositions 2",
            "queue VK2DOT",
            "sent 7 VK2DOT",
            "ended VK2DOT [At(\"WW\")] Delivered { rtt: 2s, bytes: 4 }",
        ]
    );
}

fn w1aw_1() -> ForwardRemoteConfig {
    ForwardRemoteConfig {
        to_calls: vec!["VK2DOT".into()],
        ..ForwardRemoteConfig::new(id("W1AW-1"))
    }
}

fn with_a_partner() -> (Served, Handle) {
    let partners = vec![w1aw_1()];
    let served =
        served_with(MailConfig { forward_remotes: partners.clone(), ..Default::default() });
    let forward = served.client.forward(&partners);
    (served, forward)
}

#[tokio::test]
async fn a_partner_is_listed_with_its_block_and_what_waits_whichever_ssid_it_calls_from() {
    let (served, forward) = with_a_partner();
    let sent = message::New { bid: None, ..super::note("VK2DOT", "Lunch") };
    let sent = served.stores.messages.create_message(sent, "noon").unwrap();
    assert_eq!(forward.route_pending().await.unwrap(), 1);

    let partner = forward.partner(&id("W1AW")).await.unwrap().expect("a partner");
    assert_eq!((&*partner.config, partner.queued), (&w1aw_1(), 1));
    assert_eq!(forward.partners().await.unwrap(), [(id("W1AW-1"), partner)]);
    assert_eq!(forward.partner(&id("K1ABC")).await.unwrap(), None);
    assert!(forward.is_partner(&id("W1AW")).await.unwrap());
    assert!(!forward.is_partner(&id("K1ABC")).await.unwrap());

    let waiting = forward.tx_queue(&id("W1AW")).await.unwrap();
    assert_eq!(waiting.iter().map(|entry| entry.msg_id).collect::<Vec<_>>(), [sent]);
    forward.confirm_sent(sent, id("W1AW")).await.unwrap();
    assert_eq!(forward.tx_queue(&id("W1AW")).await.unwrap(), []);
}

#[tokio::test]
async fn a_call_the_sysop_asks_for_is_placed_across_the_socket_and_its_outcome_returned() {
    let (served, forward) = with_a_partner();
    assert_eq!(forward.forward_now(&id("W1AW")).await.unwrap(), Called::Failed);

    let mut calls = forward.place_calls().await.unwrap();
    let w1aw = id("W1AW");
    for outcome in [Called::Started, Called::AlreadyForwarding, Called::Failed] {
        let placing = async {
            let call = calls.recv().await.unwrap();
            call.reply.send(Ok(outcome)).unwrap();
            call.remote
        };
        let (called, remote) = tokio::join!(forward.forward_now(&w1aw), placing);
        assert_eq!((called.unwrap(), remote), (outcome, id("W1AW-1")));
    }
    assert_eq!(forward.forward_now(&id("K1ABC")).await.unwrap(), Called::NotAPartner);
    drop(served);
}

#[tokio::test]
async fn a_message_submitted_is_kept_held_or_refused_by_the_rules_messagesd_was_given() {
    let filters = MailFilterConfig {
        rej_to: vec!["BANNED".into()],
        bad_words: vec!["spam".into()],
        ..Default::default()
    };
    let Served { client, .. } = served_with(MailConfig { filters, ..Default::default() });
    let messages = &client.messages;
    let to = |to: &str, bid: &str, body: &'static [u8]| Delivery {
        dst: urf::mail::message::testing::station(to, ""),
        body: Bytes::from_static(body),
        ..delivery(bid)
    };

    assert_eq!(
        messages.submit(to("N7LEM", "1_X", b"hi")).await.unwrap(),
        Accepted::Stored(message::Id(1))
    );
    let kept = messages.get_header(message::Id(1), Requester::Station).await.unwrap().unwrap();
    assert_eq!((kept.created, kept.held), (urf::mail::message::testing::NOW, false));
    assert_eq!(
        messages.submit(to("N7LEM", "2_X", b"spam")).await.unwrap(),
        Accepted::Held(message::Id(2))
    );
    assert!(matches!(messages.submit(to("BANNED", "3_X", b"hi")).await, Err(Rejection::Filtered)));
    let known = messages.submit(to("N7LEM", "1_X", b"again")).await.unwrap_err();
    assert_eq!(known.to_string(), "duplicate BID: 1_X");
}

#[test]
fn a_malformed_message_to_submit_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw(socket());
    let mut messages = v1::messages_client::MessagesClient::new(channel);
    let absent = runtime.block_on(messages.submit(Request::new(v1::SubmitRequest::default())));
    assert_eq!(refused(absent), "delivery: is absent");
    let blank = v1::SubmitRequest { delivery: Some(v1::Delivery::default()) };
    let blank = runtime.block_on(messages.submit(Request::new(blank)));
    assert_eq!(refused(blank), "delivery.type: is absent");
}

#[test]
fn a_malformed_request_about_forwarding_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw(socket());
    let mut forward = v1::forward_client::ForwardClient::new(channel);
    let partner = || "?".to_owned();
    let not_a_partner = "partner: \"?\" is not an address";

    let received = runtime.block_on(forward.receive(Request::new(v1::ReceiveRequest::default())));
    assert_eq!(refused(received), "delivery: is absent");
    let proposals = vec![v1::Proposal { proposal: None }];
    let decided = runtime.block_on(forward.decide(Request::new(v1::DecideRequest { proposals })));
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

    let ended = |outcome, destinations| v1::EndSessionRequest {
        partner: "W1AW".into(),
        destinations,
        outcome,
    };
    let unfinished = runtime.block_on(forward.end_session(Request::new(ended(None, vec![]))));
    assert_eq!(refused(unfinished), "outcome: is absent");
    let failed = v1::end_session_request::Outcome::Failed(v1::FailedOutcome::default());
    let untimed = runtime.block_on(forward.end_session(Request::new(ended(Some(failed), vec![]))));
    assert!(refused(untimed).ends_with("round_trip: is absent"));
}

#[tokio::test]
async fn a_message_that_needs_userd_to_be_routed_fails_naming_it_when_it_does_not_answer() {
    let Served { client, .. } = served();
    client.messages.create_message(super::note("VK2DOT", "Lunch"), "noon").await.unwrap();
    let error = client.forward(&[]).route_pending().await.unwrap_err().to_string();
    assert!(error.starts_with("forward: messagesd: userd: "), "{error}");
}

#[tokio::test]
async fn once_told_to_start_no_new_forward_no_partner_is_named_and_a_session_goes_on() {
    let (served, forward) = with_a_partner();
    let sent = message::New { bid: None, ..super::note("VK2DOT", "Lunch") };
    let sent = served.stores.messages.create_message(sent, "noon").unwrap();
    assert_eq!(forward.route_pending().await.unwrap(), 1);
    let mut calls = forward.place_calls().await.unwrap();

    forward.stop_forwarding().await.unwrap();

    forward.run_queue(&id("W1AW")).await.unwrap();
    assert_eq!(forward.forward_now(&id("W1AW")).await.unwrap(), Called::Failed);
    let named = tokio::time::timeout(WITHIN, calls.recv()).await.expect("the calls have ended");
    assert!(named.is_none(), "{named:?}");
    let mut again = forward.place_calls().await.unwrap();
    assert_eq!(forward.forward_now(&id("W1AW")).await.unwrap(), Called::Failed);
    let named = tokio::time::timeout(WITHIN, again.recv()).await.expect("there are none");
    assert!(named.is_none(), "{named:?}");

    let waiting = forward.tx_queue(&id("W1AW")).await.unwrap();
    assert_eq!(waiting.iter().map(|entry| entry.msg_id).collect::<Vec<_>>(), [sent]);
    forward.confirm_sent(sent, id("W1AW")).await.unwrap();
    assert_eq!(forward.tx_queue(&id("W1AW")).await.unwrap(), []);
}

#[tokio::test]
async fn quiescing_waits_for_the_request_in_progress_and_takes_no_more_once_it_has_answered() {
    let (commands, mut received) = mpsc::channel(4);
    let client = client_of(commands);
    let forward = client.forward(&[]);
    let receiving = tokio::spawn({
        let forward = forward.clone();
        async move { forward.receive_message(delivery("1_VK2DOT")).await }
    });
    let Some(Command::ReceiveMessage { reply, .. }) = received.recv().await else {
        panic!("not the message")
    };
    let quiescing = tokio::spawn({
        let client = client.clone();
        async move { client.quiesce().await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!quiescing.is_finished(), "the message is not stored yet");
    let late = tokio::spawn(async move { forward.offer(&id("W1AW")).await });

    reply.send(Ok(message::Id(3))).unwrap();
    assert_eq!(receiving.await.unwrap().unwrap(), message::Id(3));
    let quiesced = tokio::time::timeout(WITHIN, quiescing).await.expect("it has nothing to do");
    quiesced.unwrap().unwrap();
    assert_eq!(late.await.unwrap().unwrap_err().to_string(), STOPPING);
    let created = client.messages.next_id().await.unwrap_err();
    assert_eq!(created.to_string(), "messagesd: the station is shutting down");
    assert!(received.try_recv().is_err(), "nothing reached the schedule");
    client.quiesce().await.unwrap();
}

#[tokio::test]
async fn quiescing_waits_for_a_request_whose_caller_has_stopped_waiting() {
    let (commands, mut received) = mpsc::channel(4);
    let socket = messagesd_with(commands);
    socket.set_nonblocking(true).unwrap();
    let channel = urf::dial::over(tokio::net::UnixStream::from_std(socket).unwrap());
    let mut forward = v1::forward_client::ForwardClient::new(channel.clone());
    let mut control = v1::control_client::ControlClient::new(channel);
    let request = v1::ReceiveRequest { delivery: Some(codec::delivery(delivery("1_VK2DOT"))) };
    let asked = tokio::spawn(async move { forward.receive(request).await });
    let Some(Command::ReceiveMessage { reply, .. }) = received.recv().await else {
        panic!("not the message")
    };
    asked.abort();
    let quiescing = tokio::spawn(async move { control.quiesce(v1::QuiesceRequest {}).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!quiescing.is_finished(), "the message is not stored yet");
    reply.send(Ok(message::Id(3))).unwrap();
    let quiesced = tokio::time::timeout(WITHIN, quiescing).await.expect("it has nothing to do");
    quiesced.unwrap().unwrap();
}
