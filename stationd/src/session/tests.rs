// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixListener;
use std::path::Path;
use std::time::Duration;

use tokio::runtime::Runtime;

use super::*;
use urf::types::circuit::Received;
use urf_term::{Charset, LineEnding, Mode};
use userd_client::sessions::Session;

const WITHIN: Duration = Duration::from_secs(20);

fn manager(sessions: Sessions) -> Manager {
    Manager::new(
        "/nonexistent/station.kdl".into(),
        sessions,
        Directory::default(),
        call::Calls::new(None, std::collections::BTreeSet::new()),
        Conferencing::default(),
        None,
        Duration::from_secs(1),
    )
}

fn shell(script: &str) -> Program {
    Program {
        path: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        attach: Attach::Tty,
        service: "SHELL".to_owned(),
    }
}

fn w1aw() -> Caller {
    Caller {
        id: station::Id::parse("W1AW").unwrap(),
        protocol: Protocol::Telnet,
        authenticated: false,
        may_transmit: false,
        remote: None,
        port: None,
    }
}

fn terminal() -> Terminal {
    let config = urf_term::Config {
        echo: None,
        line_ending: LineEnding::Cr,
        mode: Mode::Cooked,
        charset: Charset::Ascii,
    };
    Terminal { config, hold: Duration::ZERO }
}

fn calling(sessions: &Sessions, program: Program) -> (Circuit, tokio::task::JoinHandle<()>) {
    let (near, far) = urf::circuit::pair(16);
    let manager = manager(sessions.clone());
    let running = tokio::spawn(async move { manager.run(program, w1aw(), terminal(), near).await });
    (far, running)
}

async fn hears(far: &mut Circuit, expected: &str) {
    let mut heard = Vec::new();
    while heard.len() < expected.len() {
        let next = tokio::time::timeout(WITHIN, far.recv()).await;
        match next.unwrap_or_else(|_| panic!("only {heard:?}")) {
            Ok(Received::Data(data)) => heard.extend_from_slice(&data),
            other => panic!("{other:?} after {heard:?}"),
        }
    }
    assert_eq!(String::from_utf8(heard).unwrap(), expected);
}

async fn listed(sessions: &Sessions, wanted: impl Fn(&[Session]) -> bool) -> Vec<Session> {
    let deadline = tokio::time::Instant::now() + WITHIN;
    loop {
        let listed = sessions.list().await;
        if let Ok(listed) = &listed
            && wanted(listed)
        {
            return listed.clone();
        }
        assert!(tokio::time::Instant::now() < deadline, "{listed:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn started(listed: &[Session]) -> bool {
    listed.first().is_some_and(|session| session.pid.is_some())
}

const UNTIL_A_LINE: &str = "echo \"session $URF_SESSION\"; read line";

#[tokio::test]
async fn a_session_is_in_userd_while_its_program_runs_and_what_it_is_told_is_on_its_terminal() {
    let sessions = userd::test_util::sessions();
    let (mut far, running) = calling(&sessions, shell(UNTIL_A_LINE));
    hears(&mut far, "session 1\r").await;

    let listed = listed(&sessions, started).await;
    let session = &listed[0];
    assert_eq!(
        (session.number.get(), session.caller, session.protocol, session.service.as_str()),
        (1, w1aw().id, Protocol::Telnet, "SHELL")
    );
    sessions.tell(session.number, "\n*** KZ2X: hello\n").await.unwrap();
    hears(&mut far, "\r*** KZ2X: hello\r").await;

    far.send(bytes::Bytes::from_static(b"bye\r")).await.unwrap();
    tokio::time::timeout(WITHIN, running).await.expect("the session ends").unwrap();
    assert_eq!(sessions.list().await.unwrap(), []);
}

#[tokio::test]
async fn a_session_whose_program_cannot_be_run_is_not_left_in_userd() {
    let sessions = userd::test_util::sessions();
    let missing = Program { path: "/nonexistent/program".into(), ..shell("") };
    let (mut far, running) = calling(&sessions, missing);
    tokio::time::timeout(WITHIN, running).await.expect("the session ends").unwrap();
    assert!(matches!(far.recv().await, Ok(Received::Closed(_)) | Err(_)));
    assert_eq!(sessions.list().await.unwrap(), []);
}

fn userd_on(listener: &UnixListener) -> Runtime {
    let listener = listener.try_clone().unwrap();
    let runtime = Runtime::new().unwrap();
    runtime.spawn(async move {
        let listener = tokio::net::UnixListener::from_std(listener).unwrap();
        let incoming = tokio_stream::wrappers::UnixListenerStream::new(listener);
        userd::router().serve_with_incoming(incoming).await
    });
    runtime
}

fn listening(path: &Path) -> UnixListener {
    let listener = UnixListener::bind(path).unwrap();
    listener.set_nonblocking(true).unwrap();
    listener
}

#[tokio::test]
async fn a_session_is_in_userd_again_under_its_number_after_userd_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("userd.sock");
    let listener = listening(&path);
    let first = userd_on(&listener);
    let sessions = Sessions::at(&urf::dial::Address::Unix(path));
    let (mut far, running) = calling(&sessions, shell(UNTIL_A_LINE));
    hears(&mut far, "session 1\r").await;
    let before = listed(&sessions, started).await;

    tokio::task::spawn_blocking(move || first.shutdown_timeout(WITHIN)).await.unwrap();
    let second = userd_on(&listener);
    let after = listed(&sessions, |listed| !listed.is_empty()).await;
    assert_eq!(after, before);
    sessions.tell(after[0].number, "still here\n").await.unwrap();
    hears(&mut far, "still here\r").await;

    far.send(bytes::Bytes::from_static(b"bye\r")).await.unwrap();
    tokio::time::timeout(WITHIN, running).await.expect("the session ends").unwrap();
    assert_eq!(sessions.list().await.unwrap(), []);
    second.shutdown_background();
}
