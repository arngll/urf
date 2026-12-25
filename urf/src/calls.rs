// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use tokio::sync::oneshot;
use tonic::transport::Channel;
use tonic::{Response, Status};

use crate::dial::{self, Address};
use crate::store::{StoreError, actor};

pub const WITHIN: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", said(.0))]
    Refused(Box<Status>),
    #[error("no reply within {0:?}")]
    NoReply(Duration),
    #[error("the thread that makes the calls is gone")]
    Gone,
}

pub fn said(status: &Status) -> String {
    let causes = std::iter::successors(std::error::Error::source(status), |cause| cause.source());
    match causes.last() {
        Some(cause) => format!("{}: {cause}", status.message()),
        None => status.message().to_owned(),
    }
}

#[derive(Clone)]
pub struct Calls {
    running: Arc<Running>,
    channel: Channel,
    within: Duration,
}

struct Running {
    runtime: tokio::runtime::Handle,
    _until: Option<oneshot::Sender<()>>,
}

impl Calls {
    pub fn at(name: &str, address: &Address, within: Duration) -> std::io::Result<Self> {
        Self::start(name, within, || Ok(dial::dial_lazy(address)))
    }

    pub fn over(name: &str, stream: UnixStream, within: Duration) -> std::io::Result<Self> {
        Self::start(name, within, || {
            stream.set_nonblocking(true)?;
            Ok(dial::over(tokio::net::UnixStream::from_std(stream)?))
        })
    }

    fn start(
        name: &str,
        within: Duration,
        connect: impl FnOnce() -> std::io::Result<Channel>,
    ) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let channel = {
            let _entered = runtime.enter();
            connect()?
        };
        let (until, dropped) = oneshot::channel();
        let running = Arc::new(Running { runtime: runtime.handle().clone(), _until: Some(until) });
        std::thread::Builder::new().name(name.to_owned()).spawn(move || {
            let _ = runtime.block_on(dropped);
        })?;
        Ok(Self { running, channel, within })
    }

    pub fn on_this_runtime(channel: Channel, within: Duration) -> Self {
        let running = Running { runtime: tokio::runtime::Handle::current(), _until: None };
        Self { running: Arc::new(running), channel, within }
    }

    pub fn channel(&self) -> Channel {
        self.channel.clone()
    }

    pub fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        self.running.runtime.spawn(task);
    }

    pub async fn ask<T: Send + 'static>(
        &self,
        call: impl Future<Output = Result<T, Status>> + Send + 'static,
    ) -> Result<T, Error> {
        let within = self.within;
        let asked =
            self.running.runtime.spawn(async move { tokio::time::timeout(within, call).await });
        answered(asked.await.map_err(|_| Error::Gone)?, within)
    }

    pub async fn ask_without_limit<T: Send + 'static>(
        &self,
        call: impl Future<Output = Result<T, Status>> + Send + 'static,
    ) -> Result<T, Error> {
        let answer = self.running.runtime.spawn(call).await.map_err(|_| Error::Gone)?;
        answer.map_err(|status| Error::Refused(Box::new(status)))
    }

    pub fn run<T: Send + 'static>(
        &self,
        call: impl Future<Output = Result<T, Status>> + Send + 'static,
    ) -> Result<T, Error> {
        let within = self.within;
        let (answer, answers) = sync_channel(1);
        self.running.runtime.spawn(async move {
            let _ = answer.send(tokio::time::timeout(within, call).await);
        });
        answered(actor::reply(&answers).map_err(|_| Error::Gone)?, within)
    }
}

#[derive(Clone)]
pub struct Service<C> {
    calls: Calls,
    client: C,
    failed: fn(&Error) -> StoreError,
}

impl<C: Clone> Service<C> {
    pub fn new(calls: Calls, client: C, failed: fn(&Error) -> StoreError) -> Self {
        Self { calls, client, failed }
    }

    pub fn client(&self) -> C {
        self.client.clone()
    }

    pub fn run<T, F>(&self, call: impl FnOnce(C) -> F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: Future<Output = Result<Response<T>, Status>> + Send + 'static,
    {
        let reply = self.calls.run(call(self.client()));
        reply.map(Response::into_inner).map_err(|error| (self.failed)(&error))
    }

    pub async fn ask<T, F>(&self, call: impl FnOnce(C) -> F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: Future<Output = Result<Response<T>, Status>> + Send + 'static,
    {
        let reply = self.calls.ask(call(self.client())).await;
        reply.map(Response::into_inner).map_err(|error| (self.failed)(&error))
    }
}

fn answered<T>(
    answer: Result<Result<T, Status>, tokio::time::error::Elapsed>,
    within: Duration,
) -> Result<T, Error> {
    match answer {
        Ok(Ok(answered)) => Ok(answered),
        Ok(Err(status)) => Err(Error::Refused(Box::new(status))),
        Err(_) => Err(Error::NoReply(within)),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use station_api::v1;
    use station_api::v1::station_client::StationClient;
    use station_api::v1::station_server::{Station, StationServer};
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
    }

    fn router() -> Router {
        Server::builder().add_service(StationServer::new(Started))
    }

    fn when_started(calls: &Calls) -> Result<v1::StartedReply, Error> {
        let mut client = StationClient::new(calls.channel());
        let asked = async move { client.started(v1::StartedRequest {}).await };
        calls.run(asked).map(Response::into_inner)
    }

    #[test]
    fn the_calls_of_a_client_at_an_address_reach_the_service_that_listens_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("station");
        let _serving = Listening::on("station", UnixListener::bind(&path).unwrap(), router);
        let calls = Calls::at("station-calls", &Address::Unix(path), WITHIN).unwrap();
        assert_eq!(when_started(&calls).unwrap(), STARTED);
    }

    #[test]
    fn the_calls_of_a_client_over_a_connection_reach_the_service_at_its_other_end() {
        let stream = serving::over_a_pair("station", router);
        let calls = Calls::over("station-calls", stream, WITHIN).unwrap();
        assert_eq!(when_started(&calls).unwrap(), STARTED);
    }

    fn failed(error: &Error) -> StoreError {
        StoreError::Userd(error.to_string())
    }

    fn station(router: fn() -> Router) -> Service<StationClient<Channel>> {
        let stream = serving::over_a_pair("station", router);
        let calls = Calls::over("station-calls", stream, WITHIN).unwrap();
        let client = StationClient::new(calls.channel());
        Service::new(calls, client, failed)
    }

    #[test]
    fn a_call_to_a_service_returns_the_message_it_replies_with() {
        let station = station(router);
        let asked = v1::StartedRequest {};
        let reply = station.run(|mut client| async move { client.started(asked).await });
        assert_eq!(reply.unwrap(), STARTED);
    }

    #[tokio::test]
    async fn a_call_to_a_service_can_be_awaited() {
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
        let ran = station.run(|mut client| async move { client.started(asked).await });
        assert_eq!(ran.unwrap_err().to_string(), "userd: the station is shutting down");
        let awaited = station.ask(|mut client| async move { client.started(asked).await }).await;
        assert_eq!(awaited.unwrap_err().to_string(), "userd: the station is shutting down");
    }

    #[test]
    fn a_call_that_is_not_answered_in_the_time_given_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("station");
        let _silent = UnixListener::bind(&path).unwrap();
        let within = Duration::from_millis(200);
        let calls = Calls::at("station-calls", &Address::Unix(path), within).unwrap();
        assert_eq!(when_started(&calls).unwrap_err().to_string(), "no reply within 200ms");
    }
}
