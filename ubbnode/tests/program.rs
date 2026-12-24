// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use messagesd::test_util::Listening;
use station_api::v1;
use tonic::transport::server::Router;

use urf::transport::Protocol;
use userd_client::sessions::{Number, Opening, Sessions};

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
        Ok(tonic::Response::new(v1::Applied { input: 0 }))
    }

    async fn set_echo(
        &self,
        _: tonic::Request<v1::SetEchoRequest>,
    ) -> Result<tonic::Response<v1::Applied>, tonic::Status> {
        Ok(tonic::Response::new(v1::Applied { input: 0 }))
    }

    async fn set_charset(
        &self,
        _: tonic::Request<v1::SetCharsetRequest>,
    ) -> Result<tonic::Response<v1::Applied>, tonic::Status> {
        Ok(tonic::Response::new(v1::Applied { input: 0 }))
    }

    async fn drain(
        &self,
        _: tonic::Request<v1::DrainRequest>,
    ) -> Result<tonic::Response<v1::DrainReply>, tonic::Status> {
        Ok(tonic::Response::new(v1::DrainReply {}))
    }
}

struct Directory {
    userd: PathBuf,
    messagesd: PathBuf,
}

impl Directory {
    fn of(dir: &Path) -> Self {
        Self { userd: dir.join("userd.sock"), messagesd: dir.join("messagesd.sock") }
    }
}

#[tonic::async_trait]
impl v1::lookup_server::Lookup for Directory {
    async fn find(
        &self,
        request: tonic::Request<v1::FindRequest>,
    ) -> Result<tonic::Response<v1::FindReply>, tonic::Status> {
        let path = match request.into_inner().service() {
            v1::Service::Userd => &self.userd,
            v1::Service::Messagesd => &self.messagesd,
            other => return Err(tonic::Status::not_found(other.as_str_name())),
        };
        let address = urf::dial::Address::Unix(path.clone()).to_string();
        Ok(tonic::Response::new(v1::FindReply { address }))
    }
}

fn station(dir: &Path) -> tonic::transport::server::Router {
    tonic::transport::Server::builder()
        .add_service(v1::tty_server::TtyServer::new(Discipline))
        .add_service(v1::lookup_server::LookupServer::new(Directory::of(dir)))
}

struct Ubbnode {
    session: UnixStream,
    heard: Vec<u8>,
    child: Child,
    _serving: std::thread::JoinHandle<()>,
    _messagesd: Listening,
}

impl Ubbnode {
    fn started(dir: &Path, station: Router, number: Option<Number>) -> Self {
        let config = dir.join("station.kdl");
        std::fs::write(
            &config,
            format!(
                "station {{\n    id \"N7LEM\"\n    storage \"{}\"\n}}\n",
                dir.join("data").display()
            ),
        )
        .unwrap();
        let messagesd = UnixListener::bind(Directory::of(dir).messagesd).unwrap();
        let _messagesd = Listening::on(messagesd, Path::new(":memory:"));
        let (session, theirs) = UnixStream::pair().unwrap();
        let (ours, station_theirs) = UnixStream::pair().unwrap();
        let theirs = OwnedFd::from(theirs);
        let mut command = Command::new(Path::new(env!("CARGO_BIN_EXE_ubbnode")));
        command
            .arg("node")
            .env("URF_REMOTE_USER", "KZ2X-7")
            .env("URF_PROTOCOL", "AX.25")
            .env("URF_CONFIG", &config)
            .env_remove("URF_SESSION")
            .env_remove("URF_AUTHENTICATED")
            .envs(number.map(|number| ("URF_SESSION", number.to_string())))
            .stdin(Stdio::from(theirs.try_clone().unwrap()))
            .stdout(Stdio::from(theirs.try_clone().unwrap()))
            .stderr(Stdio::from(theirs));
        urf::station::pass(station_theirs.into(), &mut command).unwrap();
        let child = command.spawn().unwrap();
        let _serving = std::thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(urf::test_util::serve_station(station, ours));
        });
        Self { session, heard: Vec::new(), child, _serving, _messagesd }
    }

    fn says(&mut self, needle: &[u8]) -> String {
        until(&mut self.session, &mut self.heard, needle);
        String::from_utf8_lossy(&self.heard).into_owned()
    }

    fn is_told(&mut self, line: &str) {
        self.session.write_all(line.as_bytes()).unwrap();
    }

    fn ended(mut self) -> ExitStatus {
        let deadline = Instant::now() + WITHIN;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "ubbnode did not end after BYE");
            std::thread::sleep(Duration::from_millis(50));
        }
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

#[test]
fn ubbnode_runs_one_session_on_its_standard_input_and_output() {
    let dir = tempfile::tempdir().unwrap();
    let mut ubbnode = Ubbnode::started(dir.path(), station(dir.path()), None);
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
    tokio::spawn(userd::router().serve_with_incoming(incoming));
    Sessions::at(&urf::dial::Address::Unix(path.to_owned()))
}

#[test]
fn ubbnode_finds_userd_through_stationd_and_says_there_what_its_session_is_doing() {
    let dir = tempfile::tempdir().unwrap();
    let path = Directory::of(dir.path()).userd;
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let sessions = runtime.block_on(userd_at(&path));
    let opening = Opening {
        number: None,
        caller: urf::types::station::Id::parse("KZ2X-7").unwrap(),
        protocol: Protocol::Ax25,
        service: "node".to_owned(),
        pid: None,
        since: jiff::Timestamp::now(),
        remote: None,
        port: None,
        terminal: userd_client::sessions::Terminal::Holder,
    };
    let opened = runtime.block_on(sessions.open(&opening)).unwrap();
    let mut ubbnode = Ubbnode::started(dir.path(), station(dir.path()), Some(opened.seat.number()));
    ubbnode.says(b"N7LEM > ");
    ubbnode.is_told("USERS\n");
    let said = ubbnode.says(b"\nN7LEM > ");
    let listed = runtime.block_on(sessions.list()).unwrap();
    ubbnode.is_told("BYE\n");
    assert!(ubbnode.ended().success());

    let shown: Vec<&str> = said.lines().collect();
    assert_eq!(shown[0], "N7LEM > Sessions: 1");
    assert!(shown[1].starts_with("  KZ2X-7 (AX.25) "), "{said:?}");
    assert_eq!(listed[0].doing.as_deref(), Some("node"));
}
