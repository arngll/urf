// SPDX-License-Identifier: ISC

//! Shared test utilities for the urf workspace.
//!
//! Provides common configuration builders and callsign helpers used across
//! crate test suites.  A crate should enable it (feature `test-util`) only
//! in its `[dev-dependencies]`.
//!
//! Each crate that uses these adds its own thin wrappers (node creation,
//! test stores, etc.) in crate-local `#[cfg(test)]` modules.

use crate::types::station;

/// Default test callsign.
const TEST_CALL: &str = "N7LEM";

/// Return the default test callsign as a parsed [`station::Id`].
pub fn test_call() -> station::Id {
    station::Id::parse(TEST_CALL).unwrap()
}

pub fn who(text: &str) -> station::Callsign {
    station::Callsign::of(text).unwrap()
}

pub fn password_hash() -> crate::identity::Params {
    crate::identity::Params::new(8, 1, 1, None).unwrap()
}

pub fn seeded_identity(seed: u64) -> crate::identity::Local {
    use rand::SeedableRng;
    crate::identity::Local::with_rng(
        crate::identity::store::Handle::in_memory(),
        rand::rngs::StdRng::seed_from_u64(seed),
    )
}

/// Build a minimal [`crate::config::Config`] with in-memory SQLite databases.
///
/// SQLite stores use `:memory:` for speed and to avoid stray WAL files.
/// Mail is disabled by default.  Tests that exercise mail file I/O should
/// set the mail `data_dir`, which defaults to `./mail`, to a
/// `TempDir`-backed path.
pub fn test_config() -> crate::config::Config {
    let mut sc = crate::config::Config::new(crate::config::StationConfig::new(test_call()));
    sc.storage.sqlite_data_dir = ":memory:".into();
    sc
}

/// Build a [`crate::config::Config`] with mail (BBS) enabled.
pub fn test_config_with_bbs() -> crate::config::Config {
    let mut config = test_config();
    config.services.get_or_insert_with(Default::default).bbs =
        Some(crate::config::MailConfig::default());
    config
}

pub fn station(to: &str, at: &str) -> crate::types::message::Destination {
    crate::types::message::Destination::Station {
        to: to.into(),
        at: crate::types::message::At::new(at),
    }
}

pub fn header(
    id: u32,
    msg_type: crate::types::message::Type,
    from: &str,
    to: &str,
    subject: &str,
    created: jiff::Timestamp,
) -> crate::types::message::Header {
    let id = crate::types::message::Id(id);
    crate::types::message::Header {
        id,
        msg_type,
        from: from.into(),
        dst: station(to, ""),
        bid: crate::types::message::Bid::assigned(id, &test_call()),
        subject: subject.into(),
        body_length: 0,
        created,
        read_at: None,
        forwarded_at: None,
        attachments: Vec::new(),
        killed: false,
        held: false,
        delivered: false,
    }
}

pub fn new_message(
    msg_type: crate::types::message::Type,
    from: &str,
    to: &str,
    subject: &str,
    created: jiff::Timestamp,
) -> crate::types::message::New {
    crate::types::message::New {
        msg_type,
        from: from.into(),
        dst: station(to, ""),
        subject: subject.into(),
        created,
        ..Default::default()
    }
}

pub struct Scripted(
    pub tokio::sync::mpsc::Receiver<Result<crate::types::circuit::Received, crate::circuit::Error>>,
);

#[async_trait::async_trait]
impl crate::circuit::Reader for Scripted {
    async fn recv(&mut self) -> Result<crate::types::circuit::Received, crate::circuit::Error> {
        self.0.recv().await.unwrap_or(Err(crate::circuit::Error::Disconnected))
    }
}

pub type Script =
    tokio::sync::mpsc::Sender<Result<crate::types::circuit::Received, crate::circuit::Error>>;

/// A stand-in for packetd whose answers a test chooses: the ports it
/// lists, the routes it knows, and where it connects a call.
#[derive(Default)]
pub struct Double {
    pub ports: Vec<(u16, &'static str)>,
    pub routes: Option<crate::types::netrom::routing::Tables>,
    pub answering:
        Option<tokio::sync::mpsc::Sender<(crate::transport::Endpoint, crate::circuit::Circuit)>>,
    pub ui: Option<tokio::sync::mpsc::UnboundedSender<crate::packetd::SentUi>>,
    pub status: Option<crate::transport::Status>,
}

impl Double {
    /// A double with three ports and nothing else.
    pub fn offering() -> Self {
        Self { ports: vec![(1, "vhf0"), (2, "vhf1"), (3, "udp0")], ..Self::default() }
    }

