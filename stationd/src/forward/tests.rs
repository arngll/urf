// SPDX-License-Identifier: ISC

use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use rand::SeedableRng;
use tokio::time::Duration;
use tokio_util::sync::CancellationToken;

use messagesd::store::Stores;
use messagesd::test_util::{Served, served, served_as, stores};
use messagesd_client::forward::{Called, Handle};
use urf::netrom::routing::{Destination, Quality, Tables, Word};
use urf::station;
use urf::time::Clock;
use urf::transport::{self, Endpoint};
use urf_config::{ForwardRemoteConfig, MailConfig};
use urf_mail::message;
use urf_mail::message::testing::new_message;

use super::calls;
use super::in_process::InProcess;
use super::schedule;

const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

type Calls = tokio::sync::mpsc::Receiver<(Endpoint, urf::circuit::Circuit)>;

fn answered_task_for(partner: ForwardRemoteConfig) -> (Handle, Calls, CancellationToken) {
    let partners = vec![partner];
    let mail = MailConfig { forward_remotes: partners.clone(), ..Default::default() };
    let station = messagesd::Station {
        mail: Some(mail),
        clock: Clock::fixed(NOW),
        ..messagesd::test_util::station(&id("N7LEM"))
    };
    let messagesd = served_as(stores(), station).client;
    let forward = messagesd.forward(&partners);
    let (calls_tx, calls) = tokio::sync::mpsc::channel(4);
    let cancel = CancellationToken::new();
    let packet = Arc::new(urf::packetd::testing::Double::answering(calls_tx).protocol());
    let program = InProcess {
        station: id("N7LEM"),
        partners: partners.clone(),
        packet: packet.clone(),
        messages: forward.clone(),
        clock: Clock::fixed(NOW),
        rng: Mutex::new(SeedableRng::seed_from_u64(0)),
    };
    calls::spawn(
        calls::Setup {
            forward: forward.clone(),
            partners: partners.iter().map(|partner| partner.id).collect(),
            program: Arc::new(program),
        },
        cancel.clone(),
        cancel.clone(),
    );
    schedule::spawn(
        schedule::Setup {
            forward: forward.clone(),
            hadr: messagesd.hadr,
            partners,
            maint_interval: None,
            packet,
            clock: Clock::fixed(NOW),
        },
        &cancel,
    );
    (forward, calls, cancel)
}

async fn calls_on_the_first_tick(
    reverse: Option<urf_config::ReverseForwarding>,
) -> Option<Endpoint> {
    let (_forward, mut calls, cancel) = answered_task_for(ForwardRemoteConfig {
        fwd_interval: Some(Duration::from_secs(60)),
        reverse,
        ..ForwardRemoteConfig::new(id("W1AW"))
    });
    let call = tokio::time::timeout(Duration::from_secs(90), calls.recv()).await;
    cancel.cancel();
    call.ok().flatten().map(|(endpoint, _far)| endpoint)
}

