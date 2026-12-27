// SPDX-License-Identifier: ISC

use std::pin::Pin;

use bstr::BString;
use chat_api::v1;
use futures_util::{Stream, StreamExt};
use tonic::{Request, Response, Status};
use urf::station;

use crate::Conferences;
use crate::hub::{ClientId, Request as Asked, Service};
use chatd_client::conference::{Conference, Member, Topic};

fn unavailable(conference: Conference) -> Status {
    Status::unavailable(format!("this station runs no {conference:?} conference"))
}

fn malformed(e: impl std::fmt::Display) -> Status {
    Status::invalid_argument(e.to_string())
}

fn topic(topic: Option<v1::Topic>) -> Result<Topic, Status> {
    topic.ok_or_else(|| Status::invalid_argument("topic is unset"))?.try_into().map_err(malformed)
}

fn caller(caller: &str) -> Result<station::Id, Status> {
    caller
        .parse::<station::Id>()
        .map_err(|e| Status::invalid_argument(format!("caller {caller:?}: {e}")))
}

fn joined(topic: &Topic, members: &[Member]) -> v1::Joined {
    v1::Joined { topic: Some(topic.into()), members: members.iter().map(Into::into).collect() }
}

struct Held {
    service: Service,
    client: ClientId,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.service.unseat(self.client);
    }
}

async fn closed(held: Held) -> Result<v1::Seated, Status> {
    held.service.closed().await;
    Err(Status::unavailable("the conference has closed"))
}

impl Conferences {
    fn serving(&self, conference: Conference) -> Result<&Service, Status> {
        self.service(conference).ok_or_else(|| unavailable(conference))
    }

    fn chatting(&self) -> Result<&crate::chat::Handle, Status> {
        self.chat.as_ref().ok_or_else(|| unavailable(Conference::Chat))
    }

    async fn request(
        &self,
        conference: Conference,
        request: Asked,
    ) -> Result<Response<v1::Done>, Status> {
        let sent = self.serving(conference)?.send(request).await;
        sent.ok_or_else(|| unavailable(conference))?;
        Ok(Response::new(v1::Done {}))
    }
}

#[tonic::async_trait]
impl v1::conferences_server::Conferences for Conferences {
    type SitStream = Pin<Box<dyn Stream<Item = Result<v1::Seated, Status>> + Send>>;

    async fn endpoint(
        &self,
        _: Request<v1::EndpointRequest>,
    ) -> Result<Response<v1::EndpointReply>, Status> {
        Ok(Response::new(v1::EndpointReply { address: self.endpoint.clone() }))
    }

    async fn sit(
        &self,
        request: Request<v1::SitRequest>,
    ) -> Result<Response<Self::SitStream>, Status> {
        let request = request.into_inner();
        let conference = request.conference().try_into().map_err(malformed)?;
        let caller = caller(&request.caller)?;
        let service = self.serving(conference)?;
        let client = service.seat(caller).await.ok_or_else(|| unavailable(conference))?;
        let held = Held { service: service.clone(), client };
        let seated =
            futures_util::stream::once(std::future::ready(Ok(v1::Seated { seat: client.0 })));
        Ok(Response::new(Box::pin(seated.chain(futures_util::stream::once(closed(held))))))
    }

    async fn join(
        &self,
        request: Request<v1::JoinRequest>,
    ) -> Result<Response<v1::Joined>, Status> {
        let request = request.into_inner();
        let topic = topic(request.topic)?;
        let attributes = request.attributes.unwrap_or_default().into();
        let members = self
            .serving(topic.conference())?
            .join(ClientId(request.seat), topic.clone(), attributes)
            .await
            .ok_or_else(|| Status::failed_precondition("not joined"))?;
        Ok(Response::new(joined(&topic, &members)))
    }

    async fn leave(
        &self,
        request: Request<v1::LeaveRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let (client, topic) = (ClientId(request.seat), topic(request.topic)?);
        self.request(topic.conference(), Asked::Leave { client, topic }).await
    }

