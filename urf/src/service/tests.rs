// SPDX-License-Identifier: ISC

use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use station_api::v1;
use tonic::transport::Server;
use tonic::{Request, Response, Status};

use super::{Service, pass, stanza};
use crate::dial::Address;
use crate::kdl::kdl_str;
use crate::station::Socket;
use crate::station::lookup;

const CHILD: &str = "URF_SERVICE_CHILD";
const TEST: &str = "service::tests::a_service_answers_on_the_socket_it_is_given_until_it_is_told_to_stop_or_stationd_goes";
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

struct Started {
    child: Child,
    stationd: tokio::runtime::Runtime,
    path: PathBuf,
    _listener: UnixListener,
}

fn start(directory: &Path) -> Started {
    let path = directory.join("testd.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let (ours, theirs) = UnixStream::pair().unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([TEST, "--exact", "--nocapture", "--test-threads", "1"])
        .env(CHILD, "1")
        .stdin(Stdio::piped());
    let inherited = OwnedFd::from(listener.try_clone().unwrap());
    pass(theirs.into(), inherited, &mut command).unwrap();
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"testd {\n    motto \"QRP\"\n}\n").unwrap();
    let stationd = tokio::runtime::Runtime::new().unwrap();
    stationd.spawn(crate::test_util::serve_station(answering("unix:/chatd.sock".into()), ours));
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
    let told = start(directory.path());
    assert_eq!(asked(&told.path).await, expected);
    let pid = rustix::process::Pid::from_child(&told.child);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert!(ended(told.child).await.success(), "a service told to stop");
    told.stationd.shutdown_background();

    let directory = tempfile::tempdir().unwrap();
    let left = start(directory.path());
    assert_eq!(asked(&left.path).await, expected);
    left.stationd.shutdown_background();
    assert!(ended(left.child).await.success(), "a service whose stationd has gone");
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

#[test]
fn a_service_that_does_not_exist_is_an_error_when_its_descriptors_were_free() {
    let directory = tempfile::tempdir().unwrap();
    let listener = UnixListener::bind(directory.path().join("testd.sock")).unwrap();
    let (_ours, theirs) = UnixStream::pair().unwrap();
    let mut command = Command::new("/no/such/program");
    pass(theirs.into(), listener.into(), &mut command).unwrap();
    let error = command.spawn().unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}
