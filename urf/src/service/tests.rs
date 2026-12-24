// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use station_api::v1;
use tonic::transport::Server;
use tonic::{Request, Response, Status};

use super::testing::Stationd;
use super::{Inherited, Program, Service, pass, passing, stanza};
use crate::dial::Address;
use crate::handover::Record;
use crate::kdl::kdl_str;
use crate::station::Socket;
use crate::station::lookup;

const CHILD: &str = "URF_SERVICE_CHILD";
const TEST: &str = "service::tests::a_service_answers_on_the_socket_it_is_given_until_it_is_told_to_stop_or_stationd_goes";
const PASSED_TEST: &str =
    "service::tests::a_service_that_takes_descriptors_is_passed_each_with_what_it_is_for";
const PROGRAM_TEST: &str = "service::tests::a_program_with_no_socket_of_its_own_reads_its_block_and_runs_until_told_to_stop_or_stationd_goes";
const SAID: &str = "URF_SERVICE_SAID";
const WITHIN: Duration = Duration::from_secs(20);

struct Answers(String);

#[tonic::async_trait]
impl v1::lookup_server::Lookup for Answers {
    async fn find(&self, _: Request<v1::FindRequest>) -> Result<Response<v1::FindReply>, Status> {
        Ok(Response::new(v1::FindReply { address: self.0.clone() }))
    }
}

fn answering(address: String) -> tonic::transport::server::Router {
    Server::builder().add_service(v1::lookup_server::LookupServer::new(Answers(address)))
}

async fn as_service() {
    let service = Service::started("testd").await.unwrap();
    let chatd = service.station.lookup().find(lookup::Service::Chatd).await.unwrap();
    let motto = kdl_str(&service.stanza, "motto").unwrap().unwrap();
    service.serve(answering(format!("{chatd}/{motto}"))).await.unwrap();
}

async fn as_a_service_that_takes_descriptors() {
    let service = Service::started("testd").await.unwrap();
    let mut passed = service.passed().unwrap();
    assert!(matches!(service.passed(), Err(super::Error::Taken)));
    let open = "for n in 3 4 5; do [ -e /dev/fd/$n ] && echo $n; done; true";
    let started = Command::new("/bin/sh").args(["-c", open]).output().unwrap();
    assert_eq!(String::from_utf8(started.stdout).unwrap(), "");
    tokio::spawn(async move {
        while let Some(Record { number, connection }) = passed.next().await {
            UnixStream::from(connection).write_all(&number.to_be_bytes()).unwrap();
        }
    });
    service.serve(answering("unix:/testd.sock".into())).await.unwrap();
}

struct Started {
    child: Child,
    stationd: tokio::runtime::Runtime,
    path: PathBuf,
    _listener: UnixListener,
}

fn start(test: &str, directory: &Path, passed: Option<OwnedFd>) -> Started {
    let path = directory.join("testd.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let (ours, theirs) = UnixStream::pair().unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([test, "--exact", "--nocapture", "--test-threads", "1"])
        .env(CHILD, "1")
        .stdin(Stdio::piped());
    let inherited = Inherited {
        station: theirs.into(),
        listener: Some(listener.try_clone().unwrap().into()),
        passed,
    };
    pass(inherited, &mut command).unwrap();
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"testd {\n    motto \"QRP\"\n}\n").unwrap();
    let stationd = tokio::runtime::Runtime::new().unwrap();
    stationd
        .spawn(crate::station::testing::serve_station(answering("unix:/chatd.sock".into()), ours));
    Started { child, stationd, path, _listener: listener }
}

async fn asked(path: &Path) -> Address {
    let stream = tokio::net::UnixStream::connect(path).await.unwrap();
    let socket = Socket::over(stream.into_std().unwrap().into()).await.unwrap();
    let find = socket.lookup();
    let answer = tokio::time::timeout(WITHIN, find.find(lookup::Service::Userd)).await;
    answer.expect("an answer in time").unwrap()
}

