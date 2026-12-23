// SPDX-License-Identifier: ISC

use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;

use station_api::v1;

use super::Socket;

const CHILD: &str = "URF_STATION_SOCKET_CHILD";
const TEST: &str = "station::tests::a_child_reaches_stationd_over_the_socket_it_inherits";

struct Table;

#[tonic::async_trait]
impl v1::sessions_server::Sessions for Table {
    async fn list(
        &self,
        _: tonic::Request<v1::ListRequest>,
    ) -> Result<tonic::Response<v1::ListReply>, tonic::Status> {
        Ok(tonic::Response::new(v1::ListReply {
            sessions: vec![v1::Session {
                number: 7,
                caller: "KZ2X-7".into(),
                protocol: v1::Protocol::Ax25.into(),
                service: "NODE".into(),
                pid: 4242,
                since: Some(prost_types::Timestamp { seconds: 1_760_000_000, nanos: 0 }),
                remote: String::new(),
                port: "vhf0".into(),
                doing: "BBS".into(),
                placed: Some(v1::Placed {
                    protocol: v1::Protocol::Netrom.into(),
                    called: "N7LEM".into(),
                    port: String::new(),
                }),
            }],
        }))
    }

    async fn doing(
        &self,
        _: tonic::Request<v1::DoingRequest>,
    ) -> Result<tonic::Response<v1::DoingReply>, tonic::Status> {
        Ok(tonic::Response::new(v1::DoingReply {}))
    }

    async fn tell(
        &self,
        _: tonic::Request<v1::TellRequest>,
    ) -> Result<tonic::Response<v1::TellReply>, tonic::Status> {
        Ok(tonic::Response::new(v1::TellReply {}))
    }
}

struct Discipline;

#[tonic::async_trait]
impl v1::tty_server::Tty for Discipline {
    async fn get(
        &self,
        _: tonic::Request<v1::GetRequest>,
    ) -> Result<tonic::Response<v1::Terminal>, tonic::Status> {
        Ok(tonic::Response::new(v1::Terminal {
            mode: v1::Mode::Cooked.into(),
            echo: v1::Echo::Character.into(),
            line_ending: v1::LineEnding::Crlf.into(),
            charset: v1::Charset::Ascii.into(),
            input: 3,
            output: 11,
        }))
    }

    async fn set_mode(
        &self,
        request: tonic::Request<v1::SetModeRequest>,
    ) -> Result<tonic::Response<v1::Applied>, tonic::Status> {
        Ok(tonic::Response::new(v1::Applied { input: request.into_inner().output + 100 }))
    }

    async fn set_echo(
        &self,
        _: tonic::Request<v1::SetEchoRequest>,
    ) -> Result<tonic::Response<v1::Applied>, tonic::Status> {
        Err(tonic::Status::failed_precondition("a socket session has no discipline"))
    }

    async fn set_charset(
        &self,
        _: tonic::Request<v1::SetCharsetRequest>,
    ) -> Result<tonic::Response<v1::Applied>, tonic::Status> {
        Err(tonic::Status::failed_precondition("a socket session has no discipline"))
    }

    async fn drain(
        &self,
        _: tonic::Request<v1::DrainRequest>,
    ) -> Result<tonic::Response<v1::DrainReply>, tonic::Status> {
        Ok(tonic::Response::new(v1::DrainReply {}))
    }
}

async fn as_child() {
    let socket = Socket::inherited().await.unwrap();
    assert!(matches!(Socket::inherited().await, Err(super::Error::Taken)));
    for session in socket.sessions().list().await.unwrap() {
        eprintln!(
            "{} {} {} {} {} {} {} {} {}",
            session.number,
            session.caller,
            session.protocol,
            session.service,
            session.pid,
            session.since,
            session.port.map(|port| port.to_string()).unwrap_or_default(),
            session.doing.unwrap_or_default(),
            session.placed.map(|placed| placed.to_string()).unwrap_or_default(),
        );
    }
    let mut tty = socket.tty();
    eprintln!("{:?}", tty.get().await.unwrap());
    eprintln!("{:?}", tty.set_mode(crate::tty::Mode::Raw, super::tty::Written(20)).await.unwrap());
    let refused = tty.set_echo(None, super::tty::Written(20)).await.unwrap_err();
    let super::Error::Status(status) = refused else { panic!("{refused:?}") };
    eprintln!("{:?}", status.code());
}

#[tokio::test]
async fn a_child_reaches_stationd_over_the_socket_it_inherits() {
    if std::env::var_os(CHILD).is_some() {
        return as_child().await;
    }
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let theirs = OwnedFd::from(theirs);
    let raw = theirs.as_raw_fd();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([TEST, "--exact", "--nocapture", "--test-threads", "1"]).env(CHILD, "1");
    // SAFETY: The closure runs in the child between `fork` and `exec`, and only
    // calls `dup2` and `close`, which are safe there. `raw` is open, because we
    // drop `theirs` after `spawn`; the temporary `OwnedFd` closes the child's
    // copy once it has been duplicated. Nothing establishes that descriptor 3
    // is open or that we own it, but we use it only to name the descriptor that
    // `dup2` replaces, and we forget `three` without closing it.
    unsafe {
        command.pre_exec(move || {
            let mut three = OwnedFd::from_raw_fd(super::DESCRIPTOR);
            let duped = rustix::io::dup2(OwnedFd::from_raw_fd(raw).as_fd(), &mut three);
            std::mem::forget(three);
            duped.map_err(std::io::Error::from)
        });
    }
    let child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(theirs);
    let child = tokio::task::spawn_blocking(move || child.wait_with_output());
    let server = tokio::spawn(crate::test_util::serve_station(
        tonic::transport::Server::builder()
            .add_service(v1::sessions_server::SessionsServer::new(Table))
            .add_service(v1::tty_server::TtyServer::new(Discipline)),
        ours,
    ));
    let output = child.await.unwrap().unwrap();
    server.abort();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let printed = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        printed.lines().collect::<Vec<_>>(),
        [
            "7 KZ2X-7 AX.25 NODE 4242 2025-10-09T08:53:20Z vhf0 BBS N7LEM (NET/ROM)",
            "Terminal { mode: Cooked, echo: Some(Character), line_ending: CrLf, charset: Ascii, \
             delivered: Delivered(3), written: Written(11) }",
            "Delivered(120)",
            "FailedPrecondition",
        ]
    );
}

#[test]
fn every_protocol_crosses_the_station_socket_and_comes_back() {
    use crate::transport::Protocol;
    for protocol in [
        Protocol::Ax25,
        Protocol::Netrom,
        Protocol::Rose,
        Protocol::Telnet,
        Protocol::Ssh,
        Protocol::Sftp,
        Protocol::Http,
    ] {
        assert_eq!(Protocol::try_from(v1::Protocol::from(protocol)).unwrap(), protocol);
    }
    assert_eq!(v1::Protocol::from(Protocol::Sftp), v1::Protocol::Sftp);
    assert!(matches!(
        Protocol::try_from(v1::Protocol::Unspecified),
        Err(super::Error::Malformed("protocol"))
    ));
}
