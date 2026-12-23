// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use station_api::v1;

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

fn serve(station: std::os::unix::net::UnixStream) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(urf::test_util::serve_station(
            tonic::transport::Server::builder()
                .add_service(v1::tty_server::TtyServer::new(Discipline)),
            station,
        ));
    })
}

fn until(session: &mut std::os::unix::net::UnixStream, heard: &mut Vec<u8>, needle: &[u8]) {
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
    let config = dir.path().join("station.kdl");
    std::fs::write(
        &config,
        format!(
            "station {{\n    id \"N7LEM\"\n    storage \"{}\"\n}}\n",
            dir.path().join("data").display()
        ),
    )
    .unwrap();
    let (mut session, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let (station, station_theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let theirs = OwnedFd::from(theirs);
    let station_theirs = OwnedFd::from(station_theirs);
    let raw = station_theirs.as_raw_fd();
    let mut command = Command::new(Path::new(env!("CARGO_BIN_EXE_ubbnode")));
    command
        .arg("node")
        .env("URF_REMOTE_USER", "KZ2X-7")
        .env("URF_PROTOCOL", "AX.25")
        .env("URF_CONFIG", &config)
        .env_remove("URF_AUTHENTICATED")
        .stdin(Stdio::from(theirs.try_clone().unwrap()))
        .stdout(Stdio::from(theirs.try_clone().unwrap()))
        .stderr(Stdio::from(theirs));
    // SAFETY: The closure runs in the child between `fork` and `exec`, and only
    // calls `dup2`, which is safe there. `raw` is open, because we drop
    // `station_theirs` after `spawn`. Nothing establishes that descriptor 3 is
    // open or that we own it, but we use it only to name the descriptor that
    // `dup2` replaces, and we forget `three` without closing it.
    unsafe {
        command.pre_exec(move || {
            let mut three = OwnedFd::from_raw_fd(3);
            let duped =
                rustix::io::dup2(rustix::fd::BorrowedFd::borrow_raw(raw).as_fd(), &mut three);
            std::mem::forget(three);
            duped.map_err(std::io::Error::from)
        });
    }
    let mut child = command.spawn().unwrap();
    drop(station_theirs);
    drop(command);
    let _server = serve(station);

    let mut heard = Vec::new();
    until(&mut session, &mut heard, b"N7LEM > ");
    session.write_all(b"BOGUSCMD\n").unwrap();
    until(&mut session, &mut heard, b"BOGUSCMD\nN7LEM > ");
    let said = String::from_utf8_lossy(&heard).into_owned();
    session.write_all(b"BYE\n").unwrap();
    let deadline = Instant::now() + WITHIN;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "ubbnode did not end after BYE");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(said, "N7LEM > *** Unknown command: BOGUSCMD\nN7LEM > ");
    assert!(status.success(), "{status:?}");
}
