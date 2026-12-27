// SPDX-License-Identifier: ISC

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bstr::ByteSlice;
use messages_api::v1;
use messages_api::v1::control_server::{Control, ControlServer};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status};

use super::{Packetd, Shutdown, Within};
use crate::sockets::Locked;
use crate::station_socket::Station;
use crate::supervisor::{Program, ServiceProgram, Services, Supervisor};
use crate::ttylink::tests as talk;
use urf::packetd::{Protocol, ProtocolError, Scripted};
use urf::station;
use urf::stationd::lookup::Service;
use urf::telemetry::TelemetryConfig;
use urf::telemetry::testing::{keep_warnings, warnings_about};
use urf::transport::Protocol as Over;
use userd_client::sessions::{Error, Opened, Opening, Sessions, Terminal};

const WITHIN: Duration = Duration::from_secs(20);
const HOUR: Duration = Duration::from_secs(3600);
const UNANSWERED: Duration = Duration::from_millis(200);

#[derive(Clone)]
struct Journal(PathBuf);

impl Journal {
    fn write(&self, line: &str) {
        let mut log = std::fs::File::options().create(true).append(true).open(&self.0).unwrap();
        writeln!(log, "{line}").unwrap();
    }

    fn lines(&self) -> Vec<String> {
        let log = std::fs::read_to_string(&self.0).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    async fn has(&self, line: &str) {
        let written = async {
            while !self.lines().iter().any(|written| written == line) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let written = tokio::time::timeout(WITHIN, written).await;
        written.unwrap_or_else(|_| panic!("no {line:?} in {:?}", self.lines()));
    }
}

#[tonic::async_trait]
impl Control for Journal {
    async fn stop_forwarding(
        &self,
        _: Request<v1::StopForwardingRequest>,
    ) -> Result<Response<v1::StopForwardingReply>, Status> {
        self.write("messagesd calls no more partners");
        Ok(Response::new(v1::StopForwardingReply {}))
    }

    async fn quiesce(
        &self,
        _: Request<v1::QuiesceRequest>,
    ) -> Result<Response<v1::QuiesceReply>, Status> {
        self.write("messagesd is quiesced");
        Ok(Response::new(v1::QuiesceReply {}))
    }
}

fn messagesd(journal: Journal) -> messagesd_client::Client {
    let socket = urf::stationd::testing::serving::over_a_pair("messagesd", move || {
        tonic::transport::Server::builder().add_service(ControlServer::new(journal))
    });
    messagesd_client::Client::over(socket).unwrap()
}

fn packetd(journal: Journal) -> Arc<Protocol> {
    let quiesce = move || {
        journal.write("packetd is quiesced");
        Ok(0)
    };
    Arc::new(Protocol::double(Scripted { quiesce: Some(Box::new(quiesce)), ..Scripted::default() }))
}

fn script(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    let body = format!(
        "#!/bin/sh\ncd {}\ntrap 'echo {name} is stopped >> log; exit 0' TERM\n\
         echo up > {name}.up\nwhile :; do sleep 0.1; done\n",
        dir.display()
    );
    std::fs::write(&path, body).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn program(dir: &Path, name: &'static str) -> Program {
    Program::with_arguments(name, script(dir, name), Vec::new())
}

fn bound(dir: &Path, service: Service, path: PathBuf) -> Services {
    let program = ServiceProgram {
        service,
        path,
        stanza: format!("{service} {{\n}}\n"),
        config: None,
        takes_descriptors: false,
    };
    let station = Station::started_at(jiff::Timestamp::UNIX_EPOCH);
    let telemetry = TelemetryConfig::default();
    let sockets = Locked::open(&dir.join("sockets")).unwrap();
    Services::bind(&sockets, vec![program], [], &telemetry, station).unwrap()
}

async fn calls(sessions: &Sessions, caller: &str) -> Result<Opened, Error> {
    let opening = Opening {
        number: None,
        caller: caller.parse::<station::Id>().unwrap(),
        protocol: Over::Telnet,
        service: "node".to_owned(),
        pid: None,
        since: jiff::Timestamp::now(),
        remote: None,
        port: None,
        terminal: Terminal::Holder,
    };
    sessions.open(&opening).await
}

struct Running {
    dir: tempfile::TempDir,
    journal: Journal,
    sessions: Sessions,
    arriving: CancellationToken,
    shutdown: Shutdown,
    supervisor: Supervisor,
}

impl Running {
    async fn new(grace: Duration) -> Self {
        Self::with_programs(grace, &["packetd", "userd", "messagesd"]).await
    }

    async fn with_programs(grace: Duration, names: &[&'static str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal(dir.path().join("log"));
        let mut supervisor = Supervisor::default();
        supervisor.start(names.iter().map(|name| program(dir.path(), name)).collect());
        for name in names {
            let up = Journal(dir.path().join(format!("{name}.up")));
            up.has("up").await;
        }
        let sessions = userd::test_util::sessions();
        let messagesd = messagesd(journal.clone());
        let arriving = CancellationToken::new();
        let shutdown = Shutdown {
            station: "N7LEM".parse::<station::Id>().unwrap(),
            grace,
            within: Within::default(),
            sessions: sessions.clone(),
            forward: messagesd.forward(),
            messagesd,
            packetd: Some(Packetd { protocol: packetd(journal.clone()), started_here: true }),
            ttylink: None,
            arriving: arriving.clone(),
        };
        Self { dir, journal, sessions, arriving, shutdown, supervisor }
    }

    fn unanswering(&mut self) -> UnixListener {
        let path = self.dir.path().join("silent.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let silent = urf::dial::Address::Unix(path);
        let messagesd = messagesd_client::Client::at(&silent);
        self.shutdown.sessions = Sessions::at(&silent);
        self.shutdown.forward = messagesd.forward();
        self.shutdown.messagesd = messagesd;
        let refused = || Err(ProtocolError::Failed("packetd did not answer".to_owned()));
        let protocol =
            Protocol::double(Scripted { quiesce: Some(Box::new(refused)), ..Scripted::default() });
        self.shutdown.packetd = Some(Packetd { protocol: Arc::new(protocol), started_here: true });
        self.shutdown.within =
            Within { answered: UNANSWERED, callers: UNANSWERED, messagesd: UNANSWERED };
        listener
    }

    async fn shut_down(self, hurry: impl Future<Output = ()>) -> (Vec<String>, tempfile::TempDir) {
        let callers = self.journal.clone();
        let end_callers = async move { callers.write("the callers are ended") };
        let done = self.shutdown.run(end_callers, self.supervisor, hurry);
        tokio::time::timeout(WITHIN, done).await.expect("the station stops");
        assert!(self.arriving.is_cancelled());
        (self.journal.lines(), self.dir)
    }
}

const NO_MORE: &str = "messagesd calls no more partners";
const STOPPED: [&str; 6] = [
    "the callers are ended",
    "messagesd is quiesced",
    "packetd is quiesced",
    "messagesd is stopped",
    "userd is stopped",
    "packetd is stopped",
];

#[tokio::test]
async fn a_station_shuts_down_in_four_steps_and_goes_on_when_the_last_session_has_ended() {
    let running = Running::new(HOUR).await;
    let mut caller = calls(&running.sessions, "KZ2X").await.unwrap();
    let journal = running.journal.clone();
    let sessions = running.sessions.clone();
    let at_the_prompt = tokio::spawn(async move {
        let told = caller.told.next().await.unwrap().unwrap();
        journal.write(told.to_str().unwrap().trim());
        journal.has(NO_MORE).await;
        let refused = loop {
            match calls(&sessions, "W1AW").await {
                Ok(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                Err(refused) => break refused,
            }
        };
        journal.write(&format!("W1AW is refused: {refused}"));
        caller.seat.hang_up().await.unwrap();
    });
    let (log, _dir) = running.shut_down(std::future::pending()).await;
    at_the_prompt.await.unwrap();
    let first = [
        "*** N7LEM: the station is shutting down in 1h",
        NO_MORE,
        "W1AW is refused: the station is shutting down",
    ];
    assert_eq!(log, [&first[..], &STOPPED].concat());
}

#[tokio::test]
async fn a_station_with_no_session_does_not_wait() {
    let running = Running::new(HOUR).await;
    let (log, _dir) = running.shut_down(std::future::pending()).await;
    assert_eq!(log, [&[NO_MORE][..], &STOPPED].concat());
}

#[tokio::test]
async fn a_session_that_does_not_end_is_waited_for_until_the_period_is_over() {
    let running = Running::new(Duration::from_millis(600)).await;
    let _caller = calls(&running.sessions, "KZ2X").await.unwrap();
    let began = tokio::time::Instant::now();
    let (log, _dir) = running.shut_down(std::future::pending()).await;
    assert!(began.elapsed() >= Duration::from_millis(600));
    assert_eq!(log, [&[NO_MORE][..], &STOPPED].concat());
}

#[tokio::test]
async fn both_ends_of_a_tty_link_conversation_are_told_and_waited_for() {
    let mut running = Running::new(HOUR).await;
    let port = talk::port(2);
    let mut operator = talk::operator(&port).await;
    let mut call = talk::answered(&port, &mut operator, "N0CALL").await;
    running.shutdown.ttylink = Some(port.clone());
    let journal = running.journal.clone();
    let talking = tokio::spawn(async move {
        call.hears(b"\r*** N7LEM: the station is shutting down in 1h\r").await;
        operator.hears(b"\r\n*** N7LEM: the station is shutting down in 1h\r\n").await;
        journal.has(NO_MORE).await;
        let mut late = talk::calls(&port, "W1AW");
        late.hears(b"The station is shutting down.\r").await;
        late.is_hung_up().await;
        operator.types("73\r").await;
        operator.hears(b"73\r\n").await;
        call.hears(b"73\r").await;
        journal.write("they part");
        call.circuit.disconnect();
        operator.hears(b"*** N0CALL disconnected\r\n").await;
    });
    let (log, _dir) = running.shut_down(std::future::pending()).await;
    talking.await.unwrap();
    assert_eq!(log, [&[NO_MORE, "they part"][..], &STOPPED].concat());
}

#[tokio::test]
async fn a_conversation_that_goes_on_is_waited_for_until_the_period_is_over() {
    let mut running = Running::new(Duration::from_millis(600)).await;
    let port = talk::port(1);
    let mut operator = talk::operator(&port).await;
    let _call = talk::answered(&port, &mut operator, "N0CALL").await;
    running.shutdown.ttylink = Some(port);
    let began = tokio::time::Instant::now();
    let (log, _dir) = running.shut_down(std::future::pending()).await;
    assert!(began.elapsed() >= Duration::from_millis(600));
    assert_eq!(log, [&[NO_MORE][..], &STOPPED].concat());
}

#[tokio::test]
async fn a_second_signal_ends_the_wait() {
    let running = Running::new(HOUR).await;
    let _caller = calls(&running.sessions, "KZ2X").await.unwrap();
    let journal = running.journal.clone();
    let (signal, signaled) = oneshot::channel();
    let operator = tokio::spawn(async move {
        journal.has(NO_MORE).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        journal.write("the operator asks again");
        signal.send(()).unwrap();
    });
    let hurry = async { signaled.await.unwrap() };
    let (log, _dir) = running.shut_down(hurry).await;
    operator.await.unwrap();
    assert_eq!(log, [&[NO_MORE, "the operator asks again"][..], &STOPPED].concat());
}

#[tokio::test]
async fn a_second_signal_ends_the_wait_for_a_service_that_does_not_answer() {
    let mut running = Running::new(HOUR).await;
    let _silent = running.unanswering();
    running.shutdown.within.answered = HOUR;
    let (log, _dir) = running.shut_down(std::future::ready(())).await;
    let stopped = ["the callers are ended", STOPPED[3], STOPPED[4], STOPPED[5]];
    assert_eq!(log, stopped);
}

#[tokio::test]
async fn a_service_that_does_not_answer_is_passed_over_and_every_program_is_stopped() {
    let mut running = Running::new(HOUR).await;
    let _silent = running.unanswering();
    let Running { dir, journal, shutdown, supervisor, .. } = running;
    let done = shutdown.run(std::future::pending(), supervisor, std::future::pending());
    tokio::time::timeout(WITHIN, done).await.expect("no step waits for ever");
    assert_eq!(journal.lines(), STOPPED[3..]);
    drop(dir);
}

#[tokio::test]
async fn a_messagesd_that_is_not_running_is_passed_over_at_once() {
    keep_warnings();
    let mut running = Running::with_programs(HOUR, &["packetd", "userd"]).await;
    let missing = running.dir.path().join("missing");
    let services = bound(running.dir.path(), Service::Messagesd, missing);
    let messagesd = messagesd_client::Client::at_within(
        services.directory.get(Service::Messagesd).unwrap(),
        HOUR,
    );
    running.supervisor.start(services.programs);
    running.shutdown.forward = messagesd.forward();
    running.shutdown.messagesd = messagesd;
    running.shutdown.within = Within { answered: HOUR, callers: HOUR, messagesd: HOUR };
    let (log, _dir) = running.shut_down(std::future::pending()).await;
    let [callers, _, packetd, _, stopped @ ..] = STOPPED;
    assert_eq!(log, [&[callers, packetd][..], &stopped].concat());
    assert_eq!(
        warnings_about("messagesd: Connection refused"),
        [
            "messagesd may still call partners: \
             messagesd: Connection refused (os error 111)",
            "messagesd is stopped without being quiesced: \
             messagesd: Connection refused (os error 111)",
        ]
    );
}

#[tokio::test]
async fn a_packetd_that_stationd_did_not_start_is_not_quiesced() {
    let mut running = Running::new(HOUR).await;
    let protocol = packetd(running.journal.clone());
    running.shutdown.packetd = Some(Packetd { protocol, started_here: false });
    let (log, _dir) = running.shut_down(std::future::pending()).await;
    let [callers, messagesd, _, stopped @ ..] = STOPPED;
    assert_eq!(log, [&[NO_MORE, callers, messagesd][..], &stopped].concat());
}

#[tokio::test]
async fn a_station_stopped_while_it_starts_quiesces_its_packetd_and_stops_its_programs() {
    let Running { dir, journal, shutdown, supervisor, .. } = Running::new(HOUR).await;
    super::before_it_was_up(shutdown.packetd, supervisor).await;
    let [_, _, packetd, stopped @ ..] = STOPPED;
    assert_eq!(journal.lines(), [&[packetd][..], &stopped].concat());
    drop(dir);
}

#[tokio::test]
async fn webd_is_stopped_with_the_callers_before_messagesd_is_quiesced() {
    let mut running = Running::new(HOUR).await;
    let path = script(running.dir.path(), "webd");
    running.supervisor.start(bound(running.dir.path(), Service::Webd, path).programs);
    Journal(running.dir.path().join("webd.up")).has("up").await;
    let (mut log, _dir) = running.shut_down(std::future::pending()).await;
    log[1..3].sort();
    let [callers, stopped @ ..] = STOPPED;
    assert_eq!(log, [&[NO_MORE, callers, "webd is stopped"][..], &stopped].concat());
}
