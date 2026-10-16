// SPDX-License-Identifier: ISC

use station_api::v1;
use tokio::net::UnixStream;
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status};

use super::discipline::Discipline;
use stationd::table::Table;
use urf::station::tty::{self as wire, Written};
use urf::tty::Change;

const NO_DISCIPLINE: &str = "this session has no line discipline";

struct Tty {
    discipline: Option<Discipline>,
}

impl Tty {
    fn discipline(&self) -> Result<&Discipline, Status> {
        self.discipline.as_ref().ok_or_else(|| Status::failed_precondition(NO_DISCIPLINE))
    }

    async fn apply(&self, change: Change, after: u64) -> Result<Response<v1::Applied>, Status> {
        let delivered = self.discipline()?.apply(change, Written(after)).await?;
        Ok(Response::new(v1::Applied { input: delivered.0 }))
    }
}

fn required<T>(value: Option<T>, field: &str) -> Result<T, Status> {
    value.ok_or_else(|| Status::invalid_argument(format!("{field} is unspecified")))
}

#[tonic::async_trait]
impl v1::tty_server::Tty for Tty {
    async fn get(&self, _: Request<v1::GetRequest>) -> Result<Response<v1::Terminal>, Status> {
        let terminal = self.discipline()?.terminal().await?;
        Ok(Response::new(terminal.into()))
    }

    async fn set_mode(
        &self,
        request: Request<v1::SetModeRequest>,
    ) -> Result<Response<v1::Applied>, Status> {
        let request = request.into_inner();
        let mode = required(wire::read_mode(request.mode()), "mode")?;
        self.apply(Change::Mode(mode), request.output).await
    }

    async fn set_echo(
        &self,
        request: Request<v1::SetEchoRequest>,
    ) -> Result<Response<v1::Applied>, Status> {
        let request = request.into_inner();
        let echo = required(wire::read_echo(request.echo()), "echo")?;
        self.apply(Change::Echo(echo), request.output).await
    }

    async fn set_charset(
        &self,
        request: Request<v1::SetCharsetRequest>,
    ) -> Result<Response<v1::Applied>, Status> {
        let request = request.into_inner();
        let charset = required(wire::read_charset(request.charset()), "charset")?;
        self.apply(Change::Charset(charset), request.output).await
    }

    async fn drain(
        &self,
        request: Request<v1::DrainRequest>,
    ) -> Result<Response<v1::DrainReply>, Status> {
        self.discipline()?.drain(Written(request.into_inner().output)).await?;
        Ok(Response::new(v1::DrainReply {}))
    }
}

struct Sessions {
    table: Table,
}

#[tonic::async_trait]
impl v1::sessions_server::Sessions for Sessions {
    async fn list(&self, _: Request<v1::ListRequest>) -> Result<Response<v1::ListReply>, Status> {
        let sessions = self.table.list().await.iter().map(v1::Session::from).collect();
        Ok(Response::new(v1::ListReply { sessions }))
    }
}

pub(super) struct Bus {
    pub(super) bus: crate::bus::Bus,
    pub(super) caller: urf::types::station::Id,
}

type Heard = std::pin::Pin<Box<dyn tokio_stream::Stream<Item = Result<v1::Down, Status>> + Send>>;

async fn said(mut up: tonic::Streaming<v1::Up>, speaker: crate::bus::Speaker) {
    while let Ok(Some(up)) = up.message().await {
        match urf::station::bus::Up::try_from(up) {
            Ok(up) => speaker.say(up),
            Err(e) => log::info!("a bus message refused: {e}"),
        }
    }
}

fn heard(receiver: crate::bus::Receiver) -> Heard {
    Box::pin(futures_util::stream::unfold(receiver, |mut receiver| async move {
        let next = match receiver.recv().await? {
            Ok(down) => Ok(v1::Down::from(&down)),
            Err(overrun) => Err(Status::resource_exhausted(overrun.to_string())),
        };
        Some((next, receiver))
    }))
}

#[tonic::async_trait]
impl v1::bus_server::Bus for Bus {
    type AttachStream = Heard;

    async fn attach(
        &self,
        request: Request<tonic::Streaming<v1::Up>>,
    ) -> Result<Response<Heard>, Status> {
        let (speaker, receiver) = self
            .bus
            .attach(self.caller)
            .await
            .ok_or_else(|| Status::unavailable("the bus is gone"))?;
        tokio::spawn(said(request.into_inner(), speaker));
        Ok(Response::new(heard(receiver)))
    }
}

pub(super) struct Services {
    pub(super) discipline: Option<Discipline>,
    pub(super) table: Table,
    pub(super) call: super::call::Call,
    pub(super) bus: Bus,
    pub(super) forward: Option<super::forward::Forward>,
}

pub(super) fn serve(socket: UnixStream, services: Services, ended: CancellationToken) {
    let Services { discipline, table, call, bus, forward } = services;
    let server = tonic::transport::Server::builder()
        .add_service(v1::tty_server::TtyServer::new(Tty { discipline }))
        .add_service(v1::sessions_server::SessionsServer::new(Sessions { table }))
        .add_service(v1::call_server::CallServer::new(call))
        .add_service(v1::bus_server::BusServer::new(bus))
        .add_optional_service(forward.map(v1::forward_server::ForwardServer::new));
    tokio::spawn(async move {
        let incoming = tokio_stream::StreamExt::chain(
            tokio_stream::once(Ok::<_, std::io::Error>(socket)),
            tokio_stream::pending(),
        );
        if let Err(e) = server.serve_with_incoming_shutdown(incoming, ended.cancelled_owned()).await
        {
            log::debug!("a station socket ended: {e}");
        }
    });
}

#[cfg(test)]
mod tests;
