// SPDX-License-Identifier: ISC

//! Shared test utilities for the urf workspace.
//!
//! Provides common configuration builders and callsign helpers used
//! across crate test suites.  This crate should only ever appear as a
//! `[dev-dependencies]` entry.
//!
//! Each consuming crate builds on these foundations with its own thin
//! wrappers for node creation (`Station::new`, test stores, etc.) that
//! live in crate-local `#[cfg(test)]` modules.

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
/// SQLite stores use `:memory:` for speed and to avoid stray WAL
/// files.  `mail_data_dir` retains its default (`./mail`) but nothing
/// writes there when mail is disabled (the default).  Tests that
/// exercise mail file I/O should set `mail_data_dir` to a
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
    pub tokio::sync::mpsc::Receiver<Result<crate::circuit::Received, crate::circuit::Error>>,
);

#[async_trait::async_trait]
impl crate::circuit::Reader for Scripted {
    async fn recv(&mut self) -> Result<crate::circuit::Received, crate::circuit::Error> {
        self.0.recv().await.unwrap_or(Err(crate::circuit::Error::Disconnected))
    }
}

pub type Script =
    tokio::sync::mpsc::Sender<Result<crate::circuit::Received, crate::circuit::Error>>;

/// A packet that offers the engine's answers a test chooses: the
/// ports it lists, the routes it knows, and where it puts a call.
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
    /// Three ports and nothing else.
    pub fn offering() -> Self {
        Self { ports: vec![(1, "vhf0"), (2, "vhf1"), (3, "udp0")], ..Self::default() }
    }

    /// Every call is answered by handing its far end to `calls`.
    pub fn answering(
        calls: tokio::sync::mpsc::Sender<(crate::transport::Endpoint, crate::circuit::Circuit)>,
    ) -> Self {
        Self { ports: vec![(1, "vhf0"), (7, "hf0")], answering: Some(calls), ..Self::default() }
    }

    /// The route table given, on the offering's three ports.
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
                    use crate::transport::{Endpoint, Protocol};
                    let (near, far) = crate::circuit::pair(16);
                    let (protocol, port) = match &endpoint {
                        Endpoint::Ax25 { port, .. } => (Protocol::Ax25, port.clone()),
                        Endpoint::Netrom { .. } => (Protocol::Netrom, None),
                        Endpoint::Rose { .. } => (Protocol::Rose, None),
                    };
                    calls.send((endpoint, far)).await.expect("the test holds the far end");
                    Ok(crate::transport::Established {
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

fn stored(
    messages: &crate::store::message::Handle,
    delivery: crate::mail::Delivery,
) -> Result<crate::types::message::Id, crate::mail::forward::Rejection> {
    let new = crate::types::message::New {
        msg_type: delivery.msg_type,
        from: delivery.from,
        dst: delivery.dst,
        bid: delivery.bid,
        subject: delivery.subject,
        created: jiff::Timestamp::now(),
        attachments: delivery.attachments.iter().map(crate::mail::Attachment::descriptor).collect(),
        held: false,
    };
    let data: Vec<Vec<u8>> = delivery.attachments.iter().map(|a| a.data.to_vec()).collect();
    let body = String::from_utf8_lossy(&delivery.body).into_owned();
    Ok(messages.create_message_with_attachments(new, &body, &data)?)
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

pub struct FakeBus {
    pub heard: tokio::sync::mpsc::UnboundedReceiver<crate::station::bus::Up>,
    pub tell: tokio::sync::mpsc::UnboundedSender<Result<crate::station::bus::Down, tonic::Status>>,
}

struct Attachable {
    heard: tokio::sync::mpsc::UnboundedSender<crate::station::bus::Up>,
    told: std::sync::Mutex<
        Option<
            tokio::sync::mpsc::UnboundedReceiver<Result<crate::station::bus::Down, tonic::Status>>,
        >,
    >,
}

type Told = std::pin::Pin<
    Box<dyn tokio_stream::Stream<Item = Result<station_api::v1::Down, tonic::Status>> + Send>,
>;

#[tonic::async_trait]
impl station_api::v1::bus_server::Bus for Attachable {
    type AttachStream = Told;

    async fn attach(
        &self,
        request: tonic::Request<tonic::Streaming<station_api::v1::Up>>,
    ) -> Result<tonic::Response<Told>, tonic::Status> {
        use tokio_stream::StreamExt;
        let mut up = request.into_inner();
        let heard = self.heard.clone();
        tokio::spawn(async move {
            while let Some(Ok(message)) = up.next().await {
                if let Ok(message) = crate::station::bus::Up::try_from(message) {
                    let _ = heard.send(message);
                }
            }
        });
        let told = self
            .told
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .ok_or_else(|| tonic::Status::already_exists("attached once"))?;
        let told = tokio_stream::wrappers::UnboundedReceiverStream::new(told)
            .map(|down| down.map(|down| station_api::v1::Down::from(&down)));
        Ok(tonic::Response::new(Box::pin(told)))
    }
}

pub async fn fake_bus() -> (crate::station::bus::Bus, FakeBus) {
    let (heard, heard_rx) = tokio::sync::mpsc::unbounded_channel();
    let (tell, told) = tokio::sync::mpsc::unbounded_channel();
    let service = Attachable { heard, told: std::sync::Mutex::new(Some(told)) };
    let socket = station_socket(
        tonic::transport::Server::builder()
            .add_service(station_api::v1::bus_server::BusServer::new(service)),
    )
    .await;
    (socket.bus(), FakeBus { heard: heard_rx, tell })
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
            let crate::circuit::Received::Data(data) = reader.recv().await.ok()? else {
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
