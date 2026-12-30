// SPDX-License-Identifier: ISC

use station_api::v1;
use tonic::Code;

use super::Directory;
use urf::dial::Address;
use urf::stationd::lookup::Service;

async fn asking(directory: Directory) -> urf::stationd::Socket {
    urf::stationd::testing::station_socket(
        tonic::transport::Server::builder()
            .add_service(v1::lookup_server::LookupServer::new(directory)),
    )
    .await
}

fn refused<T: std::fmt::Debug>(answer: Result<T, urf::stationd::Error>) -> (Code, String) {
    match answer {
        Err(urf::stationd::Error::Status(status)) => (status.code(), status.message().to_owned()),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_service_the_station_runs_is_found_and_another_is_refused_by_name() {
    let userd = Address::Unix("/run/urf/userd.sock".into());
    let packetd: Address = "http://127.0.0.1:50052".parse().unwrap();
    let directory =
        [(Service::Userd, userd.clone()), (Service::Packetd, packetd.clone())].into_iter();
    let lookup = asking(directory.collect()).await.lookup();
    assert_eq!(lookup.find(Service::Userd).await.unwrap(), userd);
    assert_eq!(lookup.find(Service::Packetd).await.unwrap(), packetd);
    assert_eq!(
        refused(lookup.find(Service::Messagesd).await),
        (Code::NotFound, "this station does not run messagesd".to_owned())
    );
    assert_eq!(
        refused(lookup.find(Service::Chatd).await),
        (Code::NotFound, "this station does not run chatd".to_owned())
    );
}

#[tokio::test]
async fn a_program_can_ask_for_every_service_and_have_the_directory_that_answered() {
    let directory: Directory = [
        (Service::Userd, Address::Unix("/run/urf/userd.sock".into())),
        (Service::Messagesd, Address::Unix("/run/urf/messagesd.sock".into())),
        (Service::Packetd, "http://127.0.0.1:50052".parse().unwrap()),
        (Service::Webd, Address::Unix("/run/urf/webd.sock".into())),
        (Service::TtyLink, Address::Unix("/run/urf/ttylink.sock".into())),
        (Service::Stationd, Address::Unix("/run/urf/stationd.sock".into())),
    ]
    .into_iter()
    .collect();
    let lookup = asking(directory.clone()).await.lookup();
    assert_eq!(Directory::found_by(&lookup).await.unwrap(), directory);
}

#[tokio::test]
async fn a_directory_is_not_made_from_a_station_that_does_not_answer() {
    let socket = urf::stationd::testing::station_socket(
        tonic::transport::Server::builder().add_routes(tonic::service::Routes::default()),
    )
    .await;
    let (code, _) = refused(Directory::found_by(&socket.lookup()).await);
    assert_eq!(code, Code::Unimplemented);
}

#[tokio::test]
async fn a_program_given_the_directory_is_answered_lookups_and_nothing_else() {
    let userd = Address::Unix("/run/urf/userd.sock".into());
    let directory: Directory = [(Service::Userd, userd.clone())].into_iter().collect();
    let (socket, _ended) = directory.serve().unwrap();
    let socket = urf::stationd::Socket::over(socket.into()).await.unwrap();
    assert_eq!(socket.lookup().find(Service::Userd).await.unwrap(), userd);
    let mut station = v1::station_client::StationClient::new(socket.channel());
    let status = station.stats(v1::StatsRequest {}).await.unwrap_err();
    assert_eq!(status.code(), Code::Unimplemented);
}

#[tokio::test]
async fn a_request_that_names_no_service_is_refused() {
    let socket = asking(Directory::default()).await;
    let mut client = v1::lookup_client::LookupClient::new(socket.channel());
    for service in [0, 99] {
        let status = client.find(v1::FindRequest { service }).await.unwrap_err();
        assert_eq!(
            (status.code(), status.message()),
            (Code::InvalidArgument, "the request names no service")
        );
    }
}
