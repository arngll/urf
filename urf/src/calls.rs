// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixStream;
use std::time::Duration;

use tonic::transport::Channel;
use tonic::{ConnectError, Response, Status};

use crate::dial::{self, Address};

pub const WITHIN: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", said(.0))]
    Refused(Box<Status>),
    #[error("no reply within {0:?}")]
    NoReply(Duration),
}

impl Error {
    pub fn outcome_is_unknown(&self) -> bool {
        match self {
            Self::NoReply(_) => true,
            Self::Refused(status) => {
                let connected = !causes(status).any(|cause| cause.is::<ConnectError>());
                let sent_by_the_service = causes(status).next().is_none();
                connected && !sent_by_the_service
            }
        }
    }
}

fn causes(status: &Status) -> impl Iterator<Item = &(dyn std::error::Error + 'static)> {
    std::iter::successors(std::error::Error::source(status), |cause| cause.source())
}

fn said(status: &Status) -> String {
    match causes(status).last().map(ToString::to_string) {
        Some(cause) if cause != status.message() => format!("{}: {cause}", status.message()),
        Some(_) | None => status.message().to_owned(),
    }
}

#[derive(Clone)]
pub struct Calls {
    channel: Channel,
    within: Duration,
}

impl Calls {
    pub fn new(channel: Channel, within: Duration) -> Self {
        Self { channel, within }
    }

    pub fn at(address: &Address, within: Duration) -> Self {
        Self::new(dial::dial_lazy(address), within)
    }

    pub fn over(stream: UnixStream, within: Duration) -> std::io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self::new(dial::over(tokio::net::UnixStream::from_std(stream)?), within))
    }

    pub fn channel(&self) -> Channel {
        self.channel.clone()
    }

    pub async fn ask<T>(&self, call: impl Future<Output = Result<T, Status>>) -> Result<T, Error> {
        match tokio::time::timeout(self.within, call).await {
            Ok(answer) => answer.map_err(refused),
            Err(_) => Err(Error::NoReply(self.within)),
        }
    }

    pub async fn ask_without_limit<T>(
        &self,
        call: impl Future<Output = Result<T, Status>>,
    ) -> Result<T, Error> {
        call.await.map_err(refused)
    }
}

fn refused(status: Status) -> Error {
    Error::Refused(Box::new(status))
}

pub struct Service<C, E> {
    calls: Calls,
    client: C,
    failed: fn(Error) -> E,
}

impl<C: Clone, E> Clone for Service<C, E> {
    fn clone(&self) -> Self {
        Self { calls: self.calls.clone(), client: self.client.clone(), failed: self.failed }
    }
}

impl<C: Clone, E> Service<C, E> {
    pub fn new(calls: Calls, client: C, failed: fn(Error) -> E) -> Self {
        Self { calls, client, failed }
    }

    pub fn client(&self) -> C {
        self.client.clone()
    }

    pub async fn ask<T, F>(&self, call: impl FnOnce(C) -> F) -> Result<T, E>
    where
        F: Future<Output = Result<Response<T>, Status>>,
    {
        let reply = self.calls.ask(call(self.client())).await;
        reply.map(Response::into_inner).map_err(self.failed)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use station_api::v1;
    use station_api::v1::station_client::StationClient;
    use station_api::v1::station_server::{Station, StationServer};
    use tokio::sync::mpsc;
    use tonic::Request;
    use tonic::transport::Server;
    use tonic::transport::server::Router;

    use super::*;
    use crate::stationd::testing::serving::{self, Listening};

    const STARTED: v1::StartedReply =
        v1::StartedReply { at: Some(prost_types::Timestamp { seconds: 1_700_000_000, nanos: 0 }) };

    struct Started;

    #[tonic::async_trait]
    impl Station for Started {
        async fn started(
            &self,
            _: Request<v1::StartedRequest>,
        ) -> Result<Response<v1::StartedReply>, Status> {
            Ok(Response::new(STARTED))
        }

        async fn packetd_client(
            &self,
            _: Request<v1::PacketdClientRequest>,
        ) -> Result<Response<v1::PacketdClientReply>, Status> {
            Err(Status::unimplemented("the station says only when it started"))
        }
    }

    struct Refusing;

    #[tonic::async_trait]
    impl Station for Refusing {
        async fn started(
            &self,
            _: Request<v1::StartedRequest>,
        ) -> Result<Response<v1::StartedReply>, Status> {
            Err(Status::unavailable("the station is shutting down"))
        }

        async fn packetd_client(
            &self,
            _: Request<v1::PacketdClientRequest>,
        ) -> Result<Response<v1::PacketdClientReply>, Status> {
            Err(Status::unimplemented("the station says only when it started"))
        }
    }

    fn router() -> Router {
        Server::builder().add_service(StationServer::new(Started))
    }

    async fn when_started(calls: &Calls) -> Result<v1::StartedReply, Error> {
        let mut client = StationClient::new(calls.channel());
        let asked = async move { client.started(v1::StartedRequest {}).await };
        calls.ask(asked).await.map(Response::into_inner)
    }

    #[tokio::test]
    async fn the_calls_of_a_client_at_an_address_reach_the_service_that_listens_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("station");
        let _serving = Listening::on("station", UnixListener::bind(&path).unwrap(), router);
        let calls = Calls::at(&Address::Unix(path), WITHIN);
        assert_eq!(when_started(&calls).await.unwrap(), STARTED);
    }