    /// A double that answers every call by sending its far end to `calls`.
    pub fn answering(
        calls: tokio::sync::mpsc::Sender<(crate::transport::Endpoint, crate::circuit::Circuit)>,
    ) -> Self {
        Self { ports: vec![(1, "vhf0"), (7, "hf0")], answering: Some(calls), ..Self::default() }
    }

    /// A double with the given route table and the ports of
    /// [`offering`](Self::offering).
    pub fn routing(tables: crate::types::netrom::routing::Tables) -> Self {
        Self { routes: Some(tables), ..Self::offering() }
    }
}

impl Double {
    pub fn protocol(self) -> crate::packetd::Protocol {
        let dial = self.answering.map(|calls| -> crate::packetd::Dial {
            Box::new(move |endpoint| {
                let calls = calls.clone();
                Box::pin(async move {
                    let (near, far) = crate::circuit::pair(16);
                    let (protocol, port) = (endpoint.protocol(), endpoint.port());
                    calls.send((endpoint, far)).await.expect("the test holds the far end");
                    Ok(crate::session::Established {
                        id: crate::transport::CircuitId(9),
                        protocol,
                        port,
                        circuit: near,
                    })
                })
            })
        });
        crate::packetd::Protocol::double(crate::packetd::Scripted {
            ports: ports_named(&self.ports),
            dial,
            ui: self.ui,
            routes: self.routes,
            status: self.status,
        })
    }
}

pub fn ports_named(
    ports: &[(u16, &str)],
) -> std::collections::BTreeMap<crate::types::port::Num, crate::transport::Port> {
    ports
        .iter()
        .map(|&(num, name)| {
            let num = crate::types::port::Num::new(num).expect("a port number");
            (
                num,
                crate::transport::Port {
                    num,
                    name: crate::types::port::Name::parse(name).unwrap(),
                },
            )
        })
        .collect()
}

pub struct TestStation {
    pub my_id: crate::types::station::Id,
    pub config: std::sync::Arc<crate::config::Config>,
    pub stores: crate::store::Stores,
    pub identity: crate::identity::Local,
    pub auth: crate::auth::AuthService,
}

pub fn spawn_station() -> (TestStation, tokio_util::sync::CancellationToken) {
    spawn_station_with_config(crate::test_util::test_config())
}

pub fn spawn_station_with_config(
    config: crate::config::Config,
) -> (TestStation, tokio_util::sync::CancellationToken) {
    let config = std::sync::Arc::new(config);
    let stores = crate::store::open_stores(&config).expect("open test stores");
    let identity = crate::identity::Local::new(crate::identity::store::Handle::in_memory());
    let auth =
        crate::auth::AuthService::new(crate::auth::Config::from(config.as_ref()), identity.clone());
    let station =
        TestStation { my_id: config.station.id, config: config.clone(), stores, identity, auth };
    (station, tokio_util::sync::CancellationToken::new())
}

pub const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_700_000_000, 0);

pub fn stored(
    messages: &crate::store::message::Handle,
    delivery: crate::mail::Delivery,
) -> Result<crate::types::message::Id, crate::mail::forward::Rejection> {
    let taking = crate::mail::delivery::Taking {
        store: messages,
        filters: &crate::config::MailFilterConfig::default(),
        sysop: &crate::mail::sysop::Address::Mailbox,
    };
    delivery.accept(&taking, None, NOW).map(crate::mail::delivery::Accepted::id)
}

pub fn abtp_key() -> crate::types::abtp::Key {
    crate::types::abtp::Key::from([0xAA; 32])
}

pub fn tx_entry(msg_id: u32, bid: &str, to: &str, body: &[u8]) -> crate::mail::session::TxEntry {
    use crate::mail::fbb::proposal;
    use crate::types::message;
    crate::mail::session::TxEntry {
        proposal: proposal::Message {
            format: proposal::Kind::Binary,
            header: proposal::Header {
                msg_type: message::Type::Personal,
                from: TEST_CALL.into(),
                to: to.into(),
                at_bbs: message::At::new("NOAM"),
                bid: message::Bid::new(bid).expect("a test BID is not blank"),
            },
            size: body.len(),
        },
        msg_id: message::Id(msg_id),
        body: body.to_vec(),
        created: NOW,
        subject: String::new(),
    }
}

