// SPDX-License-Identifier: ISC

use messagesd_client::message::Requester;
use messagesd_client::{Error, Refusal};
use station_api::v1::lookup_server::LookupServer;

use super::*;
use stationd_session::station_socket::Directory;
use urf::dial::Address;
use urf::station::testing::who;
use urf::stationd::testing::station_socket;
use urf_mail::message;

async fn lookup(running: impl IntoIterator<Item = (Service, Address)>) -> Lookup {
    let directory: Directory = running.into_iter().collect();
    let router = tonic::transport::Server::builder().add_service(LookupServer::new(directory));
    station_socket(router).await.lookup()
}

fn listener(dir: &tempfile::TempDir) -> (std::os::unix::net::UnixListener, Address) {
    let path = dir.path().join("service.sock");
    (std::os::unix::net::UnixListener::bind(&path).unwrap(), Address::Unix(path))
}

const IN_MEMORY: &str = ":memory:";

#[tokio::test]
async fn userd_is_found_by_asking_stationd_and_logs_a_user_in() {
    let dir = tempfile::tempdir().unwrap();
    let (listener, address) = listener(&dir);
    let _running = ::userd::test_util::listening(listener, IN_MEMORY.as_ref());
    let users = userd(&lookup([(Service::Userd, address)]).await).await.unwrap();
    users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    assert!(users.auth.log_in("test", &who("K1ABC"), "hunter2").await.unwrap().is_ok());
}

#[tokio::test]
async fn messagesd_is_found_by_asking_stationd_and_is_called_there() {
    let dir = tempfile::tempdir().unwrap();
    let (listener, address) = listener(&dir);
    let _running = ::messagesd::test_util::listening(listener, IN_MEMORY.as_ref());
    let messagesd = messagesd(&lookup([(Service::Messagesd, address)]).await).await.unwrap();
    let header = messagesd.messages.get_header(message::Id(1), Requester::Station).await;
    assert!(matches!(header, Err(Error::Refused(Refusal::NotFound(message::Id(1))))), "{header:?}");
}

#[tokio::test]
async fn a_service_the_station_does_not_run_is_not_found() {
    let lookup = lookup([]).await;
    let users = userd(&lookup).await.err();
    assert!(matches!(users, Some(Away::NotFound { service: Service::Userd, .. })));
    let messages = messagesd(&lookup).await.err();
    assert!(matches!(messages, Some(Away::NotFound { service: Service::Messagesd, .. })));
}

#[tokio::test]
async fn a_service_with_nobody_at_its_address_does_not_answer() {
    let nobody = || Address::Unix("/nonexistent/service.sock".into());
    let lookup = lookup([(Service::Userd, nobody()), (Service::Messagesd, nobody())]).await;
    let users = userd(&lookup).await.err();
    assert!(matches!(users, Some(Away::NoAnswer { service: Service::Userd, .. })));
    let messages = messagesd(&lookup).await.err();
    assert!(matches!(messages, Some(Away::NoAnswer { service: Service::Messagesd, .. })));
}

#[tokio::test(start_paused = true)]
async fn a_service_that_says_nothing_is_waited_for_five_seconds() {
    let asked = tokio::time::Instant::now();
    let silent = answered(Service::Messagesd, std::future::pending()).await.unwrap_err();
    assert_eq!(silent.to_string(), "messagesd has not answered in 5 s");
    assert_eq!(asked.elapsed(), std::time::Duration::from_secs(5));
}