    #[tokio::test]
    async fn the_calls_of_a_client_over_a_connection_reach_the_service_at_its_other_end() {
        let stream = serving::over_a_pair("station", router);
        let calls = Calls::over(stream, WITHIN).unwrap();
        assert_eq!(when_started(&calls).await.unwrap(), STARTED);
    }

    #[tokio::test]
    async fn a_call_to_an_address_where_nothing_listens_gives_the_cause_once() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::at(&Address::Unix(dir.path().join("station")), WITHIN);
        assert_eq!(
            when_started(&calls).await.unwrap_err().to_string(),
            "No such file or directory (os error 2)"
        );
    }

    fn station(router: fn() -> Router) -> Service<StationClient<Channel>, String> {
        let stream = serving::over_a_pair("station", router);
        let calls = Calls::over(stream, WITHIN).unwrap();
        let client = StationClient::new(calls.channel());
        Service::new(calls, client, |error| format!("userd: {error}"))
    }

    #[tokio::test]
    async fn a_call_to_a_service_returns_the_message_it_replies_with() {
        let station = station(router);
        let asked = v1::StartedRequest {};
        let reply = station.ask(|mut client| async move { client.started(asked).await }).await;
        assert_eq!(reply.unwrap(), STARTED);
    }

    #[tokio::test]
    async fn a_call_that_a_service_refuses_is_the_error_that_its_client_makes_of_it() {
        let refusing = || Server::builder().add_service(StationServer::new(Refusing));
        let station = station(refusing);
        let asked = v1::StartedRequest {};
        let reply = station.ask(|mut client| async move { client.started(asked).await }).await;
        assert_eq!(reply.unwrap_err(), "userd: the station is shutting down");
    }

    struct Silent(mpsc::UnboundedSender<()>);

    #[tonic::async_trait]
    impl Station for Silent {
        async fn started(
            &self,
            _: Request<v1::StartedRequest>,
        ) -> Result<Response<v1::StartedReply>, Status> {
            self.0.send(()).unwrap();
            std::future::pending().await
        }

        async fn packetd_client(
            &self,
            _: Request<v1::PacketdClientRequest>,
        ) -> Result<Response<v1::PacketdClientReply>, Status> {
            Err(Status::unimplemented("the station says only when it started"))
        }
    }

    #[tokio::test]
    async fn the_outcome_of_a_call_is_unknown_when_its_connection_ends_before_the_reply() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("station");
        let (taking, mut taken) = mpsc::unbounded_channel();
        let silent = || Server::builder().add_service(StationServer::new(Silent(taking)));
        let serving = Listening::on("station", UnixListener::bind(&path).unwrap(), silent);
        let calls = Calls::at(&Address::Unix(path), WITHIN);
        let service_ends = async move {
            taken.recv().await.unwrap();
            drop(serving);
        };
        let (reply, ()) = tokio::join!(when_started(&calls), service_ends);
        assert!(reply.unwrap_err().outcome_is_unknown());
    }

    #[tokio::test]
    async fn the_outcome_of_a_call_is_unknown_when_no_reply_comes_in_the_time_given() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("station");
        let _silent = UnixListener::bind(&path).unwrap();
        let calls = Calls::at(&Address::Unix(path), Duration::from_millis(200));
        assert!(when_started(&calls).await.unwrap_err().outcome_is_unknown());
    }

    #[tokio::test]
    async fn the_outcome_of_a_call_is_known_when_no_connection_could_be_made() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::at(&Address::Unix(dir.path().join("station")), WITHIN);
        assert!(!when_started(&calls).await.unwrap_err().outcome_is_unknown());
    }

    #[tokio::test]
    async fn the_outcome_of_a_call_that_the_service_refuses_is_known() {
        let refusing = || Server::builder().add_service(StationServer::new(Refusing));
        let calls = Calls::over(serving::over_a_pair("station", refusing), WITHIN).unwrap();
        assert!(!when_started(&calls).await.unwrap_err().outcome_is_unknown());
    }

    #[tokio::test]
    async fn a_call_that_is_not_answered_in_the_time_given_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("station");
        let _silent = UnixListener::bind(&path).unwrap();
        let within = Duration::from_millis(200);
        let calls = Calls::at(&Address::Unix(path), within);
        assert_eq!(when_started(&calls).await.unwrap_err().to_string(), "no reply within 200ms");
    }
}