async fn ended(mut child: Child) -> std::process::ExitStatus {
    let deadline = tokio::time::Instant::now() + WITHIN;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if tokio::time::Instant::now() > deadline {
            child.kill().unwrap();
            panic!("the service did not stop");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_service_answers_on_the_socket_it_is_given_until_it_is_told_to_stop_or_stationd_goes() {
    if std::env::var_os(CHILD).is_some() {
        return as_service().await;
    }
    let expected = Address::Unix("/chatd.sock/QRP".into());

    let directory = tempfile::tempdir().unwrap();
    let told = start(TEST, directory.path(), None);
    assert_eq!(asked(&told.path).await, expected);
    let pid = rustix::process::Pid::from_child(&told.child);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert!(ended(told.child).await.success(), "a service told to stop");
    told.stationd.shutdown_background();

    let directory = tempfile::tempdir().unwrap();
    let left = start(TEST, directory.path(), None);
    assert_eq!(asked(&left.path).await, expected);
    left.stationd.shutdown_background();
    assert!(ended(left.child).await.success(), "a service whose stationd has gone");
}

#[tokio::test]
async fn a_service_that_takes_descriptors_is_passed_each_with_what_it_is_for() {
    if std::env::var_os(CHILD).is_some() {
        return as_a_service_that_takes_descriptors().await;
    }
    let directory = tempfile::tempdir().unwrap();
    let (passer, taken) = passing::pair().unwrap();
    let started = start(PASSED_TEST, directory.path(), Some(taken));
    for number in [7, 8] {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(WITHIN)).unwrap();
        passer.pass(number, theirs.as_fd()).unwrap();
        drop(theirs);
        let mut heard = Vec::new();
        ours.read_to_end(&mut heard).unwrap();
        assert_eq!(heard, number.to_be_bytes());
    }
    started.stationd.shutdown_background();
    assert!(ended(started.child).await.success(), "a service whose stationd has gone");
}

async fn as_a_program_with_no_socket() {
    let mut program = Program::started("testd").await.unwrap();
    let packetd = program.station.lookup().find(lookup::Service::Packetd).await.unwrap();
    let motto = kdl_str(&program.stanza, "motto").unwrap().unwrap();
    std::fs::write(std::env::var_os(SAID).unwrap(), format!("{packetd} {motto}\n")).unwrap();
    program.told_to_stop().await;
}

async fn start_program(directory: &Path) -> (Child, Stationd) {
    let said = directory.join("said");
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([PROGRAM_TEST, "--exact", "--nocapture", "--test-threads", "1"])
        .env(CHILD, "1")
        .env(SAID, &said);
    let packetd = Address::Unix("/run/packetd.sock".into());
    let stationd = Stationd::starting(&mut command, "testd {\n    motto \"QRP\"\n}\n", packetd);
    let child = command.spawn().unwrap();
    let deadline = tokio::time::Instant::now() + WITHIN;
    while std::fs::read_to_string(&said).unwrap_or_default() != "unix:/run/packetd.sock QRP\n" {
        assert!(tokio::time::Instant::now() < deadline, "the program never said what it was given");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (child, stationd)
}

#[tokio::test]
async fn a_program_with_no_socket_of_its_own_reads_its_block_and_runs_until_told_to_stop_or_stationd_goes()
 {
    if std::env::var_os(CHILD).is_some() {
        return as_a_program_with_no_socket().await;
    }
    let directory = tempfile::tempdir().unwrap();
    let (told, _stationd) = start_program(directory.path()).await;
    let pid = rustix::process::Pid::from_child(&told);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert!(ended(told).await.success(), "a program told to stop");

    let directory = tempfile::tempdir().unwrap();
    let (left, stationd) = start_program(directory.path()).await;
    drop(stationd);
    assert!(ended(left).await.success(), "a program whose stationd has gone");
}

#[test]
fn the_stanza_is_the_contents_of_the_services_own_block() {
    let motto = |text| kdl_str(&stanza("testd", text).unwrap(), "motto").unwrap();
    assert_eq!(motto("testd { motto \"QRP\" }").as_deref(), Some("QRP"));
    assert_eq!(motto("testd {\n}\n"), None);
    assert_eq!(motto(""), None);
}

#[test]
fn a_stanza_that_is_not_kdl_is_refused() {
    assert!(matches!(stanza("testd", "testd {"), Err(crate::kdl::Error::Kdl(_))));
}

#[tokio::test]
async fn a_service_that_does_not_exist_is_an_error_when_its_descriptors_were_free() {
    let directory = tempfile::tempdir().unwrap();
    let listener = UnixListener::bind(directory.path().join("testd.sock")).unwrap();
    let (_ours, theirs) = UnixStream::pair().unwrap();
    let mut command = Command::new("/no/such/program");
    let (_passer, taken) = passing::pair().unwrap();
    let inherited =
        Inherited { station: theirs.into(), listener: Some(listener.into()), passed: Some(taken) };
    pass(inherited, &mut command).unwrap();
    let error = command.spawn().unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}
