// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixListener;
use std::path::Path;
use std::time::{Duration, Instant};

use messagesd::Station;
use messagesd::store::Stores;
use messagesd::test_util::{Served, listening, listening_as, served, served_with, station, stores};
use messagesd_client::forward::HousekeepingResult;
use messagesd_client::message::Requester;
use messagesd_client::{Client, Error};
use urf::calls;
use urf::dial::Address;
use urf::station::testing::id;
use urf::stationd::testing::serving::Listening;
use urf_config::{MailConfig, MailFilterConfig, WpConfig};
use urf_mail::Delivery;
use urf_mail::message;
use urf_mail::message::testing::{NOW, new_message, originator};

const BOUND: Duration = Duration::from_secs(10);

fn note() -> message::New {
    new_message(message::Type::Personal, "KZ2X", "VK2DOT", "Lunch", NOW)
}

#[tokio::test]
async fn a_call_when_nothing_is_at_the_socket_is_an_error_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::at(&Address::Unix(dir.path().join("messagesd")));
    let asked = Instant::now();
    let error = client.messages.message_count().await.unwrap_err();
    assert!(asked.elapsed() < BOUND, "{:?}", asked.elapsed());
    assert!(matches!(&error, Error::Call(calls::Error::Refused(_))), "{error:?}");
    assert_eq!(error.to_string(), "messagesd: No such file or directory (os error 2)");
    let error = client.hadr.destinations().await.unwrap_err();
    assert!(matches!(&error, Error::Call(calls::Error::Refused(_))), "{error:?}");
    assert_eq!(error.to_string(), "messagesd: No such file or directory (os error 2)");
}

#[tokio::test]
async fn a_call_that_nothing_answers_is_an_error_when_its_time_is_up() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messagesd");
    let _silent = UnixListener::bind(&path).unwrap();
    let within = Duration::from_millis(200);
    let client = Client::at_within(&Address::Unix(path), within);
    let asked = Instant::now();
    assert_eq!(
        client.messages.message_count().await.unwrap_err().to_string(),
        "messagesd: no reply within 200ms"
    );
    assert!((within..BOUND).contains(&asked.elapsed()), "{:?}", asked.elapsed());
}

#[tokio::test]
async fn forwarding_with_nothing_at_the_socket_or_nothing_answering_is_an_error_in_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messagesd");
    let within = Duration::from_millis(200);
    let client = Client::at_within(&Address::Unix(path.clone()), within);
    let forward = client.forward();
    let asked = Instant::now();
    let error = forward.route_pending().await.unwrap_err().to_string();
    assert!(error.starts_with("messagesd: "), "{error}");

    let _silent = UnixListener::bind(&path).unwrap();
    let client = Client::at_within(&Address::Unix(path), within);
    let forward = client.forward();
    assert_eq!(
        forward.route_pending().await.unwrap_err().to_string(),
        "messagesd: no reply within 200ms"
    );
    assert!(asked.elapsed() < BOUND, "{:?}", asked.elapsed());
}

#[tokio::test]
async fn a_message_kept_known_or_refused_by_the_filters_is_settled_and_a_failed_store_is_not() {
    let filters = MailFilterConfig {
        reject: urf_config::MailPatterns { to: vec!["BANNED".into()], ..Default::default() },
        ..Default::default()
    };
    let Served { client, stores } = served_with(MailConfig { filters, ..Default::default() });
    let forward = client.forward();
    let vk2dot = id("VK2DOT");
    let to = |to: &str| Delivery {
        msg_type: message::Type::Personal,
        from: originator("N7LEM"),
        dst: urf_mail::message::testing::station(to, ""),
        bid: message::Bid::new("BID456"),
        subject: "Hi".into(),
        body: bytes::Bytes::from_static(b"body"),
        attachments: Vec::new(),
    };

    for delivery in [to("VK2DOT"), to("VK2DOT"), to("BANNED")] {
        forward.store(urf_mail::Caller::OverTheAir, delivery, &vk2dot).await.unwrap();
        assert_eq!(stores.messages.all_headers().unwrap().len(), 1);
    }
    client.quiesce().await.unwrap();
    assert_eq!(
        forward
            .store(urf_mail::Caller::OverTheAir, to("VK2DOT"), &vk2dot)
            .await
            .unwrap_err()
            .to_string(),
        "messagesd: the station is shutting down"
    );
}

