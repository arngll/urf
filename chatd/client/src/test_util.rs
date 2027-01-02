// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bstr::BString;
use chat_api::v1;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tonic::{Request, Response, Status};
use zeromq::{Socket, SocketRecv, SocketSend, XPubSocket};

use crate::Error;
use crate::conference::{
    Address, Attributes, ChatLink, Conference, Conferences, Down, Kind, KnownNode, Member, Seat,
    Topic, message,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Join { topic: Topic, attributes: Attributes },
    Leave { topic: Topic },
    Say { topic: Topic, kind: Kind, text: BString, to: Option<BString> },
    Update { topic: Topic, attributes: Attributes },
    Rename { name: BString },
    Invite { to: BString, topic: Topic },
    SetTopic { topic: Topic, text: BString },
    Members { topic: Topic },
    History { topic: Topic },
    Topics { conference: Conference },
    Nodes,
    Links,
    Relink,
}

#[derive(Default)]
struct Answers {
    members: Vec<Member>,
    topics: Vec<(Topic, Vec<Member>)>,
    history: Vec<Down>,
    nodes: Vec<KnownNode>,
    links: Vec<ChatLink>,
    seats: Vec<Held>,
}

type Held = tokio::sync::mpsc::UnboundedSender<Result<v1::Seated, Status>>;
type Shared = std::sync::Arc<std::sync::Mutex<Answers>>;

fn answers(shared: &Shared) -> std::sync::MutexGuard<'_, Answers> {
    shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub const FAKE_SEAT: Seat = Seat(1);

pub struct FakeConferences {
    pub asked: tokio::sync::mpsc::UnboundedReceiver<Asked>,
    answers: Shared,
    publisher: XPubSocket,
    subscriptions: usize,
    away: Arc<AtomicBool>,
    _directory: tempfile::TempDir,
}

const SUBSCRIPTIONS: usize = 2;
const SUBSCRIBED_WITHIN: Duration = Duration::from_secs(5);

impl FakeConferences {
    pub fn members(&self, members: Vec<Member>) {
        answers(&self.answers).members = members;
    }

    pub fn topics(&self, topics: Vec<(Topic, Vec<Member>)>) {
        answers(&self.answers).topics = topics;
    }

    pub fn history(&self, history: Vec<Down>) {
        answers(&self.answers).history = history;
    }

    pub fn nodes(&self, nodes: Vec<KnownNode>) {
        answers(&self.answers).nodes = nodes;
    }

    pub fn links(&self, links: Vec<ChatLink>) {
        answers(&self.answers).links = links;
    }

    pub fn goes_away(&self) {
        self.away.store(true, Ordering::Relaxed);
    }

    pub fn close(&self) {
        answers(&self.answers).seats.clear();
    }

    async fn subscribed(&mut self) {
        while self.subscriptions < SUBSCRIPTIONS {
            let request = self.publisher.recv().await.expect("a subscription");
            if request.get(0).is_some_and(|frame| frame.first() == Some(&1)) {
                self.subscriptions += 1;
            }
        }
    }

    pub async fn tell(&mut self, to: &Address, down: &Down) {
        tokio::time::timeout(SUBSCRIBED_WITHIN, self.subscribed())
            .await
            .expect("a subscriber within five seconds");
        self.publisher.send(message(to, down)).await.expect("the fake publishes");
    }

    pub async fn publish(&mut self, down: &Down) {
        let to = Address::Topic(down.event.topic().clone());
        self.tell(&to, down).await;
    }
}

struct Conferring {
    asked: tokio::sync::mpsc::UnboundedSender<Asked>,
    answers: Shared,
    endpoint: String,
}

fn topic_of(topic: Option<v1::Topic>) -> Result<Topic, Status> {
    let topic = topic.ok_or_else(|| Status::invalid_argument("topic"))?;
    topic.try_into().map_err(|e: Error| Status::invalid_argument(e.to_string()))
}

impl Conferring {
    fn heard(&self, asked: Asked) -> Response<v1::Done> {
        let _ = self.asked.send(asked);
        Response::new(v1::Done {})
    }

    fn joined(&self, topic: &Topic) -> Response<v1::Joined> {
        let members = answers(&self.answers).members.iter().map(Into::into).collect();
        Response::new(v1::Joined { topic: Some(topic.into()), members })
    }
}

#[tonic::async_trait]
impl v1::conferences_server::Conferences for Conferring {
    async fn endpoint(
        &self,
        _: Request<v1::EndpointRequest>,
    ) -> Result<Response<v1::EndpointReply>, Status> {
        let address = self.endpoint.clone();
        Ok(Response::new(v1::EndpointReply { address }))
    }

    type SitStream = UnboundedReceiverStream<Result<v1::Seated, Status>>;

    async fn sit(&self, _: Request<v1::SitRequest>) -> Result<Response<Self::SitStream>, Status> {
        let (held, seated) = tokio::sync::mpsc::unbounded_channel();
        let _ = held.send(Ok(v1::Seated { seat: FAKE_SEAT.0 }));
        answers(&self.answers).seats.push(held);
        Ok(Response::new(UnboundedReceiverStream::new(seated)))
    }

    async fn join(
        &self,
        request: Request<v1::JoinRequest>,
    ) -> Result<Response<v1::Joined>, Status> {
        let request = request.into_inner();
        let topic = topic_of(request.topic)?;
        let attributes = request.attributes.unwrap_or_default().into();
        let joined = self.joined(&topic);
        let _ = self.asked.send(Asked::Join { topic, attributes });
        Ok(joined)
    }