async fn first_call(forward: &Handle, partner: &station::Id) -> Called {
    let called = async {
        loop {
            match forward.forward_now(partner).await.unwrap() {
                Called::Failed => tokio::time::sleep(Duration::from_millis(20)).await,
                called => return called,
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), called).await.expect("calls are placed")
}

#[tokio::test]
async fn a_partner_is_called_at_once_when_the_sysop_says_so_and_only_once() {
    let w1aw = id("W1AW");
    let (forward, mut calls, cancel) = answered_task_for(ForwardRemoteConfig {
        fwd_interval: None,
        ..ForwardRemoteConfig::new(w1aw)
    });
    assert_eq!(first_call(&forward, &w1aw).await, Called::Started);
    let (endpoint, _far) =
        tokio::time::timeout(Duration::from_secs(10), calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        endpoint,
        Endpoint { called: transport::Called::Netrom { dst: w1aw }, src: id("N7LEM") }
    );
    assert_eq!(forward.forward_now(&w1aw).await.unwrap(), Called::AlreadyForwarding);
    assert_eq!(forward.forward_now(&id("K1ABC")).await.unwrap(), Called::NotAPartner);
    cancel.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_reverse_partner_is_called_with_nothing_to_send() {
    assert_eq!(
        calls_on_the_first_tick(Some(urf_config::ReverseForwarding { interval: None })).await,
        Some(Endpoint { called: transport::Called::Netrom { dst: id("W1AW") }, src: id("N7LEM") })
    );
}

#[tokio::test(start_paused = true)]
async fn a_partner_with_nothing_to_send_and_no_reverse_flag_is_not_called() {
    assert_eq!(calls_on_the_first_tick(None).await, None);
}

#[tokio::test(start_paused = true)]
async fn a_partners_hops_are_learned_from_the_route_table_once_a_session_has_ended() {
    let w1aw = id("W1AW");
    let tables = Tables {
        destinations: vec![Destination {
            station: w1aw,
            aliases: vec![],
            neighbor: w1aw,
            quality: Quality::MAX,
            word: Word::Inp3 { hops: 3, rtt: Duration::from_millis(400) },
            port: urf::port::Name::parse("vhf0").unwrap(),
        }],
        neighbors: Vec::new(),
    };
    let Served { client: messagesd, stores } = served();
    let new = new_message(message::Type::Personal, "N7LEM", "VK2DOT", "Hello", NOW);
    let sent = stores.messages.create_message(new, "hello").unwrap();
    let hadr = messagesd.hadr.clone();
    let forward = messagesd.forward(&[]);
    let cancel = CancellationToken::new();
    schedule::spawn(
        schedule::Setup {
            forward: forward.clone(),
            hadr: hadr.clone(),
            partners: vec![],
            maint_interval: None,
            packet: Arc::new(urf::packetd::testing::Double::routing(tables).protocol()),
            clock: Clock::fixed(NOW),
        },
        &cancel,
    );
    forward
        .session_ended(
            &w1aw,
            vec![sent],
            messagesd_client::fwd_history::Outcome::Delivered {
                rtt: Duration::from_millis(500),
                bytes: 10,
            },
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(61)).await;

    let hops = hadr
        .destinations()
        .await
        .unwrap()
        .into_iter()
        .find(|d| d.dst == "VK2DOT")
        .and_then(|d| d.partners.into_iter().find(|p| p.id == w1aw))
        .map(|p| p.hops);
    assert_eq!(hops, Some(3), "the hops to W1AW, as INP3 measured them");
    cancel.cancel();
}

fn housekeeping_reports(stores: &Stores) -> usize {
    let stored = stores.messages.all_headers().unwrap();
    stored.iter().filter(|header| header.subject.as_str() == "Housekeeping").count()
}

#[tokio::test(start_paused = true)]
async fn housekeeping_is_asked_for_once_an_interval() {
    let messagesd = served();
    let cancel = CancellationToken::new();
    schedule::spawn(
        schedule::Setup {
            forward: messagesd.client.forward(&[]),
            hadr: messagesd.client.hadr,
            partners: vec![],
            maint_interval: Some(Duration::from_secs(3600)),
            packet: Arc::new(urf::packetd::testing::Double::offering().protocol()),
            clock: Clock::fixed(NOW),
        },
        &cancel,
    );
    let started = tokio::time::Instant::now();
    let mut asked = Vec::new();
    for (run, interval) in [(1, 3600), (2, 7200)] {
        let just_before = Duration::from_secs(interval) - Duration::from_millis(1);
        tokio::time::sleep_until(started + just_before).await;
        assert_eq!(housekeeping_reports(&messagesd.stores), run - 1);
        while housekeeping_reports(&messagesd.stores) < run {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        asked.push(started.elapsed().as_secs());
    }
    assert_eq!(asked, [3600, 7200]);
    cancel.cancel();
}
