// SPDX-License-Identifier: ISC

use std::sync::Arc;

use jiff::Timestamp;
use rand::SeedableRng;
use tokio::time::Duration;
use tokio_util::sync::CancellationToken;

use messagesd::test_util::{served, stores};
use messagesd_client::forward::{Called, Handle};
use urf::config::{ForwardRemoteConfig, MailConfig};
use urf::transport::Endpoint;
use urf::types::netrom::routing::{Destination, Quality, Tables, Word};
use urf::types::time::Clock;
use urf::types::{message, station};

use super::{calls, schedule};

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
    let forward = messagesd::forward::spawn(messagesd::forward::Setup::of(station, stores()));
    let (calls_tx, calls) = tokio::sync::mpsc::channel(4);
    let cancel = CancellationToken::new();
    let packet = Arc::new(urf::test_util::Double::answering(calls_tx).protocol());
    calls::spawn(
        calls::Setup {
            forward: forward.clone(),
            partners: partners.clone(),
            packet: packet.clone(),
            my_id: id("N7LEM"),
            clock: Clock::fixed(NOW),
            rng: SeedableRng::seed_from_u64(0),
        },
        cancel.clone(),
    );
    schedule::spawn(
        schedule::Setup {
            forward: forward.clone(),
            hadr: served().client.hadr,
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
    reverse: Option<urf::config::ReverseForwarding>,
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

#[tokio::test]
async fn a_partner_is_called_at_once_when_the_sysop_says_so_and_only_once() {
    let w1aw = id("W1AW");
    let (forward, mut calls, cancel) = answered_task_for(ForwardRemoteConfig {
        fwd_interval: None,
        ..ForwardRemoteConfig::new(w1aw)
    });
    tokio::task::yield_now().await;

    assert_eq!(forward.forward_now(&w1aw).await.unwrap(), Called::Started);
    let (endpoint, _far) =
        tokio::time::timeout(Duration::from_secs(10), calls.recv()).await.unwrap().unwrap();
    assert_eq!(endpoint, Endpoint::Netrom { dst: w1aw, user: id("N7LEM") });
    assert_eq!(forward.forward_now(&w1aw).await.unwrap(), Called::AlreadyForwarding);
    assert_eq!(forward.forward_now(&id("K1ABC")).await.unwrap(), Called::NotAPartner);
    cancel.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_reverse_partner_is_called_with_nothing_to_send() {
    assert_eq!(
        calls_on_the_first_tick(Some(urf::config::ReverseForwarding { interval: None })).await,
        Some(Endpoint::Netrom { dst: id("W1AW"), user: id("N7LEM") })
    );
}

#[tokio::test(start_paused = true)]
async fn a_partner_with_nothing_to_send_and_no_reverse_flag_is_not_called() {
    assert_eq!(calls_on_the_first_tick(None).await, None);
}

#[tokio::test(start_paused = true)]
async fn whoever_places_calls_asks_again_after_messagesd_has_restarted() {
    let (commands, mut received) = tokio::sync::mpsc::channel(4);
    let cancel = CancellationToken::new();
    calls::spawn(
        calls::Setup {
            forward: Handle::new(commands),
            partners: vec![],
            packet: Arc::new(urf::test_util::Double::offering().protocol()),
            my_id: id("N7LEM"),
            clock: Clock::fixed(NOW),
            rng: SeedableRng::seed_from_u64(0),
        },
        cancel.clone(),
    );
    for _ in 0..2 {
        let asked = tokio::time::timeout(Duration::from_secs(60), received.recv()).await.unwrap();
        assert!(
            matches!(asked, Some(messagesd_client::forward::Command::PlaceCalls { .. })),
            "{asked:?}"
        );
    }
    cancel.cancel();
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
            port: urf::types::port::Name::parse("vhf0").unwrap(),
        }],
        neighbors: Vec::new(),
    };
    let station = messagesd::test_util::station(&id("N7LEM"));
    let served = served();
    let hadr = served.client.hadr;
    let forward = messagesd::forward::spawn(messagesd::forward::Setup::of(station, served.stores));
    let cancel = CancellationToken::new();
    schedule::spawn(
        schedule::Setup {
            forward: forward.clone(),
            hadr: hadr.clone(),
            partners: vec![],
            maint_interval: None,
            packet: Arc::new(urf::test_util::Double::routing(tables).protocol()),
            clock: Clock::fixed(NOW),
        },
        &cancel,
    );
    forward
        .session_ended(
            &w1aw,
            vec![message::At::new("VK2DOT").unwrap()],
            urf::types::fwd_history::Outcome::Delivered {
                rtt: Duration::from_millis(500),
                bytes: 10,
            },
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(61)).await;

    let hops = hadr
        .destinations()
        .unwrap()
        .into_iter()
        .find(|d| d.dst == "VK2DOT")
        .and_then(|d| d.partners.into_iter().find(|p| p.id == w1aw))
        .map(|p| p.hops);
    assert_eq!(hops, Some(3), "the hops to W1AW, as INP3 measured them");
    cancel.cancel();
}

#[tokio::test(start_paused = true)]
async fn housekeeping_is_asked_for_once_an_interval() {
    use messagesd_client::forward::{Command, HousekeepingResult};
    let (commands, mut received) = tokio::sync::mpsc::channel(4);
    let cancel = CancellationToken::new();
    schedule::spawn(
        schedule::Setup {
            forward: Handle::new(commands),
            hadr: served().client.hadr,
            partners: vec![],
            maint_interval: Some(Duration::from_secs(3600)),
            packet: Arc::new(urf::test_util::Double::offering().protocol()),
            clock: Clock::fixed(NOW),
        },
        &cancel,
    );
    let started = tokio::time::Instant::now();
    let mut asked = Vec::new();
    while asked.len() < 2 {
        match received.recv().await.unwrap() {
            Command::RunHousekeeping { reply } => {
                asked.push(started.elapsed().as_secs());
                let _ = reply.send(Ok(HousekeepingResult::default()));
            }
            Command::RoutePending { reply } => {
                let _ = reply.send(Ok(0));
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(asked, [3600, 7200]);
    cancel.cancel();
}