    async fn say(&self, request: Request<v1::SayRequest>) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let kind = request.kind().try_into().map_err(malformed)?;
        let (client, topic) = (ClientId(request.seat), topic(request.topic)?);
        let (text, to) = (request.text.into(), request.to.map(BString::from));
        self.request(topic.conference(), Asked::Say { client, topic, kind, text, to }).await
    }

    async fn update(
        &self,
        request: Request<v1::UpdateRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let (client, topic) = (ClientId(request.seat), topic(request.topic)?);
        let attributes = request.attributes.unwrap_or_default().into();
        self.request(topic.conference(), Asked::Update { client, topic, attributes }).await
    }

    async fn rename(
        &self,
        request: Request<v1::RenameRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let v1::RenameRequest { seat, name } = request.into_inner();
        self.request(
            Conference::Convers,
            Asked::Rename { client: ClientId(seat), name: name.into() },
        )
        .await
    }

    async fn invite(
        &self,
        request: Request<v1::InviteRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let (client, topic) = (ClientId(request.seat), topic(request.topic)?);
        self.request(topic.conference(), Asked::Invite { client, to: request.to.into(), topic })
            .await
    }

    async fn set_topic(
        &self,
        request: Request<v1::SetTopicRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let (client, topic) = (ClientId(request.seat), topic(request.topic)?);
        self.request(
            topic.conference(),
            Asked::SetTopic { client, topic, text: request.text.into() },
        )
        .await
    }

    async fn members(
        &self,
        request: Request<v1::MembersRequest>,
    ) -> Result<Response<v1::Joined>, Status> {
        let topic = topic(request.into_inner().topic)?;
        let conference = topic.conference();
        let members = self.serving(conference)?.members(topic.clone()).await;
        let members = members.ok_or_else(|| unavailable(conference))?;
        Ok(Response::new(joined(&topic, &members)))
    }

    async fn history(
        &self,
        request: Request<v1::HistoryRequest>,
    ) -> Result<Response<v1::HistoryReply>, Status> {
        let topic = topic(request.into_inner().topic)?;
        let conference = topic.conference();
        let said = self.serving(conference)?.history(topic).await;
        let said = said.ok_or_else(|| unavailable(conference))?;
        Ok(Response::new(v1::HistoryReply { said: said.iter().map(Into::into).collect() }))
    }

    async fn topics(
        &self,
        request: Request<v1::TopicsRequest>,
    ) -> Result<Response<v1::TopicList>, Status> {
        let request = request.into_inner();
        let conference = request.conference().try_into().map_err(malformed)?;
        let topics = self.serving(conference)?.topics().await;
        let topics = topics.ok_or_else(|| unavailable(conference))?;
        let topics = topics.iter().map(|(topic, members)| joined(topic, members)).collect();
        Ok(Response::new(v1::TopicList { conference: request.conference, topics }))
    }

    async fn nodes(&self, _: Request<v1::NodesRequest>) -> Result<Response<v1::NodeList>, Status> {
        let nodes = self.chatting()?.known_nodes().await;
        let nodes = nodes.ok_or_else(|| unavailable(Conference::Chat))?;
        Ok(Response::new(v1::NodeList { nodes: nodes.iter().map(Into::into).collect() }))
    }

    async fn links(&self, _: Request<v1::LinksRequest>) -> Result<Response<v1::LinkList>, Status> {
        let links = self.chatting()?.circuits().await;
        let links = links.ok_or_else(|| unavailable(Conference::Chat))?;
        Ok(Response::new(v1::LinkList { links: links.iter().map(Into::into).collect() }))
    }

    async fn relink(&self, _: Request<v1::RelinkRequest>) -> Result<Response<v1::Done>, Status> {
        self.chatting()?.relink();
        Ok(Response::new(v1::Done {}))
    }

    async fn users(&self, _: Request<v1::UsersRequest>) -> Result<Response<v1::UserList>, Status> {
        let users = self.chatting()?.users().await;
        let users = users.ok_or_else(|| unavailable(Conference::Chat))?;
        Ok(Response::new(v1::UserList { users: users.iter().map(Into::into).collect() }))
    }

    async fn post(&self, request: Request<v1::PostRequest>) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let (caller, topic) = (caller(&request.caller)?, topic(request.topic)?);
        self.request(topic.conference(), Asked::Post { caller, topic, text: request.text.into() })
            .await
    }

    async fn is_partner(
        &self,
        request: Request<v1::IsPartnerRequest>,
    ) -> Result<Response<v1::IsPartnerReply>, Status> {
        let request = request.into_inner();
        let conference = request.conference().try_into().map_err(malformed)?;
        let partner = self.answers(conference, &caller(&request.caller)?).await;
        Ok(Response::new(v1::IsPartnerReply { partner }))
    }
}

#[cfg(test)]
mod tests;