    async fn leave(
        &self,
        request: Request<v1::LeaveRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let topic = topic_of(request.into_inner().topic)?;
        Ok(self.heard(Asked::Leave { topic }))
    }

    async fn say(&self, request: Request<v1::SayRequest>) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let kind = request
            .kind()
            .try_into()
            .map_err(|e: Error| Status::invalid_argument(e.to_string()))?;
        let topic = topic_of(request.topic)?;
        let (text, to) = (request.text.into(), request.to.map(BString::from));
        Ok(self.heard(Asked::Say { topic, kind, text, to }))
    }

    async fn update(
        &self,
        request: Request<v1::UpdateRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let topic = topic_of(request.topic)?;
        let attributes = request.attributes.unwrap_or_default().into();
        Ok(self.heard(Asked::Update { topic, attributes }))
    }

    async fn rename(
        &self,
        request: Request<v1::RenameRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        Ok(self.heard(Asked::Rename { name: request.into_inner().name.into() }))
    }

    async fn invite(
        &self,
        request: Request<v1::InviteRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let topic = topic_of(request.topic)?;
        Ok(self.heard(Asked::Invite { to: request.to.into(), topic }))
    }

    async fn set_topic(
        &self,
        request: Request<v1::SetTopicRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let topic = topic_of(request.topic)?;
        Ok(self.heard(Asked::SetTopic { topic, text: request.text.into() }))
    }

    async fn members(
        &self,
        request: Request<v1::MembersRequest>,
    ) -> Result<Response<v1::Joined>, Status> {
        let topic = topic_of(request.into_inner().topic)?;
        let _ = self.asked.send(Asked::Members { topic: topic.clone() });
        Ok(self.joined(&topic))
    }

    async fn history(
        &self,
        request: Request<v1::HistoryRequest>,
    ) -> Result<Response<v1::HistoryReply>, Status> {
        let topic = topic_of(request.into_inner().topic)?;
        let _ = self.asked.send(Asked::History { topic });
        let said = answers(&self.answers).history.iter().map(Into::into).collect();
        Ok(Response::new(v1::HistoryReply { said }))
    }

    async fn topics(
        &self,
        request: Request<v1::TopicsRequest>,
    ) -> Result<Response<v1::TopicList>, Status> {
        let request = request.into_inner();
        let conference = request
            .conference()
            .try_into()
            .map_err(|e: Error| Status::invalid_argument(e.to_string()))?;
        let _ = self.asked.send(Asked::Topics { conference });
        let topics = answers(&self.answers)
            .topics
            .iter()
            .map(|(topic, members)| v1::Joined {
                topic: Some(topic.into()),
                members: members.iter().map(Into::into).collect(),
            })
            .collect();
        Ok(Response::new(v1::TopicList { conference: request.conference, topics }))
    }

    async fn nodes(&self, _: Request<v1::NodesRequest>) -> Result<Response<v1::NodeList>, Status> {
        let _ = self.asked.send(Asked::Nodes);
        let nodes = answers(&self.answers).nodes.iter().map(Into::into).collect();
        Ok(Response::new(v1::NodeList { nodes }))
    }

    async fn links(&self, _: Request<v1::LinksRequest>) -> Result<Response<v1::LinkList>, Status> {
        let _ = self.asked.send(Asked::Links);
        let links = answers(&self.answers).links.iter().map(Into::into).collect();
        Ok(Response::new(v1::LinkList { links }))
    }

    async fn relink(&self, _: Request<v1::RelinkRequest>) -> Result<Response<v1::Done>, Status> {
        Ok(self.heard(Asked::Relink))
    }

    async fn users(&self, _: Request<v1::UsersRequest>) -> Result<Response<v1::UserList>, Status> {
        Err(Status::unimplemented("not asked for"))
    }

    async fn post(&self, _: Request<v1::PostRequest>) -> Result<Response<v1::Done>, Status> {
        Err(Status::unimplemented("not asked for"))
    }

    async fn is_partner(
        &self,
        _: Request<v1::IsPartnerRequest>,
    ) -> Result<Response<v1::IsPartnerReply>, Status> {
        Err(Status::unimplemented("not asked for"))
    }
}

pub async fn fake_conferences() -> (Conferences, FakeConferences) {
    let directory = tempfile::tempdir().expect("a directory for the publisher's socket");
    let endpoint = format!("ipc://{}", directory.path().join("conferences.sock").display());
    let mut publisher = XPubSocket::new();
    publisher.bind(&endpoint).await.expect("a place to publish");
    let (asked, asked_rx) = tokio::sync::mpsc::unbounded_channel();
    let shared = Shared::default();
    let service = Conferring { asked, answers: shared.clone(), endpoint };
    let (ours, theirs) = tokio::net::UnixStream::pair().expect("a socket pair");
    let incoming = tokio_stream::once(Ok::<_, std::io::Error>(ours)).chain(tokio_stream::pending());
    let away = Arc::new(AtomicBool::new(false));
    let is_away = away.clone();
    let answers_unless_away = move |request| match is_away.load(Ordering::Relaxed) {
        true => Err(Status::unavailable("away")),
        false => Ok(request),
    };
    let served =
        v1::conferences_server::ConferencesServer::with_interceptor(service, answers_unless_away);
    let router = tonic::transport::Server::builder().add_service(served);
    tokio::spawn(router.serve_with_incoming(incoming));
    let fake = FakeConferences {
        asked: asked_rx,
        answers: shared,
        publisher,
        subscriptions: 0,
        away,
        _directory: directory,
    };
    (Conferences::over(urf::dial::over(theirs)), fake)
}
