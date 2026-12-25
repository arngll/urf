// SPDX-License-Identifier: ISC

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::time::Duration;

use tokio::runtime::Runtime;

use super::*;
use urf::circuit::{Received, Size};
use urf_term::{Charset, LineEnding, Mode};
use userd_client::sessions::Session;

const WITHIN: Duration = Duration::from_secs(20);
const CHILD: &str = "URF_SESSION_CHILD";
const GIVEN_TEST: &str =
    "session::tests::a_program_is_given_the_urf_variables_of_its_session_and_no_other";

fn manager(sessions: Sessions) -> Manager {
    Manager::new(
        "/nonexistent/station.kdl".into(),
        sessions,
        Directory::default(),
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
    Terminal { config, hold: Duration::ZERO, size: None }
}

fn calling(sessions: &Sessions, program: Program) -> (Circuit, tokio::task::JoinHandle<()>) {
    calling_at(&manager(sessions.clone()), program)
}

fn calling_at(manager: &Manager, program: Program) -> (Circuit, tokio::task::JoinHandle<()>) {
    let (near, far) = urf::circuit::pair(16);
    let manager = manager.clone();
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

struct Rung {
    info: urf::session::Info,
    connection: Option<OwnedFd>,
}

#[async_trait::async_trait]
impl Ringing for Rung {
    fn info(&self) -> &urf::session::Info {
        &self.info
    }

    async fn answer(
        self: Box<Self>,
    ) -> Result<urf::session::Established, urf::packetd::NotConnected> {
        panic!("a call for ubbnode is not answered here")
    }

    async fn hand(self: Box<Self>) -> Result<OwnedFd, urf::packet::Error> {
        let refused = || tonic::Status::unavailable("no room").into();
        self.connection.ok_or_else(refused)
    }
}

fn handing(
    sessions: &Sessions,
    program: Program,
    connection: Option<OwnedFd>,
) -> tokio::task::JoinHandle<()> {
    handing_at(&manager(sessions.clone()), program, connection)
}

fn handing_at(
    manager: &Manager,
    program: Program,
    connection: Option<OwnedFd>,
) -> tokio::task::JoinHandle<()> {
    let call = Rung {
        info: urf::session::Info {
            remote: Address::Station(w1aw().id),
            local: Address::Station(station::Id::parse("KZ2X-7").unwrap()),
            user: None,
            authenticated: false,
            local_echo: false,
            protocol: Protocol::Ax25,
            port: None,
        },
        connection,
    };
    let caller = Caller { protocol: Protocol::Ax25, may_transmit: true, ..w1aw() };
    let manager = manager.clone();
    tokio::spawn(async move { manager.hand(program, caller, Box::new(call)).await })
}

fn connection() -> (std::os::unix::net::UnixStream, Option<OwnedFd>) {
    let (packetd, handed) = std::os::unix::net::UnixStream::pair().unwrap();
    packetd.set_read_timeout(Some(WITHIN)).unwrap();
    (packetd, Some(handed.into()))
}

async fn reads(mut packetd: std::os::unix::net::UnixStream, length: usize) -> String {
    let reading = tokio::task::spawn_blocking(move || {
        let mut read = vec![0; length];
        packetd.read_exact(&mut read).unwrap();
        String::from_utf8(read).unwrap()
    });
    reading.await.unwrap()
}

#[tokio::test]
async fn a_call_handed_over_is_descriptor_0_of_its_program_whose_session_hears_for_itself() {
    let sessions = userd::test_util::sessions();
    let (mut packetd, handed) = connection();
    let script = "echo \"$URF_SESSION $URF_PROTOCOL $URF_HANDED $URF_MAY_TRANSMIT\" >&0; read line";
    let running = handing(&sessions, shell(script), handed);
    let expected = "1 AX.25 true true\n";
    assert_eq!(reads(packetd.try_clone().unwrap(), expected.len()).await, expected);

    let listed = listed(&sessions, started).await;
    sessions.tell(listed[0].number, "\n*** KZ2X: hello\n").await.unwrap();
    let mut told = sessions.seat(listed[0].number).hear().await.unwrap();
    assert_eq!(told.next().await.unwrap(), Some("\n*** KZ2X: hello\n".to_owned()));

    packetd.write_all(b"bye\n").unwrap();
    tokio::time::timeout(WITHIN, running).await.expect("the session ends").unwrap();
    assert_eq!(sessions.list().await.unwrap(), []);
}

#[tokio::test]
async fn only_the_program_holds_a_connection_handed_to_it() {
    let sessions = userd::test_util::sessions();
    let (mut packetd, handed) = connection();
    let running = handing(&sessions, shell("exec </dev/null; sleep 3"), handed);
    let read = tokio::task::spawn_blocking(move || packetd.read(&mut [0]).unwrap());
    assert_eq!(read.await.unwrap(), 0);
    assert!(!running.is_finished());
    running.abort();
}

#[tokio::test]
async fn a_call_whose_program_cannot_be_run_is_let_go_and_not_left_in_userd() {
    let sessions = userd::test_util::sessions();
    let (mut packetd, handed) = connection();
    let missing = Program { path: "/nonexistent/program".into(), ..shell("") };
    let running = handing(&sessions, missing, handed);
    tokio::time::timeout(WITHIN, running).await.expect("it gives up").unwrap();
    assert_eq!(packetd.read(&mut [0]).unwrap(), 0);
    assert_eq!(sessions.list().await.unwrap(), []);
}

#[tokio::test]
async fn a_call_that_is_not_handed_over_starts_no_program() {
    let dir = tempfile::tempdir().unwrap();
    let started = dir.path().join("started");
    let sessions = userd::test_util::sessions();
    let program = shell(&format!("touch '{}'", started.display()));
    let running = handing(&sessions, program, None);
    tokio::time::timeout(WITHIN, running).await.expect("it gives up").unwrap();
    assert!(!started.exists());
    assert_eq!(sessions.list().await.unwrap(), []);
}

#[tokio::test]
async fn a_program_on_a_pseudo_terminal_starts_with_the_size_of_the_callers_window() {
    let (near, mut far) = urf::circuit::pair(16);
    let program = Program { attach: Attach::Pty { signals: true }, ..shell("stty size") };
    let terminal = Terminal { size: Some(Size { columns: 132, rows: 43 }), ..terminal() };
    let manager = manager(userd::test_util::sessions());
    let running = tokio::spawn(async move { manager.run(program, w1aw(), terminal, near).await });
    hears(&mut far, "43 132\r\n").await;
    tokio::time::timeout(WITHIN, running).await.expect("the session ends").unwrap();
}

#[tokio::test]
async fn a_program_run_aside_is_no_session_and_its_errors_do_not_reach_the_caller() {
    let sessions = userd::test_util::sessions();
    let manager = manager(sessions.clone());
    let (near, mut far) = urf::circuit::pair(16);
    let script = "echo oops >&2; echo \"$URF_REMOTE_USER ${URF_SESSION-none}\"; read line; \
                  echo \"$line\"";
    let program = Program { attach: Attach::Socket, ..shell(script) };
    let running = tokio::spawn(async move { manager.run_aside(program, w1aw(), near).await });
    hears(&mut far, "W1AW none\n").await;
    assert_eq!(sessions.list().await.unwrap(), []);
    far.send(bytes::Bytes::from_static(b"73\n")).await.unwrap();
    hears(&mut far, "73\n").await;
    tokio::time::timeout(WITHIN, running).await.expect("the program ends").unwrap();
    assert!(matches!(far.recv().await, Ok(Received::Closed(_)) | Err(_)));
}

#[tokio::test]
async fn ending_the_callers_ends_a_program_run_aside_and_no_other_is_started() {
    let manager = manager(userd::test_util::sessions());
    let aside = |script: &str| {
        let (near, far) = urf::circuit::pair(16);
        let program = Program { attach: Attach::Socket, ..shell(script) };
        let manager = manager.clone();
        (far, tokio::spawn(async move { manager.run_aside(program, w1aw(), near).await }))
    };
    let waits = "trap 'echo ended; exit 0' TERM; echo up; while :; do sleep 0.1; done";
    let (mut far, running) = aside(waits);
    hears(&mut far, "up\n").await;
    tokio::time::timeout(WITHIN, manager.end_callers()).await.expect("the program ends");
    hears(&mut far, "ended\n").await;
    running.await.unwrap();
    let (mut late, refused) = aside("echo up");
    tokio::time::timeout(WITHIN, refused).await.expect("nothing is started").unwrap();
    assert!(matches!(late.recv().await, Ok(Received::Closed(_)) | Err(_)));
}

#[tokio::test]
async fn a_program_is_given_the_urf_variables_of_its_session_and_no_other() {
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([GIVEN_TEST, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .env("URF_AUTHENTICATED", "true")
            .env("URF_HANDED", "true")
            .env("URF_MAY_TRANSMIT", "true")
            .env("URF_PACKETD_CLIENT", "01")
            .env("URF_PROTOCOL", "ssh")
            .env("URF_SESSION", "7")
            .env("URF_STANZA", "telnet")
            .env("URF_TERMINAL", "cr")
            .env("URF_TLS", "immediately")
            .status()
            .unwrap();
        assert!(status.success(), "{status}");
        return;
    }
    let sessions = userd::test_util::sessions();
    let (mut far, running) = calling(&sessions, shell("env | grep '^URF_' | sort; echo end"));
    let given = "URF_CONFIG=/nonexistent/station.kdl\r\
                 URF_PROTOCOL=telnet\r\
                 URF_REMOTE_USER=W1AW\r\
                 URF_SESSION=1\r\
                 end\r";
    hears(&mut far, given).await;
    tokio::time::timeout(WITHIN, running).await.expect("the session ends").unwrap();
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
        userd::test_util::router().serve_with_incoming(incoming).await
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

#[tokio::test]
async fn a_caller_is_told_the_station_is_shutting_down_and_no_program_is_started() {
    let dir = tempfile::tempdir().unwrap();
    let started = dir.path().join("started");
    let sessions = userd::test_util::sessions();
    sessions.drain().await.unwrap();
    let (mut far, running) = calling(&sessions, shell(&format!("touch '{}'", started.display())));
    hears(&mut far, "The station is shutting down.\r").await;
    tokio::time::timeout(WITHIN, running).await.expect("the call ends").unwrap();
    assert!(matches!(far.recv().await, Ok(Received::Closed(_)) | Err(_)));
    assert!(!started.exists());
}

#[tokio::test]
async fn a_call_over_the_air_is_not_taken_from_packetd_once_the_station_is_shutting_down() {
    let dir = tempfile::tempdir().unwrap();
    let started = dir.path().join("started");
    let sessions = userd::test_util::sessions();
    sessions.drain().await.unwrap();
    let (mut packetd, handed) = connection();
    let program = shell(&format!("touch '{}'", started.display()));
    let running = handing(&sessions, program, handed);
    tokio::time::timeout(WITHIN, running).await.expect("the call ends").unwrap();
    assert_eq!(packetd.read(&mut [0]).unwrap(), 0);
    assert!(!started.exists());
}

#[tokio::test]
async fn ending_the_callers_ends_their_programs_and_their_connections() {
    let sessions = userd::test_util::sessions();
    let manager = manager(sessions.clone());
    let waits = "trap 'exit 0' TERM; echo up; while :; do sleep 0.1; done";
    let (mut far, relayed) = calling_at(&manager, shell(waits));
    hears(&mut far, "up\r").await;
    let (mut packetd, handed) = connection();
    let waits = "trap 'exit 0' TERM; echo up >&0; while :; do sleep 0.1; done";
    let over_the_air = handing_at(&manager, shell(waits), handed);
    assert_eq!(reads(packetd.try_clone().unwrap(), 3).await, "up\n");

    tokio::time::timeout(WITHIN, manager.end_callers()).await.expect("both programs end");

    assert!(relayed.is_finished() && over_the_air.is_finished());
    assert_eq!(packetd.read(&mut [0]).unwrap(), 0);
    let ended = tokio::time::timeout(WITHIN, far.recv()).await.expect("the circuit ends");
    assert!(matches!(ended, Ok(Received::Closed(_)) | Err(_)), "{ended:?}");
    assert_eq!(sessions.list().await.unwrap(), []);
}
