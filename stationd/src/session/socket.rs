// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixStream;

use station_api::v1;
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status};

use super::discipline::Discipline;
use stationd::lookup::Directory;
use urf::station::tty::{self as wire, Written};
use urf_term::Change;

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

pub(super) struct Services {
    pub(super) discipline: Option<Discipline>,
    pub(super) directory: Directory,
    pub(super) forward: Option<super::forward::Forward>,
}

pub(super) fn serve(
    socket: UnixStream,
    services: Services,
    ended: CancellationToken,
) -> std::io::Result<()> {
    let Services { discipline, directory, forward } = services;
    let server = tonic::transport::Server::builder()
        .add_service(v1::tty_server::TtyServer::new(Tty { discipline }))
        .add_service(v1::lookup_server::LookupServer::new(directory))
        .add_optional_service(forward.map(v1::forward_server::ForwardServer::new));
    stationd::station_socket::serve(server, socket, ended)
}
