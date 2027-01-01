// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use bstr::BStr;
use chatd_client::conference::{Attributes, Conference, Conferences, Event, Kind, Seated, Topic};
use station_api::v1;

use urf::monitor::wire;
use urf::packet::calls::HandedCall;
use urf::packet::double::example::{
    ax25_caller, ax25_established, handed_ax25, handed_netrom, handed_rose, netrom_caller,
    netrom_established, node_identity, rose_caller, rose_established,
};
use urf::packet::double::{self, Double, Recorder};
use urf::stationd::station::Stats;
use urf::stationd::testing::serving::Listening;
use urf::stationd::testing::{heard, station};
use urf::transport::Protocol;
use userd_client::sessions::{Number, Opening, Sessions, Terminal};

const WITHIN: Duration = Duration::from_secs(20);

struct Discipline;

#[tonic::async_trait]
impl v1::tty_server::Tty for Discipline {
    async fn get(
        &self,
        _: tonic::Request<v1::GetRequest>,
    ) -> Result<tonic::Response<v1::Terminal>, tonic::Status> {
        Err(tonic::Status::unimplemented("not asked for"))
    }

    async fn set_mode(
        &self,
        _: tonic::Request<v1::SetModeRequest>,
    ) -> Result<tonic::Response<v1::Applied>, tonic::Status> {
        Ok(tonic::Response::new(v1::Applied::default()))
    }

    async fn set_echo(
        &self,
        _: tonic::Request<v1::SetEchoRequest>,
    ) -> Result<tonic::Response<v1::Applied>, tonic::Status> {
        Ok(tonic::Response::new(v1::Applied::default()))
    }

    async fn set_charset(
        &self,
        _: tonic::Request<v1::SetCharsetRequest>,
    ) -> Result<tonic::Response<v1::Applied>, tonic::Status> {
        Ok(tonic::Response::new(v1::Applied::default()))
    }

    async fn set_keys(
        &self,
        _: tonic::Request<v1::SetKeysRequest>,
    ) -> Result<tonic::Response<v1::Applied>, tonic::Status> {
        Ok(tonic::Response::new(v1::Applied::default()))
    }

    async fn drain(
        &self,
        _: tonic::Request<v1::DrainRequest>,
    ) -> Result<tonic::Response<v1::DrainReply>, tonic::Status> {
        Ok(tonic::Response::new(v1::DrainReply {}))
    }
}

#[derive(Default)]
struct Directory {
    userd: Option<PathBuf>,
    messagesd: Option<PathBuf>,
    chatd: Option<PathBuf>,
    stationd: Option<PathBuf>,
    packetd: Option<urf::dial::Address>,
}

#[tonic::async_trait]
impl v1::lookup_server::Lookup for Directory {
    async fn find(
        &self,
        request: tonic::Request<v1::FindRequest>,
    ) -> Result<tonic::Response<v1::FindReply>, tonic::Status> {
        let service = request.into_inner().service();
        let found = match service {
            v1::Service::Userd => self.userd.clone().map(urf::dial::Address::Unix),
            v1::Service::Messagesd => self.messagesd.clone().map(urf::dial::Address::Unix),
            v1::Service::Chatd => self.chatd.clone().map(urf::dial::Address::Unix),
            v1::Service::Stationd => self.stationd.clone().map(urf::dial::Address::Unix),
            v1::Service::Packetd => self.packetd.clone(),
            _ => None,
        };
        let address =
            found.ok_or_else(|| tonic::Status::not_found(service.as_str_name()))?.to_string();
        Ok(tonic::Response::new(v1::FindReply { address }))
    }
}

struct Serving {
    _station: std::thread::JoinHandle<()>,
    _messagesd: Listening,
    _userd: Option<Listening>,
    _sockets: tempfile::TempDir,
}

struct Ubbnode {
    session: UnixStream,
    heard: Vec<u8>,
    child: Child,
    _serving: Serving,
}

