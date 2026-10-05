// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn until_returns_what_the_attempt_gives_once_it_gives_it() {
    let mut attempts = 0;
    let got = until(
        Duration::from_secs(1),
        |_| "not yet".to_owned(),
        || {
            attempts += 1;
            if attempts < 3 {
                Err(std::io::Error::other("refused"))
            } else {
                Ok(attempts)
            }
        },
    );
    assert_eq!(got, 3);
}

#[test]
#[should_panic(expected = "the thing is not up after 60ms: refused")]
fn until_gives_up_with_the_refusal_named() {
    until(
        Duration::from_millis(60),
        |e| format!("the thing is not up after 60ms: {e}"),
        || Err::<(), _>(std::io::Error::other("refused")),
    );
}
#[test]
fn tried_gives_the_first_success_or_the_last_refusal() {
    let mut asked = 0;
    let got = tried(Duration::from_secs(1), || {
        asked += 1;
        if asked == 3 { Ok(asked) } else { Err(asked) }
    });
    assert_eq!(got, Ok(3));
    let mut asked = 0;
    let got = tried(Duration::from_millis(120), || {
        asked += 1;
        Err::<(), _>(asked)
    });
    assert_eq!(got, Err(asked));
    assert!(asked >= 2, "asked {asked} times in 120ms");
}

#[tokio::test]
async fn tried_async_gives_the_first_success_or_the_last_refusal() {
    let mut asked = 0;
    let got = tried_async(Duration::from_secs(1), async || {
        asked += 1;
        if asked == 3 { Ok(asked) } else { Err(asked) }
    })
    .await;
    assert_eq!(got, Ok(3));
    let got = tried_async(Duration::from_millis(120), async || {
        Err::<(), _>("still no")
    })
    .await;
    assert_eq!(got, Err("still no"));
}

#[test]
fn polled_gives_what_arrives_within_the_time_and_nothing_after_it() {
    let mut asked = 0;
    let got = polled(Duration::from_secs(1), || {
        asked += 1;
        (asked == 4).then_some("here")
    });
    assert_eq!(got, Some("here"));
    assert_eq!(polled(Duration::from_millis(20), || None::<()>), None);
}

/// The message a panic in `f` was raised with.
fn panic_message(f: impl FnOnce() + std::panic::UnwindSafe) -> String {
    let payload = std::panic::catch_unwind(f).expect_err("it panics");
    payload
        .downcast_ref::<String>()
        .cloned()
        .expect("a formatted message")
}

#[test]
fn waiting_on_a_port_nothing_answers_names_it() {
    let [port] = crate::free_ports::<1>();
    assert_eq!(
        panic_message(|| wait_for_port("the modem", port, Duration::from_millis(60))),
        format!(
            "the modem is not listening on port {port} after 60ms: Connection refused (os error 111)"
        )
    );
    assert_eq!(
        panic_message(|| drop(connect(port, Duration::from_millis(60)))),
        format!("no listener on port {port} within 60ms: Connection refused (os error 111)")
    );
}

#[test]
fn waiting_on_a_socket_nothing_answers_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("modem.sock");
    assert_eq!(
        panic_message(|| wait_for_socket("the modem", &socket, Duration::from_millis(60))),
        format!(
            "the modem is not listening at {} after 60ms: No such file or directory (os error 2)",
            socket.display()
        )
    );
}