fn broadcasting_white_pages_of(userd: &Path, userd_within: Duration, at: &Path) -> Listening {
    let broadcast_to = vec!["WP@W1AW".parse().unwrap()];
    let station = Station {
        mail: MailConfig { wp: Some(WpConfig { broadcast_to }), ..MailConfig::default() },
        users: userd_client::Client::at_within(&Address::Unix(userd.into()), userd_within),
        ..station(&id("N7LEM"))
    };
    listening_as(UnixListener::bind(at).unwrap(), stores(), station)
}

#[tokio::test]
async fn housekeeping_is_waited_for_after_the_time_that_any_other_request_has() {
    let dir = tempfile::tempdir().unwrap();
    let (userd, messagesd) = (dir.path().join("userd"), dir.path().join("messagesd"));
    let _silent = UnixListener::bind(&userd).unwrap();
    let held_back = Duration::from_secs(1);
    let _serving = broadcasting_white_pages_of(&userd, held_back, &messagesd);
    let within = Duration::from_millis(200);
    let client = Client::at_within(&Address::Unix(messagesd), within);
    let asked = Instant::now();
    let result = client.forward().run_housekeeping().await.unwrap();
    assert!(asked.elapsed() >= held_back, "{:?}", asked.elapsed());
    assert_eq!(result, HousekeepingResult::default());
}

#[tokio::test]
async fn housekeeping_is_waited_for_no_longer_than_the_connection_to_messagesd_lasts() {
    let dir = tempfile::tempdir().unwrap();
    let (userd, messagesd) = (dir.path().join("userd"), dir.path().join("messagesd"));
    let silent = UnixListener::bind(&userd).unwrap();
    let serving = broadcasting_white_pages_of(&userd, BOUND * 6, &messagesd);
    let client = Client::at(&Address::Unix(messagesd));
    let forward = client.forward();
    let asked = tokio::spawn(async move { forward.run_housekeeping().await });
    let _under_way = tokio::task::spawn_blocking(move || silent.accept()).await.unwrap().unwrap();
    drop(serving);
    let answer = tokio::time::timeout(BOUND, asked).await.expect("the wait ends").unwrap();
    let error = answer.unwrap_err().to_string();
    assert!(error.starts_with("messagesd: "), "{error}");
}

#[tokio::test]
async fn the_calls_after_a_restart_reach_the_new_messagesd() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messagesd");
    let listener = UnixListener::bind(&path).unwrap();
    let client = Client::at(&Address::Unix(path));

    let stores = Stores::open(dir.path(), &id("N7LEM")).unwrap();
    let noted = stores.messages.create_message(note(), "noon").unwrap();
    let first = listening_as(listener.try_clone().unwrap(), stores, station(&id("N7LEM")));
    assert_eq!(client.messages.message_count().await.unwrap(), 1);
    drop(first);
    let _second = listening(listener, dir.path());

    let body = match client.messages.read_body(noted, Requester::Station).await {
        Err(_) => client.messages.read_body(noted, Requester::Station).await,
        read => read,
    };
    assert_eq!(body.unwrap(), "noon");
}

#[tokio::test]
async fn a_call_can_be_made_on_another_runtime_while_the_clients_own_runs() {
    let Served { client, stores } = served();
    stores.messages.create_message(note(), "noon").unwrap();
    let elsewhere = tokio::task::spawn_blocking(move || {
        let other = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        other.block_on(client.messages.message_count())
    });
    assert_eq!(elsewhere.await.unwrap().unwrap(), 1);
}

#[tokio::test]
async fn a_call_does_not_stop_the_other_tasks_of_its_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messagesd");
    let listener = UnixListener::bind(&path).unwrap();
    let client = Client::at(&Address::Unix(path));
    let at = dir.path().to_owned();
    let serving = tokio::spawn(async move { listening(listener, &at) });
    assert_eq!(client.messages.message_count().await.unwrap(), 0);
    assert!(serving.await.is_ok());
}
