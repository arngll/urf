// SPDX-License-Identifier: ISC

use std::process::Command;

use station_api::v1;

use super::Socket;

const CHILD: &str = "URF_STATION_SOCKET_CHILD";
const TEST: &str = "stationd::tests::a_child_reaches_stationd_over_the_socket_it_inherits";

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
        let input = request.into_inner().output + 100;
        Ok(tonic::Response::new(v1::Applied { input, partial_line: 4 }))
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
    let mut tty = socket.tty();
    eprintln!("{:?}", tty.get().await.unwrap());
    eprintln!("{:?}", tty.set_mode(urf_term::Mode::Raw, super::tty::Written(20)).await.unwrap());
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
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([TEST, "--exact", "--nocapture", "--test-threads", "1"]).env(CHILD, "1");
    super::pass(theirs.into(), &mut command).unwrap();
    let child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(command);
    let child = tokio::task::spawn_blocking(move || child.wait_with_output());
    let server = tokio::spawn(crate::stationd::testing::serve_station(
        tonic::transport::Server::builder().add_service(v1::tty_server::TtyServer::new(Discipline)),
        ours,
    ));
    let output = child.await.unwrap().unwrap();
    server.abort();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let printed = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        printed.lines().collect::<Vec<_>>(),
        [
            "Terminal { mode: Cooked, echo: Some(Character), line_ending: CrLf, charset: Ascii, \
             delivered: Delivered(3), written: Written(11) }",
            "Applied { read: 120, partial_line: 4 }",
            "FailedPrecondition",
        ]
    );
}

#[test]
fn a_program_that_does_not_exist_is_an_error_when_descriptor_3_was_free() {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let socket = rustix::io::fcntl_dupfd_cloexec(&theirs, 16).unwrap();
    drop((ours, theirs));
    let mut command = Command::new("/no/such/program");
    super::pass(socket, &mut command).unwrap();
    let error = command.spawn().unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}
