// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixListener;
use std::time::{Duration, Instant};

use messagesd::test_util::{listening, served};
use messagesd_client::Client;
use urf::dial::Address;
use urf::store::StoreError;
use urf::test_util::{NOW, new_message};
use urf::types::message;

const BOUND: Duration = Duration::from_secs(10);

fn note() -> message::New {
    new_message(message::Type::Personal, "KZ2X", "VK2DOT", "Lunch", NOW)
}

#[test]
fn a_call_when_nothing_is_at_the_socket_is_an_error_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::at(&Address::Unix(dir.path().join("messagesd"))).unwrap();
    let asked = Instant::now();
    let error = client.messages.message_count().unwrap_err();
    assert!(asked.elapsed() < BOUND, "{:?}", asked.elapsed());
    assert!(matches!(&error, StoreError::Messagesd(_)), "{error:?}");
    let error = client.hadr.destinations().unwrap_err();
    assert!(matches!(&error, StoreError::Messagesd(_)), "{error:?}");
}

#[test]
fn a_call_that_nothing_answers_is_an_error_when_its_time_is_up() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messagesd");
    let _silent = UnixListener::bind(&path).unwrap();
    let within = Duration::from_millis(200);
    let client = Client::at_within(&Address::Unix(path), within).unwrap();
    let asked = Instant::now();
    assert_eq!(
        client.messages.message_count().unwrap_err().to_string(),
        "messagesd: no reply within 200ms"
    );
    assert!((within..BOUND).contains(&asked.elapsed()), "{:?}", asked.elapsed());
}

#[tokio::test]
async fn forwarding_with_nothing_at_the_socket_or_nothing_answering_is_an_error_in_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messagesd");
    let within = Duration::from_millis(200);
    let client = Client::at_within(&Address::Unix(path.clone()), within).unwrap();
    let forward = client.forward(&[]);
    let asked = Instant::now();
    let error = forward.route_pending().await.unwrap_err().to_string();
    assert!(error.starts_with("forward: messagesd: "), "{error}");
    assert!(forward.place_calls().await.is_err());

    let _silent = UnixListener::bind(&path).unwrap();
    let client = Client::at_within(&Address::Unix(path), within).unwrap();
    let forward = client.forward(&[]);
    assert_eq!(
        forward.run_housekeeping().await.unwrap_err().to_string(),
        "forward: messagesd: no reply within 200ms"
    );
    assert!(asked.elapsed() < BOUND, "{:?}", asked.elapsed());
}

#[test]
fn the_calls_after_a_restart_reach_the_new_messagesd() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messagesd");
    let listener = UnixListener::bind(&path).unwrap();
    let client = Client::at(&Address::Unix(path)).unwrap();

    let first = listening(listener.try_clone().unwrap(), dir.path());
    let id = client.messages.create_message(note(), "noon").unwrap();
    drop(first);
    let _second = listening(listener, dir.path());

    let body = client.messages.read_body(id).or_else(|_| client.messages.read_body(id));
    assert_eq!(body.unwrap(), "noon");
}

#[test]
fn a_call_can_be_made_from_a_thread_of_any_runtime_or_of_none() {
    let client = served().client;
    client.messages.create_message(note(), "noon").unwrap();
    let count = |client: Client| async move { client.messages.message_count().unwrap() };
    let current = tokio::runtime::Builder::new_current_thread().build().unwrap();
    assert_eq!(current.block_on(count(client.clone())), 1);
    let many = tokio::runtime::Builder::new_multi_thread().worker_threads(1).build().unwrap();
    assert_eq!(many.block_on(many.spawn(count(client))).unwrap(), 1);
}

#[test]
fn a_call_from_a_runtime_worker_does_not_stop_the_other_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messagesd");
    let listener = UnixListener::bind(&path).unwrap();
    let client = Client::at(&Address::Unix(path)).unwrap();
    let at = dir.path().to_owned();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).build().unwrap();
    let call = runtime.spawn(async move {
        let serving = tokio::spawn(async move { listening(listener, &at) });
        (client.messages.message_count(), serving.await.is_ok())
    });
    let (count, served) = runtime.block_on(call).unwrap();
    assert_eq!((count.unwrap(), served), (0, true));
}