#[derive(Debug, Default)]
pub struct Recorded {
    pub delivered: Vec<crate::mail::Delivery>,
    pub confirmed: Vec<(crate::types::message::Id, station::Id)>,
}

impl Recorded {
    pub fn bids(&self) -> Vec<String> {
        self.delivered
            .iter()
            .map(|delivery| delivery.bid.as_ref().map_or_else(String::new, ToString::to_string))
            .collect()
    }
}

pub fn recording_forward(
    offer: Option<&'static str>,
    mut store: impl FnMut(
        &crate::mail::Delivery,
    ) -> Result<crate::types::message::Id, crate::mail::forward::Rejection>
    + Send
    + 'static,
) -> (crate::mail::forward::Handle, tokio::task::JoinHandle<Recorded>) {
    use crate::mail::fbb::proposal::Disposition;
    use crate::mail::forward::Command;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let recorder = tokio::spawn(async move {
        let mut recorded = Recorded::default();
        while let Some(command) = rx.recv().await {
            match command {
                Command::Offer { reply, .. } => {
                    let _ =
                        reply.send(offer.and_then(crate::mail::fbb::sid::parse_sid).map(|sid| {
                            crate::mail::fbb::sid::Offer {
                                sid,
                                open_for: std::time::Duration::from_secs(120),
                            }
                        }));
                }
                Command::Dispositions { proposals, reply } => {
                    let _ = reply.send(vec![Disposition::Accept; proposals.len()]);
                }
                Command::ReceiveMessage { delivery, reply } => {
                    let _ = reply.send(store(&delivery));
                    recorded.delivered.push(delivery);
                }
                Command::ConfirmSent { msg_id, remote } => {
                    recorded.confirmed.push((msg_id, remote))
                }
                Command::TxQueue { reply, .. } => {
                    let _ = reply.send(Ok(Vec::new()));
                }
                Command::Partner { reply, .. } => {
                    let _ = reply.send(Ok(None));
                }
                Command::RoutePending { reply } => {
                    let _ = reply.send(0);
                }
                Command::Reached { .. } => {}
                Command::SessionEnded { reply, .. } => {
                    let _ = reply.send(());
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        recorded
    });
    (crate::mail::forward::Handle::new(tx), recorder)
}

pub fn forward_for(messages: &crate::store::message::Handle) -> crate::mail::forward::Handle {
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let messages = messages.clone();
    tokio::spawn(async move {
        while let Some(command) = rx.recv().await {
            match command {
                crate::mail::forward::Command::ReceiveMessage { delivery, reply } => {
                    let _ = reply.send(stored(&messages, delivery));
                }
                crate::mail::forward::Command::RoutePending { reply } => {
                    let _ = reply.send(0);
                }
                _ => {}
            }
        }
    });
    crate::mail::forward::Handle::new(tx)
}

pub use tonic::Status;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Join {
        topic: crate::station::conference::Topic,
        attributes: crate::station::conference::Attributes,
    },
    Leave {
        topic: crate::station::conference::Topic,
    },
    Say {
        topic: crate::station::conference::Topic,
        kind: crate::station::conference::Kind,
        text: String,
        to: Option<String>,
    },
    Update {
        topic: crate::station::conference::Topic,
        attributes: crate::station::conference::Attributes,
    },
    Rename {
        name: String,
    },
    Invite {
        to: String,
        topic: crate::station::conference::Topic,
    },
    SetTopic {
        topic: crate::station::conference::Topic,
        text: String,
    },
    Members {
        topic: crate::station::conference::Topic,
    },
    History {
        topic: crate::station::conference::Topic,
    },
    Topics {
        conference: crate::station::conference::Conference,
    },
    Nodes,
    Links,
    Relink,
}

#[derive(Default)]
struct Answers {
    members: Vec<crate::station::conference::Member>,
    topics: Vec<(crate::station::conference::Topic, Vec<crate::station::conference::Member>)>,
    history: Vec<crate::station::conference::Down>,
    nodes: Vec<crate::station::conference::KnownNode>,
    links: Vec<crate::station::conference::ChatLink>,
}

type Shared = std::sync::Arc<std::sync::Mutex<Answers>>;

fn answers(shared: &Shared) -> std::sync::MutexGuard<'_, Answers> {
    shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub const FAKE_SEAT: crate::station::conference::Seat = crate::station::conference::Seat(1);

pub struct FakeConferences {
    pub asked: tokio::sync::mpsc::UnboundedReceiver<Asked>,
    answers: Shared,
    publisher: zmq::Socket,
    subscriptions: usize,
}

const SUBSCRIPTIONS: usize = 2;

impl FakeConferences {
    pub fn members(&self, members: Vec<crate::station::conference::Member>) {
        answers(&self.answers).members = members;
    }

    pub fn topics(
        &self,
        topics: Vec<(crate::station::conference::Topic, Vec<crate::station::conference::Member>)>,
    ) {
        answers(&self.answers).topics = topics;
    }

    pub fn history(&self, history: Vec<crate::station::conference::Down>) {
        answers(&self.answers).history = history;
    }

    pub fn nodes(&self, nodes: Vec<crate::station::conference::KnownNode>) {
        answers(&self.answers).nodes = nodes;
    }

    pub fn links(&self, links: Vec<crate::station::conference::ChatLink>) {
        answers(&self.answers).links = links;
    }

    pub fn tell(
        &mut self,
        to: &crate::station::conference::Address,
        down: &crate::station::conference::Down,
    ) {
        while self.subscriptions < SUBSCRIPTIONS {
            let subscribed =
                self.publisher.recv_bytes(0).expect("a subscriber within five seconds");
            if subscribed.first() == Some(&1) {
                self.subscriptions += 1;
            }
        }
        self.publisher
            .send_multipart(crate::station::conference::frames(to, down), 0)
            .expect("the fake publishes");
    }

    pub fn publish(&mut self, down: &crate::station::conference::Down) {
        let to = crate::station::conference::Address::Topic(down.event.topic().clone());
        self.tell(&to, down);
    }
}

struct Conferring {
    asked: tokio::sync::mpsc::UnboundedSender<Asked>,
    answers: Shared,
    endpoint: String,
}

fn topic_of(
    topic: Option<station_api::v1::Topic>,
) -> Result<crate::station::conference::Topic, tonic::Status> {
    let topic = topic.ok_or_else(|| tonic::Status::invalid_argument("topic"))?;
    topic
        .try_into()
        .map_err(|e: crate::station::Error| tonic::Status::invalid_argument(e.to_string()))
}

impl Conferring {
    fn heard(&self, asked: Asked) -> tonic::Response<station_api::v1::Done> {
        let _ = self.asked.send(asked);
        tonic::Response::new(station_api::v1::Done {})
    }

    fn joined(
        &self,
        topic: &crate::station::conference::Topic,
    ) -> tonic::Response<station_api::v1::Joined> {
        let members = answers(&self.answers).members.iter().map(Into::into).collect();
        tonic::Response::new(station_api::v1::Joined { topic: Some(topic.into()), members })
    }
}

#[tonic::async_trait]
impl station_api::v1::conferences_server::Conferences for Conferring {
    async fn endpoint(
        &self,
        _: tonic::Request<station_api::v1::EndpointRequest>,
    ) -> Result<tonic::Response<station_api::v1::EndpointReply>, tonic::Status> {
        let address = self.endpoint.clone();
        Ok(tonic::Response::new(station_api::v1::EndpointReply { address }))
    }

    async fn join(
        &self,
        request: tonic::Request<station_api::v1::JoinRequest>,
    ) -> Result<tonic::Response<station_api::v1::JoinReply>, tonic::Status> {
        let request = request.into_inner();
        let topic = topic_of(request.topic)?;
        let attributes = request.attributes.unwrap_or_default().into();
        let members = self.joined(&topic).into_inner().members;
        let _ = self.asked.send(Asked::Join { topic, attributes });
        Ok(tonic::Response::new(station_api::v1::JoinReply { seat: FAKE_SEAT.0, members }))
    }

    async fn leave(
        &self,
        request: tonic::Request<station_api::v1::LeaveRequest>,
    ) -> Result<tonic::Response<station_api::v1::Done>, tonic::Status> {
        let topic = topic_of(request.into_inner().topic)?;
        Ok(self.heard(Asked::Leave { topic }))
    }

    async fn say(
        &self,
        request: tonic::Request<station_api::v1::SayRequest>,
    ) -> Result<tonic::Response<station_api::v1::Done>, tonic::Status> {
        let request = request.into_inner();
        let kind = request
            .kind()
            .try_into()
            .map_err(|e: crate::station::Error| tonic::Status::invalid_argument(e.to_string()))?;
        let topic = topic_of(request.topic)?;
        Ok(self.heard(Asked::Say { topic, kind, text: request.text, to: request.to }))
    }

    async fn update(
        &self,
        request: tonic::Request<station_api::v1::UpdateRequest>,
    ) -> Result<tonic::Response<station_api::v1::Done>, tonic::Status> {
        let request = request.into_inner();
        let topic = topic_of(request.topic)?;
        let attributes = request.attributes.unwrap_or_default().into();
        Ok(self.heard(Asked::Update { topic, attributes }))
    }

    async fn rename(
        &self,
        request: tonic::Request<station_api::v1::RenameRequest>,
    ) -> Result<tonic::Response<station_api::v1::Done>, tonic::Status> {
        Ok(self.heard(Asked::Rename { name: request.into_inner().name }))
    }

    async fn invite(
        &self,
        request: tonic::Request<station_api::v1::InviteRequest>,
    ) -> Result<tonic::Response<station_api::v1::Done>, tonic::Status> {
        let request = request.into_inner();
        let topic = topic_of(request.topic)?;
        Ok(self.heard(Asked::Invite { to: request.to, topic }))
    }

    async fn set_topic(
        &self,
        request: tonic::Request<station_api::v1::SetTopicRequest>,
    ) -> Result<tonic::Response<station_api::v1::Done>, tonic::Status> {
        let request = request.into_inner();
        let topic = topic_of(request.topic)?;
        Ok(self.heard(Asked::SetTopic { topic, text: request.text }))
    }

    async fn members(
        &self,
        request: tonic::Request<station_api::v1::MembersRequest>,
    ) -> Result<tonic::Response<station_api::v1::Joined>, tonic::Status> {
        let topic = topic_of(request.into_inner().topic)?;
        let _ = self.asked.send(Asked::Members { topic: topic.clone() });
        Ok(self.joined(&topic))
    }

    async fn history(
        &self,
        request: tonic::Request<station_api::v1::HistoryRequest>,
    ) -> Result<tonic::Response<station_api::v1::HistoryReply>, tonic::Status> {
        let topic = topic_of(request.into_inner().topic)?;
        let _ = self.asked.send(Asked::History { topic });
        let said = answers(&self.answers).history.iter().map(Into::into).collect();
        Ok(tonic::Response::new(station_api::v1::HistoryReply { said }))
    }

    async fn topics(
        &self,
        request: tonic::Request<station_api::v1::TopicsRequest>,
    ) -> Result<tonic::Response<station_api::v1::TopicList>, tonic::Status> {
        let request = request.into_inner();
        let conference = request
            .conference()
            .try_into()
            .map_err(|e: crate::station::Error| tonic::Status::invalid_argument(e.to_string()))?;
        let _ = self.asked.send(Asked::Topics { conference });
        let topics = answers(&self.answers)
            .topics
            .iter()
            .map(|(topic, members)| station_api::v1::Joined {
                topic: Some(topic.into()),
                members: members.iter().map(Into::into).collect(),
            })
            .collect();
        Ok(tonic::Response::new(station_api::v1::TopicList {
            conference: request.conference,
            topics,
        }))
    }

    async fn nodes(
        &self,
        _: tonic::Request<station_api::v1::NodesRequest>,
    ) -> Result<tonic::Response<station_api::v1::NodeList>, tonic::Status> {
        let _ = self.asked.send(Asked::Nodes);
        let nodes = answers(&self.answers).nodes.iter().map(Into::into).collect();
        Ok(tonic::Response::new(station_api::v1::NodeList { nodes }))
    }

    async fn links(
        &self,
        _: tonic::Request<station_api::v1::LinksRequest>,
    ) -> Result<tonic::Response<station_api::v1::LinkList>, tonic::Status> {
        let _ = self.asked.send(Asked::Links);
        let links = answers(&self.answers).links.iter().map(Into::into).collect();
        Ok(tonic::Response::new(station_api::v1::LinkList { links }))
    }

    async fn relink(
        &self,
        _: tonic::Request<station_api::v1::RelinkRequest>,
    ) -> Result<tonic::Response<station_api::v1::Done>, tonic::Status> {
        Ok(self.heard(Asked::Relink))
    }
}

const SUBSCRIBED_WITHIN: i32 = 5000;

pub async fn fake_conferences() -> (crate::station::conference::Conferences, FakeConferences) {
    let publisher = zmq::Context::new().socket(zmq::XPUB).expect("an XPUB socket");
    publisher.set_rcvtimeo(SUBSCRIBED_WITHIN).expect("a receive timeout");
    publisher.bind("tcp://127.0.0.1:*").expect("a loopback port");
    let endpoint =
        publisher.get_last_endpoint().expect("the bound endpoint").expect("a UTF-8 endpoint");
    let (asked, asked_rx) = tokio::sync::mpsc::unbounded_channel();
    let shared = Shared::default();
    let service = Conferring { asked, answers: shared.clone(), endpoint };
    let socket = station_socket(
        tonic::transport::Server::builder()
            .add_service(station_api::v1::conferences_server::ConferencesServer::new(service)),
    )
    .await;
    let fake = FakeConferences { asked: asked_rx, answers: shared, publisher, subscriptions: 0 };
    (socket.conferences(), fake)
}

struct Answering(tokio::sync::mpsc::Sender<crate::circuit::Circuit>);

type CallDown = std::pin::Pin<
    Box<dyn tokio_stream::Stream<Item = Result<station_api::v1::CallDown, tonic::Status>> + Send>,
>;

#[tonic::async_trait]
impl station_api::v1::call_server::Call for Answering {
    type ConnectStream = CallDown;

    async fn connect(
        &self,
        request: tonic::Request<tonic::Streaming<station_api::v1::CallUp>>,
    ) -> Result<tonic::Response<CallDown>, tonic::Status> {
        use station_api::v1::{CallDown, call_down};
        use tokio_stream::StreamExt;
        let (near, far) = crate::circuit::pair(16);
        self.0.send(far).await.map_err(|_| tonic::Status::unavailable("the test is gone"))?;
        let (sender, reader) = near.split();
        tokio::spawn(typed(request.into_inner(), sender));
        let connected = CallDown {
            message: Some(call_down::Message::Connected(station_api::v1::Connected {
                source: Some(station_api::v1::Address { callsign: TEST_CALL.into(), ssid: 0 }),
            })),
        };
        let heard = futures_util::stream::unfold(reader, |mut reader| async move {
            let crate::types::circuit::Received::Data(data) = reader.recv().await.ok()? else {
                return None;
            };
            let data = CallDown { message: Some(call_down::Message::Data(data.to_vec())) };
            Some((Ok(data), reader))
        });
        Ok(tonic::Response::new(Box::pin(tokio_stream::once(Ok(connected)).chain(heard))))
    }
}

async fn typed(mut up: tonic::Streaming<station_api::v1::CallUp>, sender: crate::circuit::Sender) {
    use tokio_stream::StreamExt;
    while let Some(Ok(message)) = up.next().await {
        if let Some(station_api::v1::call_up::Message::Data(data)) = message.message
            && sender.send(bytes::Bytes::from(data)).await.is_err()
        {
            return;
        }
    }
    sender.disconnect();
}

pub async fn fake_calls()
-> (crate::station::call::Calls, tokio::sync::mpsc::Receiver<crate::circuit::Circuit>) {
    let (answered, answers) = tokio::sync::mpsc::channel(1);
    let socket = station_socket(
        tonic::transport::Server::builder()
            .add_service(station_api::v1::call_server::CallServer::new(Answering(answered))),
    )
    .await;
    (socket.calls(), answers)
}

pub async fn serve_station(
    router: tonic::transport::server::Router,
    socket: std::os::unix::net::UnixStream,
) {
    socket.set_nonblocking(true).expect("a nonblocking socket");
    let socket = tokio::net::UnixStream::from_std(socket).expect("a tokio socket");
    let _ = router
        .serve_with_incoming(tokio_stream::StreamExt::chain(
            tokio_stream::once(Ok::<_, std::io::Error>(socket)),
            tokio_stream::pending(),
        ))
        .await;
}

pub async fn station_socket(router: tonic::transport::server::Router) -> crate::station::Socket {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
    tokio::spawn(serve_station(router, ours));
    crate::station::Socket::over(theirs.into()).await.expect("the station socket")
}

pub struct FakeSessions {
    pub doing: tokio::sync::mpsc::UnboundedReceiver<String>,
    pub told: tokio::sync::mpsc::UnboundedReceiver<(u64, String)>,
}

struct Listed {
    sessions: Vec<crate::station::sessions::Session>,
    doing: tokio::sync::mpsc::UnboundedSender<String>,
    told: tokio::sync::mpsc::UnboundedSender<(u64, String)>,
}

#[tonic::async_trait]
impl station_api::v1::sessions_server::Sessions for Listed {
    async fn list(
        &self,
        _: tonic::Request<station_api::v1::ListRequest>,
    ) -> Result<tonic::Response<station_api::v1::ListReply>, tonic::Status> {
        let sessions = self.sessions.iter().map(station_api::v1::Session::from).collect();
        Ok(tonic::Response::new(station_api::v1::ListReply { sessions }))
    }

    async fn doing(
        &self,
        request: tonic::Request<station_api::v1::DoingRequest>,
    ) -> Result<tonic::Response<station_api::v1::DoingReply>, tonic::Status> {
        let _ = self.doing.send(request.into_inner().doing);
        Ok(tonic::Response::new(station_api::v1::DoingReply {}))
    }

    async fn tell(
        &self,
        request: tonic::Request<station_api::v1::TellRequest>,
    ) -> Result<tonic::Response<station_api::v1::TellReply>, tonic::Status> {
        let request = request.into_inner();
        if !self.sessions.iter().any(|s| s.number == request.number) {
            return Err(tonic::Status::not_found("there is no such session"));
        }
        let _ = self.told.send((request.number, request.text));
        Ok(tonic::Response::new(station_api::v1::TellReply {}))
    }
}

pub async fn fake_sessions(
    sessions: Vec<crate::station::sessions::Session>,
) -> (crate::station::sessions::Sessions, FakeSessions) {
    let (doing, doing_rx) = tokio::sync::mpsc::unbounded_channel();
    let (told, told_rx) = tokio::sync::mpsc::unbounded_channel();
    let socket = station_socket(tonic::transport::Server::builder().add_service(
        station_api::v1::sessions_server::SessionsServer::new(Listed { sessions, doing, told }),
    ))
    .await;
    (socket.sessions(), FakeSessions { doing: doing_rx, told: told_rx })
}

pub mod netns {
    use std::process::Command;

    const INSIDE: &str = "URF_IN_USER_NETNS";

    pub fn inside(test: &str) -> bool {
        if std::env::var_os(INSIDE).is_some() {
            return true;
        }
        let me = std::env::current_exe().expect("the test binary");
        let status = Command::new("unshare")
            .args(["--user", "--map-root-user", "--net", "--"])
            .arg(me)
            .args([test, "--exact", "--ignored", "--nocapture"])
            .env(INSIDE, "1")
            .status()
            .expect("unshare runs");
        assert!(status.success(), "{test} in a user and network namespace: {status}");
        false
    }
}

pub mod cargo {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    pub fn build(target_tmpdir: &Path, arguments: &[&str]) -> PathBuf {
        let target = target_tmpdir.parent().expect("a target directory");
        let binary = std::env::current_exe().expect("the test binary");
        let profile = profile(target, &binary).expect("the test binary under the target directory");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut build = Command::new(cargo);
        build.arg("build").args(arguments).arg("--target-dir").arg(target);
        if let Some(named) = profile.file_name().filter(|named| *named != "debug") {
            build.arg("--profile").arg(named);
        }
        let output = build.output().expect("cargo runs");
        assert!(
            output.status.success(),
            "cargo build {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        profile.to_owned()
    }

    fn profile<'a>(target: &Path, binary: &'a Path) -> Option<&'a Path> {
        binary.ancestors().find(|directory| directory.parent() == Some(target))
    }

    #[cfg(test)]
    mod tests {
        use std::path::Path;

        use super::profile;

        #[test]
        fn a_test_binary_is_in_the_profile_directory_under_the_target_directory() {
            let target = Path::new("/w/target");
            let debug = Path::new("/w/target/debug/deps/programs-0f1e2d3c4b5a6978");
            assert_eq!(profile(target, debug), Some(Path::new("/w/target/debug")));
            let release = Path::new("/w/target/release/deps/programs-0f1e2d3c4b5a6978");
            assert_eq!(profile(target, release), Some(Path::new("/w/target/release")));
            assert_eq!(profile(target, Path::new("/elsewhere/debug/deps/programs")), None);
        }
    }
}