fn command(dir: &Path, number: Option<Number>, services: &str) -> Command {
    let config = dir.join("station.kdl");
    let storage = dir.join("data");
    let kdl = format!(
        "station {{\n    id \"N7LEM\"\n    storage \"{}\"\n    sockets \"{}\"\n}}\n{services}",
        storage.display(),
        dir.join("sockets").display()
    );
    std::fs::write(&config, kdl).unwrap();
    let mut command = Command::new(Path::new(env!("CARGO_BIN_EXE_ubbnode")));
    command
        .arg("node")
        .env("URF_REMOTE_USER", "KZ2X-7")
        .env("URF_PROTOCOL", "AX.25")
        .env("URF_CONFIG", &config)
        .env("URF_MAY_TRANSMIT", "true")
        .env_remove("URF_SESSION")
        .env_remove("URF_HANDED")
        .env_remove("URF_AUTHENTICATED")
        .envs(number.map(|number| ("URF_SESSION", number.to_string())));
    command
}

fn spawned(command: &mut Command, mut directory: Directory) -> (Child, Serving) {
    let sockets = tempfile::tempdir().unwrap();
    let messagesd = sockets.path().join("messagesd.sock");
    let listening = messagesd::test_util::listening(
        UnixListener::bind(&messagesd).unwrap(),
        Path::new(":memory:"),
    );
    directory.messagesd = Some(messagesd);
    let userd = directory.userd.is_none().then(|| {
        let path = sockets.path().join("userd.sock");
        let listener = UnixListener::bind(&path).unwrap();
        directory.userd = Some(path);
        userd::test_util::listening(listener, Path::new(":memory:"))
    });
    directory.stationd.get_or_insert_with(|| sockets.path().join("stationd.sock"));
    let station = tonic::transport::Server::builder()
        .add_service(v1::tty_server::TtyServer::new(Discipline))
        .add_service(v1::lookup_server::LookupServer::new(directory));
    let (ours, theirs) = UnixStream::pair().unwrap();
    urf::stationd::pass(theirs.into(), command).unwrap();
    let child = command.spawn().unwrap();
    let serving = std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(urf::stationd::testing::serve_station(station, ours));
    });
    (child, Serving { _station: serving, _messagesd: listening, _userd: userd, _sockets: sockets })
}

fn ended(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + WITHIN;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "ubbnode did not end");
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Ubbnode {
    fn started(dir: &Path, directory: Directory, number: Option<Number>) -> Self {
        Self::offering("", dir, directory, number)
    }

    fn offering(services: &str, dir: &Path, directory: Directory, number: Option<Number>) -> Self {
        let (session, theirs) = UnixStream::pair().unwrap();
        let theirs = OwnedFd::from(theirs);
        let mut command = command(dir, number, services);
        command
            .stdin(Stdio::from(theirs.try_clone().unwrap()))
            .stdout(Stdio::from(theirs.try_clone().unwrap()))
            .stderr(Stdio::from(theirs));
        let (child, _serving) = spawned(&mut command, directory);
        Self { session, heard: Vec::new(), child, _serving }
    }

    fn says(&mut self, needle: &[u8]) -> String {
        until(&mut self.session, &mut self.heard, needle);
        String::from_utf8_lossy(&self.heard).into_owned()
    }

    fn is_told(&mut self, line: &str) {
        self.session.write_all(line.as_bytes()).unwrap();
    }

    fn ended(mut self) -> ExitStatus {
        ended(&mut self.child)
    }
}

fn until(session: &mut UnixStream, heard: &mut Vec<u8>, needle: &[u8]) {
    let deadline = Instant::now() + WITHIN;
    let mut chunk = [0; 256];
    session.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    while !heard.windows(needle.len()).any(|w| w == needle) {
        let so_far = String::from_utf8_lossy(heard);
        assert!(Instant::now() < deadline, "no {needle:?} in {so_far:?}");
        match session.read(&mut chunk) {
            Ok(0) => panic!("ubbnode hung up before {needle:?}: {so_far:?}"),
            Ok(n) => heard.extend_from_slice(&chunk[..n]),
            Err(_) => {}
        }
    }
}

