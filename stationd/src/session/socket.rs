// SPDX-License-Identifier: ISC

use station_api::v1;
use tokio::net::UnixStream;
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status};

use super::discipline::Discipline;
use crate::hub::{ClientId, Request as Asked, Service};
use stationd::table::{NotTold, Table};
use urf::station::conference::{self as conference, Conference as Which};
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

pub(super) struct Sessions {
    pub(super) table: Table,
    pub(super) number: Option<u64>,
    pub(super) sysop: bool,
}

#[tonic::async_trait]
impl v1::sessions_server::Sessions for Sessions {
    async fn list(&self, _: Request<v1::ListRequest>) -> Result<Response<v1::ListReply>, Status> {
        let sessions = self.table.list().await.iter().map(v1::Session::from).collect();
        Ok(Response::new(v1::ListReply { sessions }))
    }

    async fn doing(
        &self,
        request: Request<v1::DoingRequest>,
    ) -> Result<Response<v1::DoingReply>, Status> {
        let number =
            self.number.ok_or_else(|| Status::unavailable("this session is not seated"))?;
        self.table.doing(number, &request.into_inner().doing);
        Ok(Response::new(v1::DoingReply {}))
    }

    async fn tell(
        &self,
        request: Request<v1::TellRequest>,
    ) -> Result<Response<v1::TellReply>, Status> {
        if !self.sysop {
            return Err(Status::permission_denied("only the sysop tells a session something"));
        }
        let request = request.into_inner();
        match self.table.tell(request.number, &request.text).await {
            Ok(()) => Ok(Response::new(v1::TellReply {})),
            Err(e @ NotTold::NoSession) => Err(Status::not_found(e.to_string())),
            Err(e @ NotTold::NoTerminal) => Err(Status::failed_precondition(e.to_string())),
            Err(e @ NotTold::Gone) => Err(Status::unavailable(e.to_string())),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Conferencing {
    pub(crate) chat: Option<crate::chat::Handle>,
    pub(crate) convers: Option<crate::hub::Service>,
    pub(crate) endpoint: String,
}

pub(super) struct Conferences {
    pub(super) conferencing: Conferencing,
    pub(super) caller: urf::types::station::Id,
    pub(super) seats: tokio::sync::Mutex<std::collections::BTreeMap<Which, ClientId>>,
}

fn unavailable(which: Which) -> Status {
    Status::unavailable(format!("this station runs no {which:?} conference"))
}

fn malformed(e: impl std::fmt::Display) -> Status {
    Status::invalid_argument(e.to_string())
}

fn topic(topic: Option<v1::Topic>) -> Result<conference::Topic, Status> {
    topic.ok_or_else(|| Status::invalid_argument("topic is unset"))?.try_into().map_err(malformed)
}

fn joined(topic: &conference::Topic, members: &[conference::Member]) -> v1::Joined {
    v1::Joined { topic: Some(topic.into()), members: members.iter().map(Into::into).collect() }
}

impl Conferences {
    fn service(&self, which: Which) -> Result<&Service, Status> {
        match which {
            Which::Chat => self.conferencing.chat.as_ref().map(crate::chat::Handle::service),
            Which::Convers => self.conferencing.convers.as_ref(),
        }
        .ok_or_else(|| unavailable(which))
    }

    async fn seat(&self, which: Which) -> Result<(&Service, ClientId), Status> {
        let service = self.service(which)?;
        let mut seats = self.seats.lock().await;
        if let Some(client) = seats.get(&which) {
            return Ok((service, *client));
        }
        let client = service.seat(self.caller).await.ok_or_else(|| unavailable(which))?;
        seats.insert(which, client);
        Ok((service, client))
    }

    async fn request(
        &self,
        which: Which,
        request: impl FnOnce(ClientId) -> Asked,
    ) -> Result<Response<v1::Done>, Status> {
        let (service, client) = self.seat(which).await?;
        service.send(request(client)).await;
        Ok(Response::new(v1::Done {}))
    }
}

impl Conferences {
    fn chat(&self) -> Result<&crate::chat::Handle, Status> {
        self.conferencing.chat.as_ref().ok_or_else(|| unavailable(Which::Chat))
    }
}

impl Drop for Conferences {
    fn drop(&mut self) {
        for (which, client) in std::mem::take(self.seats.get_mut()) {
            if let Ok(service) = self.service(which) {
                service.unseat(client);
            }
        }
    }
}

#[tonic::async_trait]
impl v1::conferences_server::Conferences for Conferences {
    async fn endpoint(
        &self,
        _: Request<v1::EndpointRequest>,
    ) -> Result<Response<v1::EndpointReply>, Status> {
        Ok(Response::new(v1::EndpointReply { address: self.conferencing.endpoint.clone() }))
    }

    async fn join(
        &self,
        request: Request<v1::JoinRequest>,
    ) -> Result<Response<v1::JoinReply>, Status> {
        let request = request.into_inner();
        let topic = topic(request.topic)?;
        let attributes = request.attributes.unwrap_or_default().into();
        let (service, client) = self.seat(topic.conference()).await?;
        let members = service
            .join(client, topic, attributes)
            .await
            .ok_or_else(|| Status::failed_precondition("not joined"))?;
        let members = members.iter().map(Into::into).collect();
        Ok(Response::new(v1::JoinReply { seat: client.0, members }))
    }

    async fn leave(
        &self,
        request: Request<v1::LeaveRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let topic = topic(request.into_inner().topic)?;
        self.request(topic.conference(), |client| Asked::Leave { client, topic }).await
    }

    async fn say(&self, request: Request<v1::SayRequest>) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let kind = request.kind().try_into().map_err(malformed)?;
        let topic = topic(request.topic)?;
        let (text, to) = (request.text, request.to);
        self.request(topic.conference(), |client| Asked::Say { client, topic, kind, text, to })
            .await
    }

    async fn update(
        &self,
        request: Request<v1::UpdateRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let topic = topic(request.topic)?;
        let attributes = request.attributes.unwrap_or_default().into();
        self.request(topic.conference(), |client| Asked::Update { client, topic, attributes }).await
    }

    async fn rename(
        &self,
        request: Request<v1::RenameRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let name = request.into_inner().name;
        self.request(Which::Convers, |client| Asked::Rename { client, name }).await
    }

    async fn invite(
        &self,
        request: Request<v1::InviteRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let topic = topic(request.topic)?;
        let to = request.to;
        self.request(topic.conference(), |client| Asked::Invite { client, to, topic }).await
    }

    async fn set_topic(
        &self,
        request: Request<v1::SetTopicRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let topic = topic(request.topic)?;
        let text = request.text;
        self.request(topic.conference(), |client| Asked::SetTopic { client, topic, text }).await
    }

    async fn members(
        &self,
        request: Request<v1::MembersRequest>,
    ) -> Result<Response<v1::Joined>, Status> {
        let topic = topic(request.into_inner().topic)?;
        let members = self.service(topic.conference())?.members(topic.clone()).await;
        Ok(Response::new(joined(&topic, &members)))
    }

    async fn history(
        &self,
        request: Request<v1::HistoryRequest>,
    ) -> Result<Response<v1::HistoryReply>, Status> {
        let topic = topic(request.into_inner().topic)?;
        let said = self.service(topic.conference())?.history(topic).await;
        Ok(Response::new(v1::HistoryReply { said: said.iter().map(Into::into).collect() }))
    }

    async fn topics(
        &self,
        request: Request<v1::TopicsRequest>,
    ) -> Result<Response<v1::TopicList>, Status> {
        let request = request.into_inner();
        let which: Which = request.conference().try_into().map_err(malformed)?;
        let topics = self.service(which)?.topics().await;
        let topics = topics.iter().map(|(topic, members)| joined(topic, members)).collect();
        Ok(Response::new(v1::TopicList { conference: request.conference, topics }))
    }

    async fn nodes(&self, _: Request<v1::NodesRequest>) -> Result<Response<v1::NodeList>, Status> {
        let nodes = self.chat()?.known_nodes().await;
        Ok(Response::new(v1::NodeList { nodes: nodes.iter().map(Into::into).collect() }))
    }

    async fn links(&self, _: Request<v1::LinksRequest>) -> Result<Response<v1::LinkList>, Status> {
        let links = self.chat()?.circuits().await;
        Ok(Response::new(v1::LinkList { links: links.iter().map(Into::into).collect() }))
    }

    async fn relink(&self, _: Request<v1::RelinkRequest>) -> Result<Response<v1::Done>, Status> {
        self.chat()?.relink();
        Ok(Response::new(v1::Done {}))
    }
}

pub(super) struct Services {
    pub(super) discipline: Option<Discipline>,
    pub(super) sessions: Sessions,
    pub(super) call: super::call::Call,
    pub(super) conferences: Conferences,
    pub(super) forward: Option<super::forward::Forward>,
}

pub(super) fn serve(socket: UnixStream, services: Services, ended: CancellationToken) {
    let Services { discipline, sessions, call, conferences, forward } = services;
    let server = tonic::transport::Server::builder()
        .add_service(v1::tty_server::TtyServer::new(Tty { discipline }))
        .add_service(v1::sessions_server::SessionsServer::new(sessions))
        .add_service(v1::call_server::CallServer::new(call))
        .add_service(v1::conferences_server::ConferencesServer::new(conferences))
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
