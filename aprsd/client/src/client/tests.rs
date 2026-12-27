// SPDX-License-Identifier: ISC

use aprs_api::aprs_server::{Aprs, AprsServer};
use tonic::{Request, Response, Status};

use super::{Client, Error};
use crate::Station;

fn record() -> aprs_api::StationRecord {
    aprs_api::StationRecord { id: "W1AW-9".into(), ..Default::default() }
}

fn unreadable() -> aprs_api::StationRecord {
    aprs_api::StationRecord {
        id: "N0BAD".into(),
        symbol: Some(aprs_api::Symbol { table: 256, code: u32::from(b'#') }),
        ..Default::default()
    }
}

fn station() -> Station {
    Station::new("W1AW-9", 0)
}

struct Daemon;

#[tonic::async_trait]
impl Aprs for Daemon {
    async fn stations(
        &self,
        _: Request<aprs_api::StationsRequest>,
    ) -> Result<Response<aprs_api::StationsReply>, Status> {
        Ok(Response::new(aprs_api::StationsReply { stations: vec![unreadable(), record()] }))
    }

    async fn station(
        &self,
        request: Request<aprs_api::StationRequest>,
    ) -> Result<Response<aprs_api::StationReply>, Status> {
        let station = match request.into_inner().call.as_str() {
            "W1AW-9" => Some(record()),
            "N0BAD" => Some(unreadable()),
            _ => None,
        };
        Ok(Response::new(aprs_api::StationReply { station }))
    }

    async fn messages_pending(
        &self,
        _: Request<aprs_api::MessagesPendingRequest>,
    ) -> Result<Response<aprs_api::MessagesPendingReply>, Status> {
        Ok(Response::new(aprs_api::MessagesPendingReply { pending: 2 }))
    }

    async fn send_message(
        &self,
        request: Request<aprs_api::SendMessageRequest>,
    ) -> Result<Response<aprs_api::SendMessageReply>, Status> {
        let aprs_api::SendMessageRequest { addressee, text } = request.into_inner();
        match addressee.as_str() {
            "W1AW" => Err(Status::failed_precondition("aprsd is configured to receive only")),
            "W2XX" => Err(Status::unavailable("the APRS task is gone")),
            "W3XX" => Err(Status::unimplemented("no messages")),
            _ => Ok(Response::new(aprs_api::SendMessageReply {
                number: format!("{addressee} {}", text.escape_ascii()),
            })),
        }
    }

    async fn kill_object(
        &self,
        request: Request<aprs_api::KillObjectRequest>,
    ) -> Result<Response<aprs_api::KillObjectReply>, Status> {
        Ok(Response::new(aprs_api::KillObjectReply {
            killed: request.into_inner().name == b"LEMFEST",
        }))
    }
}

async fn serve() -> Client {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(AprsServer::new(Daemon))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)),
    );
    Client::connect(&at.into())
}

#[tokio::test]
async fn the_client_asks_the_daemon_each_question() {
    let client = serve().await;
    assert_eq!(client.stations().await, Ok(vec![station()]));
    assert_eq!(client.station("W1AW-9").await, Ok(Some(station())));
    assert_eq!(client.station("N0CALL").await, Ok(None));
    assert_eq!(client.messages_pending().await, Ok(2));
    assert_eq!(
        client.send_message("N7LEM".into(), b"Tr\xE8s bien").await,
        Ok("N7LEM Tr\\xe8s bien".into())
    );
    assert_eq!(client.kill_object("LEMFEST").await, Ok(true));
    assert_eq!(client.kill_object("NOSUCH").await, Ok(false));
}

#[tokio::test]
async fn the_client_drops_a_station_it_cannot_read() {
    let client = serve().await;
    assert_eq!(client.stations().await, Ok(vec![station()]));
    assert_eq!(client.station("N0BAD").await, Ok(None));
}

#[tokio::test]
async fn the_client_says_why_a_message_was_refused() {
    let client = serve().await;
    let refused = async |to: &str| client.send_message(to.into(), "hi").await.unwrap_err();
    assert_eq!(refused("W1AW").await, Error::ReceiveOnly);
    assert_eq!(refused("W2XX").await, Error::Gone);
    assert_eq!(refused("W3XX").await, Error::Refused("no messages".to_owned()));
}

#[test]
fn an_error_says_what_the_daemon_answered() {
    assert_eq!(Error::Gone.to_string(), "the APRS daemon is gone");
    assert_eq!(Error::ReceiveOnly.to_string(), "the APRS daemon is configured to receive only");
    assert_eq!(
        Error::Refused("no messages".to_owned()).to_string(),
        "the APRS daemon refused: no messages"
    );
}

#[tokio::test]
async fn a_daemon_that_is_not_there_is_gone() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    drop(listener);
    let client = Client::connect(&at.into());
    assert_eq!(client.stations().await, Err(Error::Gone));
    assert_eq!(client.station("W1AW-9").await, Err(Error::Gone));
    assert_eq!(client.messages_pending().await, Err(Error::Gone));
    assert_eq!(client.send_message("N7LEM".into(), "hi").await, Err(Error::Gone));
    assert_eq!(client.kill_object("LEMFEST").await, Err(Error::Gone));
}
