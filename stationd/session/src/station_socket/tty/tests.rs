// SPDX-License-Identifier: ISC

use std::process::Command;

use proptest::prelude::*;
use proptest::sample::select;

use super::*;
use urf::stationd::{self, Socket};

const CHILD: &str = "URF_STATION_SOCKET_CHILD";
const TEST: &str =
    "station_socket::tty::tests::a_child_reaches_stationd_over_the_socket_it_inherits";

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

    async fn set_keys(
        &self,
        request: tonic::Request<v1::SetKeysRequest>,
    ) -> Result<tonic::Response<v1::Applied>, tonic::Status> {
        let request = request.into_inner();
        assert_eq!(request.keys(), v1::Keys::Unix);
        Ok(tonic::Response::new(v1::Applied { input: request.output + 200, partial_line: 5 }))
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
    assert!(matches!(Socket::inherited().await, Err(Error::Taken)));
    let mut tty = Tty::new(socket.channel());
    eprintln!("{:?}", tty.get().await.unwrap());
    eprintln!("{:?}", tty.set_mode(Mode::Raw, Written(20)).await.unwrap());
    eprintln!("{:?}", tty.set_keys(Keys::Unix, Written(20)).await.unwrap());
    let refused = tty.set_echo(None, Written(20)).await.unwrap_err();
    let Error::Status(status) = refused else { panic!("{refused:?}") };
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
    stationd::pass(theirs.into(), &mut command).unwrap();
    let child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(command);
    let child = tokio::task::spawn_blocking(move || child.wait_with_output());
    let server = tokio::spawn(stationd::testing::serve_station(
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
            "Applied { read: 220, partial_line: 5 }",
            "FailedPrecondition",
        ]
    );
}

fn terminal() -> impl Strategy<Value = Terminal> {
    (
        select(vec![Mode::Cooked, Mode::Raw]),
        select(vec![None, Some(EchoPolicy::Character), Some(EchoPolicy::Line)]),
        select(vec![LineEnding::Cr, LineEnding::Lf, LineEnding::CrLf]),
        select(vec![Charset::Ascii, Charset::Utf8]),
        any::<u64>(),
        any::<u64>(),
    )
        .prop_map(|(mode, echo, line_ending, charset, delivered, written)| Terminal {
            mode,
            echo,
            line_ending,
            charset,
            delivered: Delivered(delivered),
            written: Written(written),
        })
}

#[test]
fn the_keys_that_end_a_read_come_back_and_an_unspecified_set_is_refused() {
    assert_eq!(read_keys(keys(Keys::None)), Some(Keys::None));
    assert_eq!(read_keys(keys(Keys::Unix)), Some(Keys::Unix));
    assert_eq!(read_keys(v1::Keys::Unspecified), None);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn the_answer_to_a_change_comes_back(read in any::<u64>(), partial_line in any::<u64>()) {
        let applied = Applied { read, partial_line };
        prop_assert_eq!(read_applied(super::applied(applied)), applied);
    }

    #[test]
    fn a_terminal_comes_back(terminal in terminal()) {
        prop_assert_eq!(Terminal::try_from(v1::Terminal::from(terminal)).ok(), Some(terminal));
    }

    #[test]
    fn any_terminal_parses_or_is_refused(
        (mode, echo, line_ending, charset) in (-1i32..6, -1i32..6, -1i32..6, -1i32..6),
        (input, output) in any::<(u64, u64)>(),
    ) {
        let wire = v1::Terminal { mode, echo, line_ending, charset, input, output };
        let named = (1..=2).contains(&mode)
            && (1..=3).contains(&echo)
            && (1..=3).contains(&line_ending)
            && (1..=2).contains(&charset);
        let back = Terminal::try_from(wire).ok().map(v1::Terminal::from);
        prop_assert_eq!(back, named.then_some(wire));
    }
}