fn refusal(option: &str) -> (Option<i32>, String, String) {
    let output =
        Command::new(env!("CARGO_BIN_EXE_ubbnode")).args([option, "station.kdl"]).output().unwrap();
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn ubbnode_refuses_an_option_it_does_not_know() {
    assert_eq!(
        refusal("--verbose"),
        (Some(1), String::new(), "Error: invalid option '--verbose'\n".to_owned())
    );
}

#[test]
fn ubbnode_refuses_check_as_it_refuses_any_option_it_does_not_know() {
    assert_eq!(
        refusal("--check"),
        (Some(1), String::new(), "Error: invalid option '--check'\n".to_owned())
    );
}

#[test]
fn ubbnode_runs_one_session_on_its_standard_input_and_output() {
    let dir = tempfile::tempdir().unwrap();
    let mut ubbnode = Ubbnode::started(dir.path(), Directory::default(), None);
    ubbnode.says(b"N7LEM > ");
    ubbnode.is_told("BOGUSCMD\n");
    let said = ubbnode.says(b"BOGUSCMD\nN7LEM > ");
    ubbnode.is_told("BYE\n");
    let status = ubbnode.ended();
    assert_eq!(said, "N7LEM > *** Unknown command: BOGUSCMD\nN7LEM > ");
    assert!(status.success(), "{status:?}");
}

async fn userd_at(path: &Path) -> Sessions {
    let listener = tokio::net::UnixListener::bind(path).unwrap();
    let incoming = tokio_stream::wrappers::UnixListenerStream::new(listener);
    tokio::spawn(userd::test_util::router().serve_with_incoming(incoming));
    Sessions::at(&urf::dial::Address::Unix(path.to_owned()))
}

fn opening(terminal: Terminal) -> Opening {
    Opening {
        number: None,
        caller: "KZ2X-7".parse::<urf::station::Id>().unwrap(),
        protocol: Protocol::Ax25,
        service: "node".to_owned(),
        pid: None,
        since: jiff::Timestamp::now(),
        remote: None,
        port: None,
        terminal,
    }
}

async fn until_doing(sessions: &Sessions, expected: &str) {
    let deadline = Instant::now() + WITHIN;
    loop {
        let doing = sessions.list().await.unwrap().remove(0).doing;
        if doing.as_deref() == Some(expected) {
            return;
        }
        assert!(Instant::now() < deadline, "{doing:?}, not {expected:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[test]
fn ubbnode_finds_userd_through_stationd_and_says_there_what_its_session_is_doing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("userd.sock");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let sessions = runtime.block_on(userd_at(&path));
    let opened = runtime.block_on(sessions.open(&opening(Terminal::Holder))).unwrap();
    let directory = Directory { userd: Some(path), ..Directory::default() };
    let mut ubbnode = Ubbnode::started(dir.path(), directory, Some(opened.seat.number()));
    ubbnode.says(b"N7LEM > ");
    ubbnode.is_told("USERS\n");
    let said = ubbnode.says(b"\nN7LEM > ");
    runtime.block_on(until_doing(&sessions, "node"));
    ubbnode.is_told("BYE\n");
    assert!(ubbnode.ended().success());

    let shown: Vec<&str> = said.lines().collect();
    assert_eq!(shown[0], "N7LEM > Sessions: 1");
    assert!(shown[1].starts_with("  KZ2X-7 (AX.25) "), "{said:?}");
}

const CHAT: &str = "services {\n    chat {\n        welcome \"Welcome to chat!\"\n    }\n}\n";

async fn says_until_dropped(mut seated: Seated, topic: Topic, text: &str) {
    loop {
        seated.say(&topic, Kind::Line, text.into(), None).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn is_said(chatd: &Conferences, topic: &Topic, callsign: &str, line: &str) {
    let said = async {
        loop {
            let history = chatd.history(topic).await.unwrap();
            if history.iter().any(|down| {
                matches!(&down.event, Event::Said { from, text, .. }
                    if from.callsign == callsign && text == line)
            }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(WITHIN, said).await.expect("the line is said in time");
}

#[test]
fn a_session_finds_chatd_through_stationd_chats_there_and_is_told_when_it_closes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chatd.sock");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let config = chatd::test_util::config(dir.path(), "chat {\n}\n");
    let served = {
        let _runtime = runtime.enter();
        chatd::test_util::listening(&config, &path)
    };
    let general = Topic::Chat(chatd_client::chat::Topic::default());
    let w1aw = "W1AW".parse::<urf::station::Id>().unwrap();
    let mut seated = runtime.block_on(served.client.sit(&w1aw, Conference::Chat)).unwrap();
    runtime.block_on(seated.join(&general, &Attributes::default())).unwrap();

    let directory = Directory { chatd: Some(path), ..Directory::default() };
    let mut ubbnode = Ubbnode::offering(CHAT, dir.path(), directory, None);
    ubbnode.says(b"N7LEM > ");
    ubbnode.is_told("CHAT\n");
    let joined = ubbnode.says(b"Users:\n  KZ2X-7\n  W1AW\n");
    assert_eq!(
        joined,
        "N7LEM > Welcome to chat!\nHello KZ2X-7, welcome to N7LEM chat\nType /H for help\n\
         Users:\n  KZ2X-7\n  W1AW\n"
    );
    let talking = runtime.spawn(says_until_dropped(seated, general.clone(), "hi"));
    ubbnode.says(b"W1AW: hi\n");
    talking.abort();
    ubbnode.is_told("hello\n");
    runtime.block_on(is_said(&served.client, &general, "KZ2X-7", "hello"));

    served.cancel.cancel();
    ubbnode.says(b"*** Chat has closed, so you have left it.\nN7LEM > ");
    ubbnode.is_told("BYE\n");
    assert!(ubbnode.ended().success());
}

#[test]
fn chat_is_refused_while_chatd_does_not_answer() {
    let dir = tempfile::tempdir().unwrap();
    let nowhere = Some(dir.path().join("nobody-listens.sock"));
    let directory = Directory { chatd: nowhere, ..Directory::default() };
    let mut ubbnode = Ubbnode::offering(CHAT, dir.path(), directory, None);
    ubbnode.says(b"N7LEM > ");
    ubbnode.is_told("CHAT\n");
    let said = ubbnode.says(b"\nN7LEM > ");
    ubbnode.is_told("BYE\n");
    assert!(ubbnode.ended().success());
    assert_eq!(said, "N7LEM > Chat is not available.\nN7LEM > ");
}

#[test]
fn a_session_shows_the_heard_list_that_stationd_has_until_stationd_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stationd.sock");
    let stationd = Listening::on("stationd", UnixListener::bind(&path).unwrap(), || {
        heard::serving(vec![heard::entry("W1AW", "vhf0")])
    });
    let directory = Directory { stationd: Some(path), ..Directory::default() };
    let mut ubbnode = Ubbnode::started(dir.path(), directory, None);
    ubbnode.says(b"N7LEM > ");
    ubbnode.is_told("MHU\n");
    let listed = ubbnode.says(b"\nN7LEM > ");
    assert_eq!(
        listed,
        "N7LEM > MHeard (UTC):\n  W1AW       pkt  Port=vhf0 2023-11-14 22:13:20\nN7LEM > "
    );
    drop(stationd);
    ubbnode.is_told("MHU\n");
    let refused = ubbnode.says(b"available.\nN7LEM > ");
    assert_eq!(refused, format!("{listed}The heard list is not available.\nN7LEM > "));
    ubbnode.is_told("BYE\n");
    assert!(ubbnode.ended().success());
}

fn stats_from(stationd: fn() -> tonic::transport::server::Router) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stationd.sock");
    let _stationd = Listening::on("stationd", UnixListener::bind(&path).unwrap(), stationd);
    let directory = Directory { stationd: Some(path), ..Directory::default() };
    let mut ubbnode = Ubbnode::started(dir.path(), directory, None);
    ubbnode.says(b"N7LEM > ");
    ubbnode.is_told("STATS\n");
    let said = ubbnode.says(b"\nN7LEM > ");
    ubbnode.is_told("BYE\n");
    assert!(ubbnode.ended().success());
    said
}

#[test]
fn a_session_shows_how_long_the_station_is_up_from_when_stationd_says_it_started() {
    let said = stats_from(|| {
        let started = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(76);
        heard::serving(Vec::new()).add_service(station::serving(Stats { started }))
    });
    assert!(said.starts_with("N7LEM > Uptime: 3d 4h"), "{said:?}");
}

#[test]
fn a_session_shows_that_the_uptime_is_unknown_when_stationd_does_not_give_it() {
    let said = stats_from(|| heard::serving(Vec::new()));
    assert!(said.starts_with("N7LEM > Uptime: unknown\nSession age: "), "{said:?}");
}

fn srp_answer(challenge: &str, password: &str) -> String {
    use rand::SeedableRng;
    let mut words = challenge.split_whitespace();
    let mut next = || hex::decode(words.next().unwrap()).unwrap();
    let (salt, b_pub) = (next(), next());
    let mut rng = rand::rngs::StdRng::seed_from_u64(2);
    let user = urf::station::testing::who("KZ2X");
    let client = userd_client::srp::ClientSession::new(&mut rng, &user, password.as_bytes());
    let a_pub = hex::encode(client.public_ephemeral());
    let (m1, _) = client.process_challenge(&salt, &b_pub).unwrap();
    format!("{a_pub} {}\n", hex::encode(m1))
}

#[test]
fn what_a_user_proves_and_changes_in_a_session_is_checked_and_kept_by_userd() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("userd.sock");
    let _userd =
        userd::test_util::listening(UnixListener::bind(&path).unwrap(), Path::new(":memory:"));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let users = {
        let _entered = runtime.enter();
        userd_client::Client::at(&urf::dial::Address::Unix(path.clone()))
    };
    let kz2x = urf::station::testing::who("KZ2X");
    runtime.block_on(users.auth.set_password(&kz2x, "s3cret")).unwrap();
    runtime.block_on(users.auth.grant(&kz2x, userd_client::auth::Role::Sysop)).unwrap();

    let directory = Directory { userd: Some(path), ..Directory::default() };
    let services = "services {\n    bbs {}\n}\n";
    let mut ubbnode = Ubbnode::offering(services, dir.path(), directory, None);
    ubbnode.says(b"N7LEM > ");
    ubbnode.is_told("PASSWORD\n");
    let said = ubbnode.says(b"\n");
    let (_, challenge) = said.split_once("SRP ").expect("a challenge");
    ubbnode.is_told(&srp_answer(challenge, "s3cret"));
    ubbnode.says(b"SRP OK ");
    ubbnode.says(b"\nOk\n");
    ubbnode.is_told("BBS\n");
    ubbnode.says(b"BBS> ");
    ubbnode.is_told("NAME Hiram\n");
    ubbnode.says(b"Name updated.\n");
    ubbnode.is_told("PASSWORD hunter2\n");
    ubbnode.says(b"Password updated.\n");

    let profile = runtime.block_on(users.profiles.get(&kz2x)).unwrap().unwrap();
    assert_eq!(profile.name, "Hiram");
    let logged_in =
        |password| runtime.block_on(users.auth.log_in("TEST", &kz2x, password)).unwrap();
    assert_eq!(
        logged_in("hunter2"),
        Ok(userd_client::auth::Login { roles: userd_client::auth::Role::Sysop.into() })
    );
    assert_eq!(logged_in("s3cret"), Err(userd_client::auth::Refused::WrongPassword));
}

#[test]
fn a_session_stationd_relays_places_its_calls_on_the_packetd_stationd_names() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (double, packetd) = Double::recording();
    packetd.identity_as(node_identity());
    packetd.netrom_circuits_as(Some(netrom_established()));
    let address = runtime.block_on(double::serve_at(double));
    let directory = Directory { packetd: Some(address), ..Directory::default() };
    let mut ubbnode = Ubbnode::started(dir.path(), directory, None);
    ubbnode.says(b"N7LEM > ");
    ubbnode.is_told("C N0CALL\n");
    let said = ubbnode.says(b"Connected\n");
    assert_eq!(said, "N7LEM > Connecting to N0CALL...\nConnected\n");
    assert_eq!(called_as(&packetd), ["KZ2X-8"]);
    drop(ubbnode.session);
    assert!(ended(&mut ubbnode.child).success());
}

fn called_as(packetd: &Recorder) -> Vec<String> {
    let dials = packetd.netrom_connects().into_iter().map(|connect| connect.dial.unwrap());
    dials.map(|dial| urf::netrom::wire::Dial::try_from(dial).unwrap().user.to_string()).collect()
}

struct HandedUbbnode {
    packetd: Recorder,
    child: Child,
    _runtime: tokio::runtime::Runtime,
    _serving: Serving,
    _dir: tempfile::TempDir,
}

impl HandedUbbnode {
    fn started(call: Option<HandedCall>, directory: Directory, number: Option<Number>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (double, packetd) = Double::recording();
        packetd.identity_as(node_identity());
        packetd.circuits_as(Some(ax25_established()));
        packetd.netrom_circuits_as(Some(netrom_established()));
        packetd.rose_circuits_as(Some(rose_established()));
        let connection = {
            let _runtime = runtime.enter();
            double::connection(double, call)
        };
        let mut command = command(dir.path(), number, "");
        command
            .env("URF_HANDED", "true")
            .stdin(Stdio::from(connection))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (child, _serving) = spawned(&mut command, directory);
        Self { packetd, child, _runtime: runtime, _serving, _dir: dir }
    }

    fn sends(&self, circuit: usize, expected: impl AsRef<[u8]>) {
        let expected = BStr::new(expected.as_ref());
        let deadline = Instant::now() + WITHIN;
        loop {
            let sent = self.packetd.written(circuit).concat();
            let sent = BStr::new(&sent);
            if sent.len() >= expected.len() {
                assert_eq!(sent, expected);
                return;
            }
            assert!(Instant::now() < deadline, "only {sent:?} of {expected:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn hears(&self, typed: &'static str) {
        self.packetd.send_on(0, bytes::Bytes::from_static(typed.as_bytes()));
    }

    fn ended(mut self) -> (ExitStatus, String, String) {
        let status = ended(&mut self.child);
        let (mut out, mut err) = (String::new(), String::new());
        self.child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
        self.child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
        (status, out, err)
    }
}

#[test]
fn a_call_handed_to_ubbnode_is_answered_and_its_session_is_on_the_circuit() {
    for call in
        [handed_ax25(ax25_caller()), handed_netrom(netrom_caller()), handed_rose(rose_caller())]
    {
        let ubbnode = HandedUbbnode::started(Some(call), Directory::default(), None);
        ubbnode.sends(0, "N7LEM > ");
        assert_eq!(ubbnode.packetd.answers().len(), 1);
        ubbnode.hears("BOGUSCMD\r");
        ubbnode.sends(0, "N7LEM > *** Unknown command: BOGUSCMD\rN7LEM > ");
        ubbnode.hears("BYE\r");
        ubbnode.sends(0, "N7LEM > *** Unknown command: BOGUSCMD\rN7LEM > 73 de N7LEM\r");
        let packetd = ubbnode.packetd.clone();
        let (status, out, err) = ubbnode.ended();
        assert!(status.success(), "{status:?}");
        assert_eq!((out.as_str(), err.as_str()), ("", ""));
        assert_eq!(packetd.disconnects(0), 1);
    }
}

#[test]
fn a_handed_session_ends_when_its_caller_disconnects() {
    let ubbnode =
        HandedUbbnode::started(Some(handed_ax25(ax25_caller())), Directory::default(), None);
    ubbnode.sends(0, "N7LEM > ");
    ubbnode.packetd.close(0);
    let (status, ..) = ubbnode.ended();
    assert!(status.success(), "{status:?}");
}

#[test]
fn a_descriptor_that_carries_no_call_is_an_error_ubbnode_reports() {
    let (status, out, err) = HandedUbbnode::started(None, Directory::default(), None).ended();
    assert_eq!(status.code(), Some(1));
    assert_eq!(
        (out.as_str(), err.as_str()),
        ("", "Error: packetd's answer does not parse: handed: is absent\n")
    );
}

fn observed(src: &str, dst: &str) -> wire::Event {
    use urf::monitor::wire::{Frame, How, Observed, Seen};
    use urf::station::testing::id;
    use urf_protocol::ax25::{ControlField, Pid, Poll, PollFinal, UnnumberedKind};
    wire::Event::Observed(Box::new(Observed {
        port: "vhf".parse::<urf::port::Name>().unwrap(),
        at: jiff::Timestamp::constant(45296, 0),
        how: How::Received(None),
        octets: bytes::Bytes::new(),
        frame: Frame::Ax25(Seen {
            frame: urf::monitor::Frame {
                src: id(src),
                dst: id(dst),
                via: Vec::new(),
                control: ControlField::U {
                    kind: UnnumberedKind::Ui,
                    poll_final: PollFinal::Poll(Poll::NoPoll),
                },
                pid: Some(Pid::NoLayer3),
                info: bytes::Bytes::from_static(b"hello"),
            },
            modulus_known: false,
        }),
    }))
}

const LISTENING: &str = "N7LEM > Listen mode ON for port(s): 1\rN7LEM > ";

fn listening(call: HandedCall) -> HandedUbbnode {
    let ubbnode = HandedUbbnode::started(Some(call), Directory::default(), None);
    ubbnode.sends(0, "N7LEM > ");
    testkit::wait::tried(WITHIN, || match ubbnode.packetd.watching() {
        0 => Err("ubbnode does not watch the monitor"),
        _ => Ok(()),
    })
    .unwrap();
    ubbnode.hears("LISTEN 1\r");
    ubbnode.sends(0, LISTENING);
    std::thread::sleep(Duration::from_millis(100));
    ubbnode
}

fn listens_and_is_not_shown_the_frames_between(call: HandedCall, local: &str, remote: &str) {
    let ubbnode = listening(call);
    ubbnode.packetd.observes(observed(remote, local));
    ubbnode.packetd.observes(observed(local, remote));
    ubbnode.packetd.observes(observed("G4KLX", "CQ"));
    let shown = "12:34:56 rx vhf  G4KLX>CQ  UI pid=F0 len=5\r    hello\r";
    ubbnode.sends(0, format!("{LISTENING}{shown}"));
}

#[test]
fn a_handed_session_that_listens_is_not_shown_the_frames_of_its_own_link() {
    listens_and_is_not_shown_the_frames_between(handed_ax25(ax25_caller()), "KZ2X-7", "W1AW-5");
}

#[test]
fn a_handed_netrom_session_that_listens_is_not_shown_the_frames_of_the_link_to_its_neighbor() {
    listens_and_is_not_shown_the_frames_between(handed_netrom(netrom_caller()), "KZ2X", "N0CALL");
}

#[test]
fn a_handed_netrom_session_that_listens_is_not_shown_the_link_its_circuit_moves_to() {
    let ubbnode = listening(handed_netrom(netrom_caller()));
    let through = urf::ax25::wire::NeighborLinked {
        neighbor: urf::station::testing::id("W7BBB"),
        ..netrom_established().through
    };
    ubbnode.packetd.netrom_goes_through(0, through);
    ubbnode.hears("LISTEN 1\r");
    let again = format!("{LISTENING}Listen mode ON for port(s): 1\rN7LEM > ");
    ubbnode.sends(0, &again);
    ubbnode.packetd.observes(observed("W7BBB", "KZ2X"));
    ubbnode.packetd.observes(observed("KZ2X", "W7BBB"));
    ubbnode.packetd.observes(observed("N0CALL", "KZ2X"));
    ubbnode.packetd.observes(observed("KZ2X", "N0CALL"));
    let shown = "12:34:56 rx vhf  N0CALL>KZ2X  UI pid=F0 len=5\r    hello\r\
                 12:34:56 rx vhf  KZ2X>N0CALL  UI pid=F0 len=5\r    hello\r";
    ubbnode.sends(0, format!("{again}{shown}"));
}

#[test]
fn a_handed_rose_session_that_listens_is_not_shown_the_frames_of_the_link_to_its_neighbor() {
    listens_and_is_not_shown_the_frames_between(handed_rose(rose_caller()), "KZ2X", "W1AW");
}

#[test]
fn a_handed_session_calls_on_the_client_its_own_call_came_on() {
    let ubbnode =
        HandedUbbnode::started(Some(handed_ax25(ax25_caller())), Directory::default(), None);
    ubbnode.sends(0, "N7LEM > ");
    ubbnode.hears("C N0CALL\r");
    ubbnode.sends(0, "N7LEM > Connecting to N0CALL...\rConnected\r");
    assert_eq!(called_as(&ubbnode.packetd), ["KZ2X-8"]);
    ubbnode.hears("hello\r");
    ubbnode.sends(1, "hello\r");
}

#[test]
fn what_a_handed_session_is_told_in_userd_is_sent_on_its_circuit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("userd.sock");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let sessions = runtime.block_on(userd_at(&path));
    let opened = runtime.block_on(sessions.open(&opening(Terminal::Program))).unwrap();
    let number = opened.seat.number();
    let directory = Directory { userd: Some(path), ..Directory::default() };
    let call = Some(handed_ax25(ax25_caller()));
    let ubbnode = HandedUbbnode::started(call, directory, Some(number));
    ubbnode.sends(0, "N7LEM > ");
    runtime.block_on(sessions.tell(number, b"\n*** W1AW: Tr\xE8s bien\n")).unwrap();
    ubbnode.sends(0, b"N7LEM > \r*** W1AW: Tr\xE8s bien\r");
}
