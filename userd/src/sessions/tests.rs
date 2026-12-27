// SPDX-License-Identifier: ISC

use std::time::Duration;

use jiff::Timestamp;
use tonic::Code;
use user_api::v1;

use urf::station;
use urf::station::testing::who;
use urf::transport::{Address, Protocol};
use userd_client::sessions::{Error, Lines, Number, Opening, Placed, Sessions, Terminal};

const WITHIN: Duration = Duration::from_secs(20);

fn opening(caller: &str) -> Opening {
    Opening {
        number: None,
        caller: caller.parse::<station::Id>().unwrap(),
        protocol: Protocol::Telnet,
        service: "node".to_owned(),
        pid: None,
        since: Timestamp::constant(1_760_000_000, 0),
        remote: None,
        port: None,
        terminal: Terminal::Holder,
    }
}

fn refusal<T>(answer: Result<T, Error>) -> (Code, String) {
    match answer {
        Err(Error::Status(status)) => (status.code(), status.message().to_owned()),
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("not refused"),
    }
}

async fn callers(sessions: &Sessions) -> Vec<String> {
    let listed = sessions.list().await.unwrap();
    listed.into_iter().map(|session| session.caller.to_string()).collect()
}

async fn until_listed(sessions: &Sessions, expected: &[&str]) {
    let deadline = tokio::time::Instant::now() + WITHIN;
    loop {
        let listed = callers(sessions).await;
        if listed == expected {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "{listed:?}, not {expected:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_session_ends_when_its_stream_ends_without_a_hang_up() {
    let sessions = crate::test_util::sessions();
    let first = sessions.open(&opening("KZ2X-7")).await.unwrap();
    let _second = sessions.open(&opening("W1AW")).await.unwrap();
    assert_eq!(callers(&sessions).await, ["KZ2X-7", "W1AW"]);
    drop(first);
    until_listed(&sessions, &["W1AW"]).await;
}

#[tokio::test]
async fn the_sessions_opened_over_a_connection_end_with_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("userd.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let incoming = tokio_stream::wrappers::UnixListenerStream::new(listener);
    tokio::spawn(crate::test_util::router().serve_with_incoming(incoming));
    let address = urf::dial::Address::Unix(path);
    let watching = Sessions::at(&address);

    let caller = tokio::runtime::Runtime::new().unwrap();
    let theirs = address.clone();
    let opened = caller.spawn(async move { Sessions::at(&theirs).open(&opening("KZ2X")).await });
    let _opened = opened.await.unwrap().unwrap();
    assert_eq!(callers(&watching).await, ["KZ2X"]);
    caller.shutdown_background();
    until_listed(&watching, &[]).await;
}

#[tokio::test]
async fn a_hang_up_ends_the_session_and_its_stream() {
    let sessions = crate::test_util::sessions();
    let mut opened = sessions.open(&opening("KZ2X")).await.unwrap();
    opened.seat.hang_up().await.unwrap();
    assert_eq!(callers(&sessions).await, Vec::<String>::new());
    assert_eq!(opened.told.next().await.unwrap(), None);
    assert_eq!(
        refusal(opened.seat.hang_up().await),
        (Code::NotFound, "there is no session 1".to_owned())
    );
}

#[tokio::test]
async fn a_line_reaches_the_stream_of_the_session_it_is_told_to_and_no_other() {
    let sessions = crate::test_util::sessions();
    let mut dan = sessions.open(&opening("KZ2X")).await.unwrap();
    let mut hiram = sessions.open(&opening("W1AW")).await.unwrap();
    sessions.tell(hiram.seat.number(), "for W1AW\n").await.unwrap();
    sessions.tell(dan.seat.number(), "for KZ2X\n").await.unwrap();
    assert_eq!(hiram.told.next().await.unwrap().as_deref(), Some("for W1AW\n"));
    assert_eq!(dan.told.next().await.unwrap().as_deref(), Some("for KZ2X\n"));
    dan.seat.hang_up().await.unwrap();
    hiram.seat.hang_up().await.unwrap();
    assert_eq!(dan.told.next().await.unwrap(), None, "one line and no more");
    assert_eq!(hiram.told.next().await.unwrap(), None, "one line and no more");
}

#[tokio::test]
async fn a_session_that_has_gone_or_has_no_terminal_is_not_told_and_the_reason_is_given() {
    let sessions = crate::test_util::sessions();
    let gone = sessions.open(&opening("KZ2X")).await.unwrap();
    gone.seat.hang_up().await.unwrap();
    assert_eq!(
        refusal(sessions.tell(gone.seat.number(), "hello").await),
        (Code::NotFound, "there is no session 1".to_owned())
    );
    let mute = Opening { terminal: Terminal::Absent, ..opening("W1AW") };
    let mute = sessions.open(&mute).await.unwrap();
    assert_eq!(
        refusal(sessions.tell(mute.seat.number(), "hello").await),
        (Code::FailedPrecondition, "the session has no terminal".to_owned())
    );
}

#[tokio::test]
async fn a_session_that_forwards_mail_is_not_told_and_is_told_again_when_it_has_done() {
    let sessions = crate::test_util::sessions();
    let mut opened = sessions.open(&opening("KZ2X")).await.unwrap();
    let number = opened.seat.number();
    opened.seat.doing("FBB", Lines::Refused).await.unwrap();
    assert_eq!(
        refusal(sessions.tell(number, "hello").await),
        (
            Code::FailedPrecondition,
            "the session is forwarding mail or transferring a file".to_owned()
        )
    );
    assert_eq!(sessions.tell_user(&who("KZ2X"), "new mail\n").await.unwrap(), 0);
    opened.seat.doing("BBS", Lines::Shown).await.unwrap();
    sessions.tell(number, "\n*** hello\n").await.unwrap();
    assert_eq!(opened.told.next().await.unwrap().as_deref(), Some("\n*** hello\n"));
}

#[tokio::test]
async fn a_session_whose_program_has_the_terminal_is_heard_by_that_program_alone() {
    let sessions = crate::test_util::sessions();
    let opening = Opening { terminal: Terminal::Program, ..opening("KZ2X") };
    let mut opened = sessions.open(&opening).await.unwrap();
    let number = opened.seat.number();
    sessions.tell(number, "early\n").await.unwrap();
    let mut heard = sessions.seat(number).hear().await.unwrap();
    sessions.tell(number, "late\n").await.unwrap();
    assert_eq!(heard.next().await.unwrap().as_deref(), Some("early\n"));
    assert_eq!(heard.next().await.unwrap().as_deref(), Some("late\n"));
    opened.seat.hang_up().await.unwrap();
    assert_eq!(heard.next().await.unwrap(), None);
    assert_eq!(opened.told.next().await.unwrap(), None);
}

#[tokio::test]
async fn a_session_whose_holder_has_the_terminal_is_not_heard_by_its_program() {
    let sessions = crate::test_util::sessions();
    let opened = sessions.open(&opening("KZ2X")).await.unwrap();
    assert_eq!(
        refusal(opened.seat.hear().await),
        (
            Code::FailedPrecondition,
            "the program that holds the session has its terminal".to_owned()
        )
    );
}

#[tokio::test]
async fn a_session_is_listed_with_its_process_what_it_is_doing_and_its_call() {
    let sessions = crate::test_util::sessions();
    let opened = sessions.open(&opening("KZ2X")).await.unwrap();
    let placed = Placed {
        protocol: Protocol::Netrom,
        called: Address::Station("N7LEM".parse::<station::Id>().unwrap()),
        port: None,
    };
    opened.seat.started(4242).await.unwrap();
    opened.seat.doing("call", Lines::Shown).await.unwrap();
    let call = opened.seat.call_placed(&placed).await.unwrap();
    let listed = sessions.list().await.unwrap().remove(0);
    assert_eq!(
        (listed.pid, listed.doing.as_deref(), listed.placed),
        (Some(4242), Some("call"), Some(placed))
    );
    opened.seat.call_ended(call).await.unwrap();
    assert_eq!(sessions.list().await.unwrap()[0].placed, None);
}

#[tokio::test]
async fn a_session_may_have_the_number_it_had_unless_another_has_it() {
    let sessions = crate::test_util::sessions();
    let seven = Opening { number: Number::new(7), ..opening("KZ2X") };
    let opened = sessions.open(&seven).await.unwrap();
    assert_eq!(opened.seat.number().get(), 7);
    assert_eq!(
        refusal(sessions.open(&seven).await),
        (Code::AlreadyExists, "there is a session 7 already".to_owned())
    );
}

#[tokio::test]
async fn a_malformed_request_is_refused_and_the_next_one_is_answered() {
    let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
    let incoming = futures_util::StreamExt::chain(
        tokio_stream::once(Ok::<_, std::io::Error>(ours)),
        tokio_stream::pending(),
    );
    tokio::spawn(crate::test_util::router().serve_with_incoming(incoming));
    let mut client = v1::sessions_client::SessionsClient::new(urf::dial::over(theirs));
    let refused = client.open(v1::OpenRequest::default()).await.unwrap_err();
    assert_eq!((refused.code(), refused.message()), (Code::InvalidArgument, "a malformed caller"));
    let refused = client.tell(v1::TellRequest::default()).await.unwrap_err();
    assert_eq!(
        (refused.code(), refused.message()),
        (Code::InvalidArgument, "the request names no session")
    );
    let refused = client.tell_user(v1::TellUserRequest::default()).await.unwrap_err();
    assert_eq!(
        (refused.code(), refused.message()),
        (Code::InvalidArgument, "callsign: \"\" is not a callsign")
    );
    let refused =
        client.call_placed(v1::CallPlacedRequest { number: 1, placed: None }).await.unwrap_err();
    assert_eq!(
        (refused.code(), refused.message()),
        (Code::InvalidArgument, "the request names no call")
    );
    let listed = client.list(v1::ListRequest {}).await.unwrap().into_inner();
    assert_eq!(listed, v1::ListReply { sessions: Vec::new() });
}

#[tokio::test]
async fn a_line_told_to_all_is_sent_once_for_every_session_and_the_answer_counts_those_told() {
    let sessions = crate::test_util::sessions();
    let mut dan = sessions.open(&opening("KZ2X")).await.unwrap();
    let program = Opening { terminal: Terminal::Program, ..opening("N7LEM") };
    let program = sessions.open(&program).await.unwrap();
    let mute = Opening { terminal: Terminal::Absent, ..opening("W1AW") };
    let _mute = sessions.open(&mute).await.unwrap();
    assert_eq!(sessions.tell_all("The station is shutting down.\n").await.unwrap(), 2);
    let mut heard = program.seat.hear().await.unwrap();
    let line = Some("The station is shutting down.\n");
    assert_eq!(dan.told.next().await.unwrap().as_deref(), line);
    assert_eq!(heard.next().await.unwrap().as_deref(), line);
}

#[tokio::test]
async fn a_line_told_to_a_user_reaches_every_session_of_theirs_and_no_other_and_is_counted() {
    let sessions = crate::test_util::sessions();
    let mut telnet = sessions.open(&opening("KZ2X-7")).await.unwrap();
    let radio = Opening { terminal: Terminal::Program, ..opening("KZ2X") };
    let radio = sessions.open(&radio).await.unwrap();
    let mute = Opening { terminal: Terminal::Absent, ..opening("KZ2X") };
    let _mute = sessions.open(&mute).await.unwrap();
    let mut hiram = sessions.open(&opening("W1AW")).await.unwrap();
    let mut heard = radio.seat.hear().await.unwrap();

    assert_eq!(sessions.tell_user(&who("KZ2X"), "for KZ2X\n").await.unwrap(), 2);
    assert_eq!(sessions.tell_user(&who("N7LEM"), "for N7LEM\n").await.unwrap(), 0);

    for seat in [&telnet.seat, &radio.seat, &hiram.seat] {
        seat.hang_up().await.unwrap();
    }
    assert_eq!(telnet.told.next().await.unwrap().as_deref(), Some("for KZ2X\n"));
    assert_eq!(telnet.told.next().await.unwrap(), None, "one line and no more");
    assert_eq!(heard.next().await.unwrap().as_deref(), Some("for KZ2X\n"));
    assert_eq!(heard.next().await.unwrap(), None, "one line and no more");
    assert_eq!(hiram.told.next().await.unwrap(), None, "the line was not for W1AW");
}

#[tokio::test]
async fn a_draining_station_refuses_a_session_with_its_reason_and_reports_the_last_to_leave() {
    let sessions = crate::test_util::sessions();
    let opened = sessions.open(&opening("KZ2X")).await.unwrap();
    let draining = sessions.drain().await.unwrap();
    assert_eq!(draining.sessions, 1);
    let refused = sessions.open(&opening("W1AW")).await.err().unwrap();
    assert!(matches!(refused, Error::ShuttingDown), "{refused:?}");
    assert_eq!(refused.to_string(), "the station is shutting down");
    assert_eq!(callers(&sessions).await, ["KZ2X"]);
    let drained = tokio::spawn(draining.drained());
    opened.seat.doing("mail", Lines::Shown).await.unwrap();
    assert!(!drained.is_finished());
    drop(opened);
    let reported = tokio::time::timeout(WITHIN, drained).await.expect("the last is reported");
    reported.unwrap().unwrap();
}

#[tokio::test]
async fn a_station_with_no_session_has_drained_as_soon_as_it_is_asked() {
    let sessions = crate::test_util::sessions();
    let draining = sessions.drain().await.unwrap();
    assert_eq!(draining.sessions, 0);
    tokio::time::timeout(WITHIN, draining.drained()).await.expect("it does not wait").unwrap();
}
