// SPDX-License-Identifier: ISC

//! The client held to the session interface by a server that serves
//! it.
//!
//! [`Double`] implements `Sessions` in the test process and reports
//! everything it heard, so these tests say what the client puts on
//! the wire and what it does with the answers, without needing packetd.

use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::{Stream, StreamExt};
use packet_api::packet_server::{Packet, PacketServer};
use packet_api::{
    Address, Ax25Endpoint, Close, CloseReason, CloseReply, Event, Failed, FailureReason,
    FromEngine, Inp3Listen, ListenReply, Loss, LossReason, MonitorRequest, Port, PortsReply,
    Protocol, RecvMsgRequest, Reset, ResetReason, RoutesReply, RoutesRequest, SendMsgReply,
    Station, StatusReply, StatusRequest, endpoint, from_engine,
};
use tokio::sync::Notify;
use tonic::{Request, Response, Status};

use super::*;
use crate::circuit::{self, Circuit, Received};
use crate::config::services::{Address as ServiceAddress, ServicesConfig};
use crate::transport as engine_seam;
use crate::transport::{Answered, Info, Router};

/// What the engine greets a caller with, so a test can tell the
/// engine's bytes from its own.
const GREETING: &[u8] = b"N7LEM:LEMHUB} ";

const ENGINE_WINDOW: u32 = 64 * 1024;

const ENGINE_QUEUE: usize = 16;

// ── The engine under test ────────────────────────────────────────

/// What the engine does with a `Connect`.
#[derive(Clone)]
enum Answer {
    /// Establish the circuit, greet the caller, then echo.
    Converse(Established),
    /// Refuse it.
    Refuse(Failed),
    /// Establish it and read nothing until told to, so the caller
    /// feels the circuit's window rather than a queue of its own.
    Deaf(Established),
    Talkative(Established),
    Monologue(Established, u64),
    Break(Established, Status),
    Hangup(Established, Close),
    Interrupt(Established, Reset),
    Lose(Established, Loss),
}

/// What the engine heard from the client.
#[derive(Debug, Clone, PartialEq)]
enum Heard {
    /// It asked which ports the engine offers.
    AskedForPorts,
    /// It registered a listener.
    Registered(Box<ListenRequest>),
    /// It dialled out.
    Dialled(Box<packet_api::Endpoint>),
    /// It took a circuit from a listener.
    Took(u64),
    /// It sent bytes on a circuit.
    Data(Bytes),
    /// It sent a datagram outside any circuit.
    Datagram(Box<SendMsgRequest>),
    /// It said it was done with a circuit.
    Disconnected,
    Vanished,
    Binary(bool),
    Monitored,
}

/// A `Sessions` server that answers what a test told it to.
struct Double {
    /// What a `Connect` gets.
    answer: Answer,
    /// The circuits waiting for an `Accept`, in the order given.
    waiting: Mutex<VecDeque<Established>>,
    /// The ports the engine offers.
    ports: Vec<Port>,
    /// Everything the engine heard, for the test to assert on.
    heard: mpsc::UnboundedSender<Heard>,
    /// Released when a deaf engine should start reading.
    listening: Arc<Notify>,
    /// The reference the next `Listen` gets.
    next_listener: AtomicU64,
    /// How many more accepts to refuse, as an engine that has lost
    /// the client's listeners would.
    refusing: AtomicU64,
    talked: Arc<AtomicU64>,
    routes: Mutex<RoutesReply>,
    status: Mutex<StatusReply>,
    monitored: Mutex<Vec<Event>>,
    received: Mutex<Vec<packet_api::Message>>,
    monitor_fails: Mutex<Option<Status>>,
    receiving_fails: Mutex<Option<Status>>,
    absent: AtomicU64,
    monitor_ends: std::sync::atomic::AtomicBool,
}

/// The engine's half of a circuit stream.
type Replies = Pin<Box<dyn Stream<Item = Result<FromEngine, Status>> + Send>>;

impl Double {
    /// An engine that answers `answer` and offers `ports`.
    fn new(answer: Answer, ports: &[u32]) -> (Arc<Self>, mpsc::UnboundedReceiver<Heard>) {
        let (heard, overheard) = mpsc::unbounded_channel();
        let double = Self {
            answer,
            waiting: Mutex::new(VecDeque::new()),
            ports: ports
                .iter()
                .map(|p| Port {
                    name: format!("port{p}"),
                    station: None,
                    modem: "tw".into(),
                    channel: format!("ch{p}"),
                })
                .collect(),
            heard,
            listening: Arc::new(Notify::new()),
            next_listener: AtomicU64::new(1),
            refusing: AtomicU64::new(0),
            talked: Arc::new(AtomicU64::new(0)),
            routes: Mutex::new(RoutesReply::default()),
            status: Mutex::new(StatusReply::default()),
            monitored: Mutex::new(Vec::new()),
            received: Mutex::new(Vec::new()),
            monitor_fails: Mutex::new(None),
            receiving_fails: Mutex::new(None),
            absent: AtomicU64::new(0),
            monitor_ends: std::sync::atomic::AtomicBool::new(false),
        };
        (Arc::new(double), overheard)
    }

    /// Queue a circuit for the next `Accept` to take.
    fn waiting_on(self: &Arc<Self>, established: Established) -> &Arc<Self> {
        self.waiting.lock().unwrap().push_back(established);
        self
    }

    /// Refuse the next `count` accepts.
    fn refusing_accepts(self: &Arc<Self>, count: u64) -> &Arc<Self> {
        self.refusing.store(count, Ordering::Relaxed);
        self
    }

    fn knowing(self: &Arc<Self>, reply: RoutesReply) -> &Arc<Self> {
        *self.routes.lock().unwrap() = reply;
        self
    }

    fn reporting(self: &Arc<Self>, reply: StatusReply) -> &Arc<Self> {
        *self.status.lock().unwrap() = reply;
        self
    }

    fn monitoring(self: &Arc<Self>, events: Vec<Event>) -> &Arc<Self> {
        *self.monitored.lock().unwrap() = events;
        self
    }

    fn receiving(self: &Arc<Self>, messages: Vec<packet_api::Message>) -> &Arc<Self> {
        *self.received.lock().unwrap() = messages;
        self
    }

    fn failing_the_monitor(self: &Arc<Self>, status: Status) -> &Arc<Self> {
        *self.monitor_fails.lock().unwrap() = Some(status);
        self
    }

    fn failing_to_receive(self: &Arc<Self>, status: Status) -> &Arc<Self> {
        *self.receiving_fails.lock().unwrap() = Some(status);
        self
    }

    fn absent_for(self: &Arc<Self>, count: u64) -> &Arc<Self> {
        self.absent.store(count, Ordering::Relaxed);
        self
    }

    fn reported(&self) -> Result<Response<StatusReply>, Status> {
        if one_less(&self.absent) {
            return Err(Status::unavailable("the engine is not there"));
        }
        Ok(Response::new(self.status.lock().unwrap().clone()))
    }

    fn ending_the_monitor(self: &Arc<Self>) -> &Arc<Self> {
        self.monitor_ends.store(true, Ordering::Relaxed);
        self
    }

    async fn answer_dial(&self, from_client: tonic::Streaming<Outbound>, tx: ToClient) {
        match self.answer.clone() {
            Answer::Refuse(failed) => say(&tx, from_engine::Message::Failed(failed)).await,
            Answer::Converse(established) => {
                establish(&tx, established).await;
                tokio::spawn(converse(from_client, tx, self.heard.clone()));
            }
            Answer::Deaf(established) => {
                establish(&tx, established).await;
                // Hold the client's half without reading it: that is
                // what a far end that has stopped reading looks like.
                tokio::spawn(deaf(from_client, tx, self.listening.clone(), self.heard.clone()));
            }
            Answer::Break(established, status) => {
                establish(&tx, established).await;
                let _ = tx.send(Err(status)).await;
            }
            Answer::Monologue(established, length) => {
                establish(&tx, established).await;
                tokio::spawn(monologue(from_client, tx, self.talked.clone(), length));
            }
            Answer::Hangup(established, close) => {
                establish(&tx, established).await;
                say(&tx, from_engine::Message::Close(close)).await;
            }
            Answer::Interrupt(established, reset) => {
                interrupt(&tx, established, from_engine::Message::Reset(reset)).await;
            }
            Answer::Lose(established, loss) => {
                interrupt(&tx, established, from_engine::Message::Loss(loss)).await;
            }
            Answer::Talkative(established) => {
                establish(&tx, established).await;
                tokio::spawn(talk(from_client, tx, self.talked.clone()));
            }
        }
    }
}

#[tonic::async_trait]
impl Packet for Double {
    type AcceptStream = Replies;
    type DialStream = Replies;
    type RecvMsgStream = Pin<Box<dyn Stream<Item = Result<packet_api::Message, Status>> + Send>>;
    type MonitorStream = Pin<Box<dyn Stream<Item = Result<Event, Status>> + Send>>;

    async fn listen(
        &self,
        request: Request<ListenRequest>,
    ) -> Result<Response<ListenReply>, Status> {
        let _ = self.heard.send(Heard::Registered(Box::new(request.into_inner())));
        Ok(Response::new(ListenReply {
            listener: self.next_listener.fetch_add(1, Ordering::Relaxed),
        }))
    }

    async fn dial(
        &self,
        request: Request<tonic::Streaming<Outbound>>,
    ) -> Result<Response<Self::DialStream>, Status> {
        let mut from_client = request.into_inner();
        let first = from_client
            .message()
            .await?
            .and_then(|o| o.message)
            .ok_or_else(|| Status::invalid_argument("the client sent nothing"))?;
        let outbound::Message::Endpoint(endpoint) = first else {
            return Err(Status::invalid_argument("the first message must be the endpoint"));
        };
        let _ = self.heard.send(Heard::Dialled(Box::new(endpoint)));

        let (tx, rx) = mpsc::channel(ENGINE_QUEUE);
        self.answer_dial(from_client, tx).await;
        Ok(Response::new(replies(rx)))
    }

    async fn accept(
        &self,
        request: Request<tonic::Streaming<Inbound>>,
    ) -> Result<Response<Self::AcceptStream>, Status> {
        let mut from_client = request.into_inner();
        let first = from_client
            .message()
            .await?
            .and_then(|i| i.message)
            .ok_or_else(|| Status::invalid_argument("the client sent nothing"))?;
        let inbound::Message::Take(take) = first else {
            return Err(Status::invalid_argument("the first message must be a take"));
        };
        let _ = self.heard.send(Heard::Took(take.listener));
        if one_less(&self.refusing) {
            return Err(Status::unavailable("this engine has forgotten that listener"));
        }

        let (tx, rx) = mpsc::channel(ENGINE_QUEUE);
        let waiting = self.waiting.lock().unwrap().pop_front();
        match waiting {
            Some(established) => {
                establish(&tx, established).await;
                tokio::spawn(converse_inbound(from_client, tx, self.heard.clone()));
            }
            // Nothing is pending, so the accept waits: hold the
            // stream open and answer nothing, which is what blocking
            // looks like.
            None => {
                tokio::spawn(async move {
                    let _held = (from_client, tx);
                    std::future::pending::<()>().await;
                });
            }
        }
        Ok(Response::new(replies(rx)))
    }

    async fn send_msg(
        &self,
        request: Request<SendMsgRequest>,
    ) -> Result<Response<SendMsgReply>, Status> {
        let request = request.into_inner();
        let reply = match request.addressing {
            Some(send_msg_request::Addressing::Arngll(_)) => {
                SendMsgReply { acknowledged: true, tries: 2 }
            }
            _ => SendMsgReply { acknowledged: false, tries: 1 },
        };
        let _ = self.heard.send(Heard::Datagram(Box::new(request)));
        Ok(Response::new(reply))
    }

    async fn ports(&self, _: Request<PortsRequest>) -> Result<Response<PortsReply>, Status> {
        let _ = self.heard.send(Heard::AskedForPorts);
        Ok(Response::new(PortsReply { ports: self.ports.clone() }))
    }

    async fn hangup(&self, _: Request<CloseRequest>) -> Result<Response<CloseReply>, Status> {
        Err(Status::unimplemented("the tests do not close listeners"))
    }

    async fn recv_msg(
        &self,
        _: Request<RecvMsgRequest>,
    ) -> Result<Response<Self::RecvMsgStream>, Status> {
        if let Some(status) = self.receiving_fails.lock().unwrap().clone() {
            return Err(status);
        }
        let messages: Vec<Result<packet_api::Message, Status>> =
            self.received.lock().unwrap().iter().cloned().map(Ok).collect();
        Ok(Response::new(Box::pin(
            futures_util::stream::iter(messages).chain(futures_util::stream::pending()),
        )))
    }

    async fn monitor(
        &self,
        _: Request<MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        let _ = self.heard.send(Heard::Monitored);
        if let Some(status) = self.monitor_fails.lock().unwrap().clone() {
            return Err(status);
        }
        let events: Vec<Result<Event, Status>> =
            self.monitored.lock().unwrap().iter().cloned().map(Ok).collect();
        Ok(Response::new(feed(events, self.monitor_ends.load(Ordering::Relaxed))))
    }

    async fn routes(&self, _: Request<RoutesRequest>) -> Result<Response<RoutesReply>, Status> {
        Ok(Response::new(self.routes.lock().unwrap().clone()))
    }

    async fn status(&self, _: Request<StatusRequest>) -> Result<Response<StatusReply>, Status> {
        self.reported()
    }
}

fn one_less(count: &AtomicU64) -> bool {
    count.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok()
}

fn feed(
    events: Vec<Result<Event, Status>>,
    ends: bool,
) -> Pin<Box<dyn Stream<Item = Result<Event, Status>> + Send>> {
    let events = futures_util::stream::iter(events);
    if ends { Box::pin(events) } else { Box::pin(events.chain(futures_util::stream::pending())) }
}

type ToClient = mpsc::Sender<Result<FromEngine, Status>>;

enum Said {
    Data(Vec<u8>),
    Disconnect,
    Binary(bool),
    First,
}

impl From<outbound::Message> for Said {
    fn from(message: outbound::Message) -> Self {
        match message {
            outbound::Message::Data(bytes) => Self::Data(bytes),
            outbound::Message::Disconnect(_) => Self::Disconnect,
            outbound::Message::Binary(binary) => Self::Binary(binary),
            outbound::Message::Endpoint(_) => Self::First,
        }
    }
}

impl From<inbound::Message> for Said {
    fn from(message: inbound::Message) -> Self {
        match message {
            inbound::Message::Data(bytes) => Self::Data(bytes),
            inbound::Message::Disconnect(_) => Self::Disconnect,
            inbound::Message::Binary(binary) => Self::Binary(binary),
            inbound::Message::Take(_) => Self::First,
        }
    }
}

fn overhear(heard: &mpsc::UnboundedSender<Heard>, said: &Said) {
    let _ = match said {
        Said::Data(bytes) => heard.send(Heard::Data(Bytes::from(bytes.clone()))),
        Said::Disconnect => heard.send(Heard::Disconnected),
        Said::Binary(binary) => heard.send(Heard::Binary(*binary)),
        Said::First => Ok(()),
    };
}

async fn echo(tx: &ToClient, said: Said) -> ControlFlow<()> {
    match said {
        Said::Data(bytes) => {
            if tx.send(Ok(engine_says(from_engine::Message::Data(bytes)))).await.is_err() {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
        Said::Disconnect => {
            say(tx, from_engine::Message::Close(normal_close())).await;
            ControlFlow::Break(())
        }
        Said::Binary(_) => ControlFlow::Continue(()),
        Said::First => ControlFlow::Break(()),
    }
}

/// Greet the caller, then echo what it sends until it is done.
async fn converse(
    mut from_client: tonic::Streaming<Outbound>,
    tx: ToClient,
    heard: mpsc::UnboundedSender<Heard>,
) {
    say(&tx, from_engine::Message::Data(GREETING.to_vec())).await;
    while let Ok(Some(Outbound { message: Some(message) })) = from_client.message().await {
        let said = Said::from(message);
        overhear(&heard, &said);
        if echo(&tx, said).await.is_break() {
            return;
        }
    }
    let _ = heard.send(Heard::Vanished);
}

/// The same, for a circuit the engine accepted rather than dialled.
async fn converse_inbound(
    mut from_client: tonic::Streaming<Inbound>,
    tx: ToClient,
    heard: mpsc::UnboundedSender<Heard>,
) {
    say(&tx, from_engine::Message::Data(GREETING.to_vec())).await;
    while let Ok(Some(Inbound { message: Some(message) })) = from_client.message().await {
        let said = Said::from(message);
        overhear(&heard, &said);
        if echo(&tx, said).await.is_break() {
            return;
        }
    }
}

/// Read a circuit and report what came, answering nothing.
///
/// A deaf engine must not echo: the test is already holding a window
/// full of unread bytes, and answering them would close the other
/// window instead of proving this one reopened.
async fn drain(mut from_client: tonic::Streaming<Outbound>, heard: mpsc::UnboundedSender<Heard>) {
    while let Ok(Some(Outbound { message: Some(message) })) = from_client.message().await {
        let said = Said::from(message);
        overhear(&heard, &said);
        if matches!(said, Said::Disconnect | Said::First) {
            return;
        }
    }
}

async fn deaf(
    from_client: tonic::Streaming<Outbound>,
    tx: ToClient,
    listening: Arc<Notify>,
    heard: mpsc::UnboundedSender<Heard>,
) {
    listening.notified().await;
    drain(from_client, heard).await;
    drop(tx);
}

async fn monologue(
    from_client: tonic::Streaming<Outbound>,
    tx: ToClient,
    talked: Arc<AtomicU64>,
    length: u64,
) {
    let _held = from_client;
    let chunk = vec![0x42; 1024];
    for _ in 0..length {
        if tx.send(Ok(engine_says(from_engine::Message::Data(chunk.clone())))).await.is_err() {
            return;
        }
        talked.fetch_add(1, Ordering::Relaxed);
    }
    say(&tx, from_engine::Message::Close(normal_close())).await;
}

async fn talk(from_client: tonic::Streaming<Outbound>, tx: ToClient, talked: Arc<AtomicU64>) {
    let _held = from_client;
    let chunk = vec![0x42; 1024];
    while tx.send(Ok(engine_says(from_engine::Message::Data(chunk.clone())))).await.is_ok() {
        talked.fetch_add(1, Ordering::Relaxed);
    }
}

async fn interrupt(tx: &ToClient, established: Established, between: from_engine::Message) {
    establish(tx, established).await;
    say(tx, from_engine::Message::Data(GREETING.to_vec())).await;
    say(tx, between).await;
    say(tx, from_engine::Message::Data(b"B\r".to_vec())).await;
}

async fn establish(tx: &ToClient, established: Established) {
    say(tx, from_engine::Message::Established(established)).await;
}

async fn say(tx: &ToClient, message: from_engine::Message) {
    let _ = tx.send(Ok(engine_says(message))).await;
}

fn normal_close() -> Close {
    Close { reason: CloseReason::Normal as i32, detail: String::new() }
}

fn engine_says(message: from_engine::Message) -> FromEngine {
    FromEngine { message: Some(message) }
}

fn replies(rx: mpsc::Receiver<Result<FromEngine, Status>>) -> Replies {
    Box::pin(futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|message| (message, rx))
    }))
}

/// Attach to `double` with nobody listening to what it reports.
async fn attach(double: Arc<Double>) -> Attached {
    let (monitor, _) = broadcast::channel(16);
    let (datagrams, _) = broadcast::channel(16);
    Attached::attach(&serve(double).await, listeners(), monitor, datagrams)
}

/// Serve `double` on a loopback port, and give back what to dial.
async fn serve(double: Arc<Double>) -> config::tnc::Address {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let address = listener.local_addr().expect("the port just bound");
    listener.set_nonblocking(true).expect("a non-blocking listener");
    let listener = tokio::net::TcpListener::from_std(listener).expect("a tokio listener");
    let incoming = futures_util::stream::unfold(listener, |listener| async move {
        Some((listener.accept().await.map(|(stream, _)| stream), listener))
    });
    tokio::spawn(async move {
        let _ = tonic::transport::Server::builder()
            .initial_stream_window_size(ENGINE_WINDOW)
            .add_service(PacketServer::from_arc(double))
            .serve_with_incoming(incoming)
            .await;
    });
    config::tnc::Address::parse(&format!("http://{address}")).expect("a well-formed address")
}

// ── Fixtures ─────────────────────────────────────────────────────

fn id(name: &str) -> station::Id {
    station::Id::parse(name).expect("a callsign")
}

fn wire(callsign: &str, ssid: u32) -> Station {
    Station { callsign: callsign.to_owned(), ssid }
}

/// The engine's spelling of a station, SSID and all.
fn at(callsign: &str) -> Address {
    Address { address: Some(packet_api::address::Address::Station((&id(callsign)).into())) }
}

fn established(local: &str, remote: &str, on: Option<&str>) -> Established {
    Established {
        circuit_id: 1,
        protocol: Protocol::Ax25 as i32,
        port: on.map(str::to_owned),
        remote: Some(at(remote)),
        local: Some(at(local)),
        user: None,
        authenticated: false,
        local_echo: false,
    }
}

fn a_call_to(dst: &str) -> Endpoint {
    Endpoint::Ax25 {
        port: Some(crate::types::port::Name::parse("port1").unwrap()),
        dst: id(dst),
        via: Vec::new(),
        src: id("N7LEM"),
    }
}

/// N7LEM, whose BBS answers at N7LEM-1 and advertises LEMBBS.
fn destinations() -> Destinations {
    let mut config = crate::config::Config::new(crate::config::StationConfig::new(id("N7LEM")));
    config.services = Some(ServicesConfig {
        bbs: Some(crate::config::MailConfig {
            address: vec![
                ServiceAddress::Ax25 {
                    id: id("N7LEM-1"),
                    ports: crate::config::services::Ports::Every,
                },
                ServiceAddress::Netrom {
                    alias: netrom::Alias::parse("LEMBBS").expect("an alias"),
                    quality: netrom::routing::Quality::new(200).expect("a quality"),
                },
            ],
            ..Default::default()
        }),
        ..ServicesConfig::default()
    });
    Destinations::from_config(&config).expect("no two services at one callsign")
}

fn listeners() -> Listeners {
    Listeners::new(&id("N7LEM"), None, &destinations())
}

fn offering(names: &[&str]) -> BTreeMap<port::Num, engine_seam::Port> {
    names
        .iter()
        .enumerate()
        .map(|(at, name)| {
            let num = port::Num::new(u16::try_from(at + 1).unwrap()).unwrap();
            (
                num,
                engine_seam::Port {
                    num,
                    name: port::Name::parse(name).unwrap(),
                    station: None,
                    modem: "tw".to_owned(),
                    channel: (*name).to_owned(),
                },
            )
        })
        .collect()
}

#[test]
fn a_service_that_answers_on_some_ports_is_listened_for_on_those_alone() {
    let mut config = crate::config::Config::new(crate::config::StationConfig::new(id("N7LEM")));
    config.services = Some(ServicesConfig {
        bbs: Some(crate::config::MailConfig {
            address: vec![ServiceAddress::Ax25 {
                id: id("N7LEM-1"),
                ports: crate::config::services::Ports::Only(vec![
                    crate::types::port::Name::parse("vhf0").unwrap(),
                    crate::types::port::Name::parse("udp0").unwrap(),
                ]),
            }],
            ..Default::default()
        }),
        ..ServicesConfig::default()
    });
    let destinations = Destinations::from_config(&config).unwrap();

    let ax25: Vec<Ax25Listen> = Listeners::new(&id("N7LEM"), None, &destinations)
        .requests(&offering(&["vhf0", "vhf1", "udp0"]))
        .into_iter()
        .filter_map(|wanted| match wanted.request.listen {
            Some(listen_request::Listen::Ax25(listen)) => Some(listen),
            _ => None,
        })
        .collect();

    assert_eq!(
        ax25,
        vec![
            Ax25Listen { station: Some(wire("N7LEM", 0)), ports: Vec::new() },
            Ax25Listen {
                station: Some(wire("N7LEM", 1)),
                ports: vec!["vhf0".to_owned(), "udp0".to_owned()]
            },
        ],
        "the names the config gave, numbered as the engine numbers them"
    );

    let ax25: Vec<Ax25Listen> = Listeners::new(&id("N7LEM"), None, &destinations)
        .requests(&offering(&["vhf1"]))
        .into_iter()
        .filter_map(|wanted| match wanted.request.listen {
            Some(listen_request::Listen::Ax25(listen)) => Some(listen),
            _ => None,
        })
        .collect();

    assert_eq!(
        ax25,
        vec![Ax25Listen { station: Some(wire("N7LEM", 0)), ports: Vec::new() }],
        "a service whose every port is one this engine does not offer is not listened for at all"
    );
}

/// A router that records the circuits that reached it.
struct Recorder(mpsc::UnboundedSender<(Info, Circuit)>);

#[async_trait::async_trait]
impl Router for Recorder {
    async fn route(&self, info: Info, circuit: Circuit) -> Answered {
        let _ = self.0.send((info, circuit));
        Answered::Transfer
    }
}

/// What the engine was asked as each attachment started: its ports,
/// then the listeners to hold.  What happens on the circuits is
/// ignored, so this reads as the attachments themselves.
async fn attachments(overheard: &mut mpsc::UnboundedReceiver<Heard>, count: usize) -> Vec<Heard> {
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while seen.len() < count {
        match tokio::time::timeout_at(deadline, overheard.recv()).await {
            Ok(Some(heard @ (Heard::AskedForPorts | Heard::Registered(_)))) => seen.push(heard),
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => {
                panic!("the engine was asked {} thing(s), not {count}", seen.len())
            }
        }
    }
    seen
}

fn on_ax25(callsign: &str, ssid: u32) -> Heard {
    Heard::Registered(Box::new(ListenRequest {
        listen: Some(listen_request::Listen::Ax25(Ax25Listen {
            station: Some(wire(callsign, ssid)),
            ports: Vec::new(),
        })),
        backlog: None,
    }))
}

fn advertising(aliases: &[(&str, u32)]) -> Vec<Advertisement> {
    aliases
        .iter()
        .map(|(alias, quality)| Advertisement {
            alias: Some(Alias { alias: (*alias).to_owned() }),
            quality: *quality,
        })
        .collect()
}

fn on_netrom(callsign: &str, ssid: u32, aliases: &[(&str, u32)]) -> Heard {
    Heard::Registered(Box::new(ListenRequest {
        listen: Some(listen_request::Listen::Netrom(NetromListen {
            station: Some(wire(callsign, ssid)),
            advertise: advertising(aliases),
        })),
        backlog: None,
    }))
}

fn on_inp3(callsign: &str, ssid: u32, aliases: &[(&str, u32)]) -> Heard {
    Heard::Registered(Box::new(ListenRequest {
        listen: Some(listen_request::Listen::Inp3(Inp3Listen {
            station: Some(wire(callsign, ssid)),
            advertise: advertising(aliases),
        })),
        backlog: None,
    }))
}

/// What N7LEM asks the engine to hold: AX.25 on its own callsign and
/// on the BBS's, NET/ROM and INP3 on its own advertising nothing --
/// the node's alias is the engine's -- and NET/ROM and INP3 on the
/// BBS's callsign advertising LEMBBS as reaching it.
fn asked_for() -> Vec<Heard> {
    vec![
        Heard::AskedForPorts,
        on_ax25("N7LEM", 0),
        on_ax25("N7LEM", 1),
        on_netrom("N7LEM", 0, &[]),
        on_inp3("N7LEM", 0, &[]),
        on_netrom("N7LEM", 1, &[("LEMBBS", 200)]),
        on_inp3("N7LEM", 1, &[("LEMBBS", 200)]),
        Heard::Registered(Box::new(ListenRequest {
            listen: Some(listen_request::Listen::Rose(RoseListen { address: None })),
            backlog: None,
        })),
    ]
}

/// Wait for the engine to say it heard `expected`, ignoring whatever
/// it heard first.
async fn heard(overheard: &mut mpsc::UnboundedReceiver<Heard>, expected: &Heard) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let next = tokio::time::timeout_at(deadline, overheard.recv())
            .await
            .unwrap_or_else(|_| panic!("the engine never heard {expected:?}"));
        match next {
            Some(heard) if &heard == expected => return,
            Some(_) => {}
            None => panic!("the engine stopped listening before it heard {expected:?}"),
        }
    }
}

// ── Outbound ─────────────────────────────────────────────────────

#[tokio::test]
async fn a_call_that_is_answered_moves_bytes_both_ways() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", Some("port1"))), &[1]);
    let engine = attach(double).await;

    let mut circuit =
        engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered").circuit;

    // The endpoint is the first thing on the wire, and it says
    // everything the operator dialled.
    heard(
        &mut overheard,
        &Heard::Dialled(Box::new(packet_api::Endpoint {
            endpoint: Some(endpoint::Endpoint::Ax25(Ax25Endpoint {
                dst: Some(wire("VK2DOT", 0)),
                src: Some(wire("N7LEM", 0)),
                via: Vec::new(),
                port: Some("port1".to_owned()),
                paclen: None,
                report_outstanding: false,
            })),
        })),
    )
    .await;

    assert_eq!(circuit.recv().await, Ok(Received::Data(Bytes::from_static(GREETING))));
    circuit.send(Bytes::from_static(b"BBS\r")).await.expect("the circuit took it");
    heard(&mut overheard, &Heard::Data(Bytes::from_static(b"BBS\r"))).await;
    assert_eq!(circuit.recv().await, Ok(Received::Data(Bytes::from_static(b"BBS\r"))));

    // Disconnecting says so on the circuit, and reads as the end of
    // the conversation here.
    circuit.disconnect();
    heard(&mut overheard, &Heard::Disconnected).await;
    assert_eq!(circuit.recv().await, Err(circuit::Error::Disconnected));
}

#[tokio::test]
async fn a_session_going_binary_tells_the_engine_between_its_data() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", Some("port1"))), &[1]);
    let engine = attach(double).await;
    let circuit = engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered").circuit;
    let sender = circuit.sender();

    sender.send(Bytes::from_static(b"YAPP\r")).await.expect("the circuit took it");
    sender.set_terminal(circuit::Terminal::Binary(true)).await.expect("the circuit took it");
    sender.send(Bytes::from_static(b"\x05\x01")).await.expect("the circuit took it");
    sender.set_terminal(circuit::Terminal::Binary(false)).await.expect("the circuit took it");

    heard(&mut overheard, &Heard::Data(Bytes::from_static(b"YAPP\r"))).await;
    heard(&mut overheard, &Heard::Binary(true)).await;
    heard(&mut overheard, &Heard::Data(Bytes::from_static(b"\x05\x01"))).await;
    heard(&mut overheard, &Heard::Binary(false)).await;
}

#[tokio::test]
async fn an_answered_call_reports_the_engines_circuit_and_the_port_it_settled_on() {
    let answered = Established { circuit_id: 7, ..established("N7LEM", "VK2DOT", Some("port2")) };
    let (double, _overheard) = Double::new(Answer::Converse(answered), &[1, 2]);
    let engine = attach(double).await;

    let opened = engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered");
    assert_eq!(opened.id, CircuitId(7));
    assert_eq!(opened.port.as_deref(), Some("port2"));
}

#[tokio::test]
async fn a_call_the_engine_refuses_says_why() {
    let failed = Failed {
        reason: FailureReason::NoRoute as i32,
        detail: "nothing heard from VK2DOT".to_owned(),
    };
    let (double, _overheard) = Double::new(Answer::Refuse(failed), &[1]);
    let engine = attach(double).await;

    assert_eq!(
        engine.connect(a_call_to("VK2DOT")).await.err(),
        Some(EngineError::Failed("no route: nothing heard from VK2DOT".to_owned()))
    );
}

#[tokio::test]
async fn a_circuit_the_engine_closes_says_why() {
    let close = Close {
        reason: CloseReason::LinkFailure as i32,
        detail: "T1 retries exhausted".to_owned(),
    };
    let (double, _overheard) =
        Double::new(Answer::Hangup(established("N7LEM", "VK2DOT", Some("port1")), close), &[1]);
    let engine = attach(double).await;

    let mut circuit =
        engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered").circuit;
    assert_eq!(
        circuit.recv().await,
        Ok(Received::Closed(circuit::Close {
            reason: circuit::Reason::LinkFailure,
            detail: "T1 retries exhausted".to_owned(),
        }))
    );
}

#[tokio::test]
async fn a_reset_on_a_circuit_is_read_as_one_and_the_circuit_goes_on() {
    let reset = Reset { reason: ResetReason::Remote as i32, detail: "SABM while up".to_owned() };
    let (double, _overheard) =
        Double::new(Answer::Interrupt(established("N7LEM", "VK2DOT", Some("port1")), reset), &[1]);
    let engine = attach(double).await;

    let mut circuit =
        engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered").circuit;
    assert_eq!(circuit.recv().await, Ok(Received::Data(Bytes::from_static(GREETING))));
    assert_eq!(
        circuit.recv().await,
        Ok(Received::Reset(circuit::Reset {
            reason: circuit::ResetReason::Remote,
            detail: "SABM while up".to_owned(),
        }))
    );
    assert_eq!(circuit.recv().await, Ok(Received::Data(Bytes::from_static(b"B\r"))));
}

#[tokio::test]
async fn a_reset_the_engine_does_not_explain_is_the_engine_failing() {
    let reset = Reset { reason: ResetReason::Unspecified as i32, detail: String::new() };
    let (double, _overheard) =
        Double::new(Answer::Interrupt(established("N7LEM", "VK2DOT", Some("port1")), reset), &[1]);
    let engine = attach(double).await;

    let mut circuit =
        engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered").circuit;
    assert_eq!(circuit.recv().await, Ok(Received::Data(Bytes::from_static(GREETING))));
    assert_eq!(
        circuit.recv().await,
        Ok(Received::Closed(circuit::Close {
            reason: circuit::Reason::EngineFailure,
            detail: "the engine named no reset reason".to_owned(),
        }))
    );
}

#[tokio::test]
async fn a_loss_on_a_circuit_is_read_as_one_and_the_circuit_goes_on() {
    let loss = Loss { reason: LossReason::BoundExceeded as i32, detail: "65537 bytes".to_owned() };
    let (double, _overheard) =
        Double::new(Answer::Lose(established("N7LEM", "VK2DOT", Some("port1")), loss), &[1]);
    let engine = attach(double).await;

    let mut circuit =
        engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered").circuit;
    assert_eq!(circuit.recv().await, Ok(Received::Data(Bytes::from_static(GREETING))));
    assert_eq!(
        circuit.recv().await,
        Ok(Received::Lost(circuit::Loss {
            reason: circuit::LossReason::BoundExceeded,
            detail: "65537 bytes".to_owned(),
        }))
    );
    assert_eq!(circuit.recv().await, Ok(Received::Data(Bytes::from_static(b"B\r"))));
}

#[tokio::test]
async fn a_loss_the_engine_does_not_explain_is_the_engine_failing() {
    let loss = Loss { reason: LossReason::Unspecified as i32, detail: String::new() };
    let (double, _overheard) =
        Double::new(Answer::Lose(established("N7LEM", "VK2DOT", Some("port1")), loss), &[1]);
    let engine = attach(double).await;

    let mut circuit =
        engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered").circuit;
    assert_eq!(circuit.recv().await, Ok(Received::Data(Bytes::from_static(GREETING))));
    assert_eq!(
        circuit.recv().await,
        Ok(Received::Closed(circuit::Close {
            reason: circuit::Reason::EngineFailure,
            detail: "the engine named no loss reason".to_owned(),
        }))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_hangs_up_and_lets_go_at_once_still_says_goodbye() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", Some("port1"))), &[1]);
    let engine = attach(double).await;

    let circuit = engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered").circuit;
    circuit.send(Bytes::from_static(b"73")).await.expect("the circuit took it");
    circuit.disconnect();
    drop(circuit);

    let mut on_the_circuit = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !matches!(on_the_circuit.last(), Some(Heard::Disconnected | Heard::Vanished)) {
        let Ok(next) = tokio::time::timeout_at(deadline, overheard.recv()).await else {
            break;
        };
        if let heard @ (Heard::Data(_) | Heard::Disconnected | Heard::Vanished) =
            next.expect("the engine is still listening")
        {
            on_the_circuit.push(heard);
        }
    }
    assert_eq!(on_the_circuit, vec![Heard::Data(Bytes::from_static(b"73")), Heard::Disconnected]);
}

#[tokio::test]
async fn a_reader_that_stops_reading_stops_the_writer() {
    let (double, mut overheard) =
        Double::new(Answer::Deaf(established("N7LEM", "VK2DOT", Some("port1"))), &[1]);
    let listening = double.listening.clone();
    let engine = attach(double).await;

    let circuit = engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered").circuit;

    // The engine is not reading, so the circuit's window closes and
    // the writer stops.  Nothing takes bytes on the engine's behalf
    // without bound: what stops the writer is the circuit's window.
    let chunk = Bytes::from(vec![0x42; 1024]);
    let mut accepted = 0usize;
    while let Ok(result) =
        tokio::time::timeout(Duration::from_millis(250), circuit.send(chunk.clone())).await
    {
        result.expect("the circuit is still open");
        accepted += 1;
        assert!(accepted < 2048, "the writer never stopped: {accepted} KiB went out");
    }
    // hyper holds one body chunk while it waits for window, and tonic
    // fills that chunk with everything queued when hyper took it: a
    // full queue's worth, before the queue fills again behind it.
    let window = ENGINE_WINDOW as usize / 1024;
    assert_eq!(
        accepted,
        window + 2 * super::circuit::QUEUE,
        "the engine's window is {window} KiB, hyper holds {} more, and the client queues {} more",
        super::circuit::QUEUE,
        super::circuit::QUEUE
    );

    // It is backpressure, not a hang: the writer runs again once the
    // engine reads, and everything it wrote arrives in order.
    listening.notify_waiters();
    tokio::time::timeout(
        Duration::from_secs(10),
        circuit.send(Bytes::from_static(b"the last word")),
    )
    .await
    .expect("the writer resumed")
    .expect("the circuit is still open");
    heard(&mut overheard, &Heard::Data(Bytes::from_static(b"the last word"))).await;
}

#[tokio::test]
async fn a_session_that_stops_reading_stops_the_engine() {
    let (double, _overheard) =
        Double::new(Answer::Talkative(established("N7LEM", "VK2DOT", Some("port1"))), &[1]);
    let talked = double.talked.clone();
    let engine = attach(double).await;

    let mut circuit =
        engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered").circuit;

    tokio::time::sleep(Duration::from_millis(500)).await;
    let absorbed = talked.load(Ordering::Relaxed) as usize;
    // As above: hyper holds one chunk of what the engine queued while
    // it waits for window, and the engine's stream fills again behind it.
    let window = WINDOW as usize / 1024;
    assert_eq!(
        absorbed,
        window + 2 * ENGINE_QUEUE,
        "urf's window is {window} KiB, hyper holds {ENGINE_QUEUE} more, and the engine's stream holds {ENGINE_QUEUE} more"
    );

    for _ in 0..absorbed {
        assert_eq!(circuit.recv().await, Ok(Received::Data(Bytes::from(vec![0x42; 1024]))));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(talked.load(Ordering::Relaxed) as usize > absorbed, "the engine never resumed");
}

#[tokio::test]
async fn a_stream_nobody_reads_any_longer_is_read_to_its_end_so_the_engine_says_all_it_has() {
    let monologue = 4 * u64::from(WINDOW) / 1024;
    let (double, _overheard) = Double::new(
        Answer::Monologue(established("N7LEM", "VK2DOT", Some("port1")), monologue),
        &[1],
    );
    let talked = double.talked.clone();
    let engine = attach(double).await;

    let (_sending, unsent) = mpsc::channel(super::circuit::QUEUE);
    let first =
        Outbound { message: Some(outbound::Message::Endpoint((&a_call_to("VK2DOT")).into())) };
    let mut stream = engine
        .sessions
        .clone()
        .dial(super::circuit::requests(first, unsent, CancellationToken::new()))
        .await
        .expect("the engine answered")
        .into_inner();
    super::circuit::opened(&mut stream).await.expect("the engine opened the circuit");

    let (asks, asked) = mpsc::channel(1);
    drop(asks);
    let (relayed, mut handed_on) = mpsc::channel(1);
    tokio::time::timeout(Duration::from_secs(10), super::circuit::relay(stream, asked, relayed))
        .await
        .expect("the relay read the stream to its end");
    assert_eq!(talked.load(Ordering::Relaxed), monologue);
    assert!(handed_on.recv().await.is_none(), "nobody asked, so nothing was handed on");
}

#[tokio::test]
async fn a_circuit_stream_that_fails_is_the_engine_failing() {
    let (double, _overheard) = Double::new(
        Answer::Break(
            established("N7LEM", "VK2DOT", Some("port1")),
            Status::internal("the link thread panicked"),
        ),
        &[1],
    );
    let engine = attach(double).await;
    let mut circuit =
        engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered").circuit;
    assert_eq!(
        circuit.recv().await,
        Ok(Received::Closed(circuit::Close {
            reason: circuit::Reason::EngineFailure,
            detail: "the link thread panicked".to_owned(),
        }))
    );
}

#[tokio::test]
async fn a_datagram_goes_out_as_an_unnumbered_frame() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", Some("port1"))), &[1]);
    let engine = attach(double).await;

    engine
        .send_ui(
            &crate::types::port::Name::parse("port2").unwrap(),
            id("N7LEM-9"),
            id("BEACON"),
            &[id("WIDE1-1")],
            Bytes::from_static(b"N7LEM is here"),
        )
        .await
        .expect("the engine took it");

    heard(
        &mut overheard,
        &Heard::Datagram(Box::new(SendMsgRequest {
            port: "port2".to_owned(),
            addressing: Some(send_msg_request::Addressing::Ax25(Ax25Datagram {
                src: Some(wire("N7LEM", 9)),
                dst: Some(wire("BEACON", 0)),
                via: vec![wire("WIDE1", 1)],
                pid: None,
            })),
            payload: b"N7LEM is here".to_vec(),
            ack: None,
        })),
    )
    .await;
}

#[tokio::test]
async fn the_routing_tables_are_read_from_the_engine() {
    let (double, _overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1]);
    double.knowing(RoutesReply {
        destinations: vec![packet_api::Destination {
            station: Some(wire("VK3XYZ", 0)),
            alias: Some(Alias { alias: "MELB".to_owned() }),
            neighbor: Some(wire("VK2DOT", 2)),
            quality: 192,
            obsolescence: 6,
            port: "port1".to_owned(),
            hops: None,
            rtt_ms: None,
        }],
        neighbors: vec![packet_api::Neighbor {
            station: Some(wire("VK2DOT", 2)),
            port: "port1".to_owned(),
            quality: 192,
            locked: false,
        }],
    });
    let engine = attach(double).await;

    assert_eq!(
        engine.routes().await,
        Ok(netrom::routing::Tables {
            destinations: vec![netrom::routing::Destination {
                station: id("VK3XYZ"),
                alias: Some(netrom::Alias::parse("MELB").expect("an alias")),
                neighbor: id("VK2DOT-2"),
                quality: netrom::routing::Quality::new(192).expect("a quality"),
                word: netrom::routing::Word::Netrom { obsolescence: 6 },
                port: crate::types::port::Name::parse("port1").unwrap(),
            }],
            neighbors: vec![netrom::routing::Neighbor {
                station: id("VK2DOT-2"),
                port: crate::types::port::Name::parse("port1").unwrap(),
                quality: netrom::routing::Quality::new(192).expect("a quality"),
                locked: false,
            }],
        })
    );
}

#[tokio::test]
async fn the_engines_status_is_read_from_the_engine() {
    let (double, _overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1]);
    double.reporting(StatusReply {
        listeners: vec![packet_api::ListenerStatus {
            listener: 1,
            protocol: Protocol::Ax25 as i32,
            address: Some(at("N7LEM")),
            ports: Vec::new(),
            backlog: 4,
            pending: 0,
        }],
        circuits: vec![packet_api::CircuitStatus {
            circuit_id: 7,
            protocol: Protocol::Ax25 as i32,
            remote: Some(at("VK2DOT-2")),
            local: Some(at("N7LEM")),
            port: Some("port1".to_owned()),
            opened_unix_ms: 1_800_000_000_000,
            inbound: true,
            user: None,
        }],
    });
    let engine = attach(double).await;

    assert_eq!(
        engine.status().await,
        Ok(engine_seam::Status {
            listeners: vec![engine_seam::ListenerStatus {
                protocol: engine_seam::Protocol::Ax25,
                address: Some(engine_seam::Address::Station(id("N7LEM"))),
                ports: Vec::new(),
                backlog: 4,
                pending: 0,
            }],
            circuits: vec![engine_seam::CircuitStatus {
                circuit: CircuitId(7),
                protocol: engine_seam::Protocol::Ax25,
                remote: engine_seam::Address::Station(id("VK2DOT-2")),
                local: engine_seam::Address::Station(id("N7LEM")),
                user: None,
                port: Some(crate::types::port::Name::parse("port1").unwrap()),
                opened: jiff::Timestamp::from_millisecond(1_800_000_000_000).expect("a time"),
                inbound: true,
            }],
        })
    );
}

#[tokio::test]
async fn the_ports_the_engine_offers_are_read_as_the_attachment_starts() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1, 3]);
    let engine = attach(double).await;

    heard(&mut overheard, &Heard::AskedForPorts).await;

    // The cache is written just after the reply lands, so give the
    // attachment a moment to record it.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while engine.ports().is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let described = |num: u16, n: u16| crate::transport::Port {
        name: port::Name::parse(&format!("port{n}")).unwrap(),
        num: port::Num::new(num).unwrap(),
        station: None,
        modem: "tw".into(),
        channel: format!("ch{n}"),
    };
    assert_eq!(
        engine.ports(),
        BTreeMap::from([
            (port::Num::new(1).unwrap(), described(1, 1)),
            (port::Num::new(2).unwrap(), described(2, 3)),
        ])
    );
}

// ── What the station hears ───────────────────────────────────────

#[tokio::test]
async fn a_frame_the_engine_monitors_reaches_the_monitor() {
    let (double, _overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1]);
    double.monitoring(vec![Event {
        event: Some(event::Event::Frame(packet_api::MonitoredFrame {
            port: "port1".to_owned(),
            src: Some(wire("VK2DOT", 0)),
            dst: Some(wire("N7LEM", 0)),
            via: Vec::new(),
            frame: vec![0x9c, 0x6e, 0x98, 0x8a, 0x9a, 0x40, 0x60],
            at_unix_ms: 1_800_000_000_500,
            transmitted: false,
            protocol: packet_api::FrameProtocol::Ax25 as i32,
            modulus: packet_api::Modulus::Unspecified as i32,
            ..Default::default()
        })),
    }]);
    let (monitor, mut heard_by_urf) = broadcast::channel(16);
    let (datagrams, _) = broadcast::channel(16);
    let _engine = Attached::attach(&serve(double).await, listeners(), monitor, datagrams);

    let frame = tokio::time::timeout(Duration::from_secs(10), heard_by_urf.recv())
        .await
        .expect("the frame reached the monitor")
        .expect("the monitor is still there");
    assert_eq!(
        frame,
        MonitorFrame {
            port: crate::types::port::Name::parse("port1").unwrap(),
            direction: crate::events::Direction::Rx,
            raw: Bytes::from_static(&[0x9c, 0x6e, 0x98, 0x8a, 0x9a, 0x40, 0x60]),
            timestamp: jiff::Timestamp::from_millisecond(1_800_000_000_500).expect("a time"),
        }
    );
}

#[tokio::test]
async fn a_datagram_the_engine_receives_reaches_a_subscriber() {
    let (double, _overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1]);
    double.receiving(vec![packet_api::Message {
        port: "port1".to_owned(),
        addressing: Some(packet_api::message::Addressing::Ax25(Ax25Datagram {
            src: Some(wire("W1AW", 0)),
            dst: Some(wire("APRS", 0)),
            via: vec![wire("WIDE1", 1)],
            pid: Some(0xF0),
        })),
        payload: b"!4200.00N/07200.00W#".to_vec(),
        at_unix_ms: 1_800_000_000_000,
    }]);
    let (monitor, _) = broadcast::channel(16);
    let (datagrams, mut received_by_urf) = broadcast::channel(16);
    let _engine = Attached::attach(&serve(double).await, listeners(), monitor, datagrams);

    let datagram = tokio::time::timeout(Duration::from_secs(10), received_by_urf.recv())
        .await
        .expect("the datagram reached a subscriber")
        .expect("the subscriber is still there");
    assert_eq!(
        datagram,
        Datagram::Ui {
            port: crate::types::port::Name::parse("port1").unwrap(),
            src: id("W1AW"),
            dst: id("APRS"),
            via: vec![id("WIDE1-1")],
            pid: 0xF0,
            payload: Bytes::from_static(b"!4200.00N/07200.00W#"),
            at: jiff::Timestamp::from_millisecond(1_800_000_000_000).expect("a time"),
        }
    );
}

// ── Inbound ──────────────────────────────────────────────────────

#[tokio::test]
async fn an_attachment_that_listens_for_nothing_still_dials_out() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", Some("port1"))), &[1]);
    let (monitor, _) = broadcast::channel(16);
    let (datagrams, _) = broadcast::channel(16);
    let engine = Attached::attach(&serve(double).await, Listeners::default(), monitor, datagrams);

    let mut circuit =
        engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered").circuit;
    assert_eq!(circuit.recv().await, Ok(Received::Data(Bytes::from_static(GREETING))));

    // The engine was asked for its ports and dialled, and for no
    // listener at all.
    let mut asked = Vec::new();
    while let Ok(heard) = overheard.try_recv() {
        if matches!(heard, Heard::AskedForPorts | Heard::Registered(_)) {
            asked.push(heard);
        }
    }
    assert_eq!(asked, vec![Heard::AskedForPorts]);
}

#[tokio::test]
async fn the_station_listens_wherever_it_answers() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1]);
    let engine = attach(double).await;

    let (arrived, _arrivals) = mpsc::unbounded_channel();
    engine.listen(Arc::new(Recorder(arrived)));

    assert_eq!(attachments(&mut overheard, 8).await, asked_for());
}

#[tokio::test]
async fn a_caller_reaches_the_router_at_the_address_it_dialled() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1, 2]);
    double.waiting_on(established("LEMBBS", "VK2DOT-7", Some("port2")));
    let engine = attach(double).await;

    let (arrived, mut arrivals) = mpsc::unbounded_channel();
    engine.listen(Arc::new(Recorder(arrived)));

    let (info, mut circuit) = tokio::time::timeout(Duration::from_secs(10), arrivals.recv())
        .await
        .expect("a circuit reached the router")
        .expect("the recorder is still there");

    // What the caller dialled is what the router resolves a service
    // from, and it may be an alias rather than a callsign.
    assert_eq!(info.local, engine_seam::Address::Station(id("LEMBBS")));
    assert_eq!(info.remote, engine_seam::Address::Station(id("VK2DOT-7")));
    assert_eq!(info.protocol, crate::transport::Protocol::Ax25);
    assert_eq!(info.port.as_deref(), Some("port2"));

    // The router is handed the circuit's own stream, not a copy of it.
    assert_eq!(circuit.recv().await, Ok(Received::Data(Bytes::from_static(GREETING))));
    circuit.send(Bytes::from_static(b"B\r")).await.expect("the circuit took it");
    heard(&mut overheard, &Heard::Data(Bytes::from_static(b"B\r"))).await;
    assert_eq!(circuit.recv().await, Ok(Received::Data(Bytes::from_static(b"B\r"))));
}

#[tokio::test]
async fn listeners_lost_with_the_connection_are_registered_again() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1]);
    // One refused accept is what losing the connection looks like
    // from here: the listeners are gone and nothing urf holds says
    // so until it asks.
    double.refusing_accepts(1).absent_for(1);
    let engine = attach(double).await;

    let (arrived, _arrivals) = mpsc::unbounded_channel();
    engine.listen(Arc::new(Recorder(arrived)));

    // The attachment starts over rather than retrying the one accept:
    // it reads the ports again and asks for every listener again,
    // because losing the connection loses them all.
    let expected = asked_for();
    assert_eq!(attachments(&mut overheard, 16).await, [expected.clone(), expected].concat());
}

#[tokio::test]
async fn dropping_the_handle_ends_the_attachment() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1]);
    // Refuse every accept, so the attachment keeps starting over and
    // says so to the engine each time it does.
    double.refusing_accepts(u64::MAX).absent_for(u64::MAX);
    let engine = attach(double).await;

    let (arrived, _arrivals) = mpsc::unbounded_channel();
    engine.listen(Arc::new(Recorder(arrived)));
    attachments(&mut overheard, 12).await;

    drop(engine);

    // Let whatever was in flight land, then take nothing more: the
    // task is the handle's, and the handle is gone.
    tokio::time::sleep(Duration::from_millis(200)).await;
    while overheard.try_recv().is_ok() {}
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(overheard.try_recv().ok(), None);
}

#[tokio::test]
async fn an_engine_lost_after_it_answered_is_tried_again_soonest() {
    let (double, _overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1]);
    double.refusing_accepts(u64::MAX).absent_for(u64::MAX);
    let sessions = PacketClient::new(dial(&serve(double).await));
    let mut backoff = retrying();
    backoff.wait();
    backoff.wait();

    let lost = attaching(sessions.clone(), &mut backoff).await;
    assert_eq!(lost.code(), tonic::Code::Unavailable);
    assert_eq!(backoff.wait(), FIRST_RETRY);

    let lost = attaching(sessions, &mut backoff).await;
    assert_eq!(lost.code(), tonic::Code::Unavailable);
    assert_eq!(backoff.wait(), FIRST_RETRY);
}

#[tokio::test]
async fn an_engine_that_never_answers_is_tried_again_ever_later() {
    let nobody = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let address = nobody.local_addr().expect("the port just bound");
    drop(nobody);
    let address =
        config::tnc::Address::parse(&format!("http://{address}")).expect("a well-formed address");
    let sessions = PacketClient::new(dial(&address));
    let mut backoff = retrying();

    let lost = attaching(sessions.clone(), &mut backoff).await;
    assert_eq!(lost.code(), tonic::Code::Unavailable);
    assert_eq!(backoff.wait(), FIRST_RETRY);

    let lost = attaching(sessions, &mut backoff).await;
    assert_eq!(lost.code(), tonic::Code::Unavailable);
    assert_eq!(backoff.wait(), FIRST_RETRY * 2);
}

#[tokio::test]
async fn a_monitor_the_engine_fails_to_give_ends_the_attachment_when_the_engine_does_not_answer() {
    let (double, _overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1]);
    double.failing_the_monitor(Status::unavailable("the monitor is down")).absent_for(u64::MAX);
    let sessions = PacketClient::new(dial(&serve(double).await));
    let mut backoff = retrying();

    let lost = attaching(sessions, &mut backoff).await;
    assert_eq!(
        (lost.code(), lost.message()),
        (tonic::Code::Unavailable, "the engine is not there")
    );
}

#[tokio::test]
async fn datagrams_the_engine_fails_to_give_end_the_attachment_when_the_engine_does_not_answer() {
    let (double, _overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1]);
    double
        .failing_to_receive(Status::unavailable("the datagram feed is down"))
        .absent_for(u64::MAX);
    let sessions = PacketClient::new(dial(&serve(double).await));
    let mut backoff = retrying();

    let lost = attaching(sessions, &mut backoff).await;
    assert_eq!(
        (lost.code(), lost.message()),
        (tonic::Code::Unavailable, "the engine is not there")
    );
}

/// Everything the engine hears within `within`.
async fn heard_within(
    overheard: &mut mpsc::UnboundedReceiver<Heard>,
    within: Duration,
) -> Vec<Heard> {
    let deadline = tokio::time::Instant::now() + within;
    let mut seen = Vec::new();
    while let Ok(Some(heard)) = tokio::time::timeout_at(deadline, overheard.recv()).await {
        seen.push(heard);
    }
    seen
}

fn counted(seen: &[Heard], wanted: fn(&Heard) -> bool) -> usize {
    seen.iter().filter(|heard| wanted(heard)).count()
}

#[tokio::test]
async fn an_accept_the_engine_refuses_is_taken_again_while_the_engine_answers() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1]);
    double.refusing_accepts(1);
    let engine = attach(double).await;
    let (arrived, _arrivals) = mpsc::unbounded_channel();
    engine.listen(Arc::new(Recorder(arrived)));

    let seen = heard_within(&mut overheard, Duration::from_secs(2)).await;

    assert_eq!(counted(&seen, |h| matches!(h, Heard::AskedForPorts)), 1, "one attachment");
    assert_eq!(
        counted(&seen, |h| matches!(h, Heard::Took(_))),
        7 * OUTSTANDING_ACCEPTS + 1,
        "every accept, and the refused one taken again"
    );
}

#[tokio::test]
async fn a_monitor_that_ends_is_asked_for_again_while_the_engine_answers() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1]);
    double.ending_the_monitor();
    let engine = attach(double).await;
    let (arrived, _arrivals) = mpsc::unbounded_channel();
    engine.listen(Arc::new(Recorder(arrived)));

    let seen = heard_within(&mut overheard, Duration::from_secs(2)).await;

    assert_eq!(counted(&seen, |h| matches!(h, Heard::AskedForPorts)), 1, "one attachment");
    assert!(counted(&seen, |h| matches!(h, Heard::Monitored)) >= 2, "asked again: {seen:?}");
}

async fn attaching(sessions: Interface, backoff: &mut Backoff) -> Box<tonic::Status> {
    let (monitor, _) = broadcast::channel(16);
    let (datagrams, _) = broadcast::channel(16);
    let feeds = Feeds { monitor, datagrams };
    let ports = Ports::default();
    let (arrived, _arrivals) = mpsc::unbounded_channel();
    let recorder: Arc<dyn Router> = Arc::new(Recorder(arrived));
    let (_router, mut router) = watch::channel(Some(recorder));
    super::attach(sessions, &listeners(), &feeds, &ports, &mut router, backoff).await
}

#[test]
fn ubbnode_listens_on_sessiond_for_its_telnet_and_ssh_bindings_and_its_spawn_ports() {
    use crate::config::services::{
        Bindings, Name, Program, SpawnServiceConfig, TcpBinding, Tls, TlsConfig,
    };
    use crate::config::{SshConfig, TelnetConfig};
    let binding = |addr: &str, tls: Option<(&str, &str)>| TcpBinding {
        addr: addr.parse().unwrap(),
        tls: tls.map(|(cert, key)| Tls::Own(TlsConfig { cert: cert.into(), key: key.into() })),
    };
    let mut config = crate::config::Config::new(crate::config::StationConfig::new(id("N7LEM")));
    config.services = Some(ServicesConfig {
        bbs: Some(crate::config::MailConfig { srp: true, ..Default::default() }),
        telnet: Some(TelnetConfig {
            tcp: Bindings::new(vec![
                binding("127.0.0.1:8010", None),
                binding("[::]:8443", Some(("/etc/sessiond/cert.pem", "/etc/sessiond/key.pem"))),
            ])
            .unwrap(),
            transmit: crate::config::Transmit::default(),
        }),
        ssh: Some(SshConfig {
            tcp: Bindings::new(vec![binding("127.0.0.1:8022", None)]).unwrap(),
            host_key: Some("/etc/sessiond/ssh_host_key".into()),
            transmit: crate::config::Transmit::default(),
        }),
        spawn: vec![SpawnServiceConfig {
            name: Name::parse("WX").unwrap(),
            program: Program::parse("/usr/local/bin/wx").unwrap(),
            args: Vec::new(),
            address: vec![
                ServiceAddress::Ax25 {
                    id: id("N7LEM-4"),
                    ports: crate::config::services::Ports::Every,
                },
                ServiceAddress::Tcp(binding("[::]:8023", None)),
            ],
        }],
        ..ServicesConfig::default()
    });
    let telnet = |service: &str, address: &str, tls: Option<(&str, &str)>| ListenRequest {
        listen: Some(listen_request::Listen::Telnet(packet_api::TelnetListen {
            address: Some(packet_api::Socket { address: address.into() }),
            tls: tls.map(|(cert, key)| packet_api::Tls { cert: cert.into(), key: key.into() }),
            srp: true,
            service: service.to_owned(),
        })),
        backlog: None,
    };
    let wanted = Listeners::terminals(&config).requests(&offering(&[]));
    assert_eq!(
        wanted.iter().map(|w| w.service.as_ref().map(ToString::to_string)).collect::<Vec<_>>(),
        [Some("telnet".into()), Some("telnet".into()), Some("WX".into()), Some("ssh".into())],
        "each terminal listener is answered by the service that asked for it"
    );
    assert_eq!(
        wanted.into_iter().map(|w| w.request).collect::<Vec<_>>(),
        vec![
            telnet("telnet", "127.0.0.1:8010", None),
            telnet(
                "telnet",
                "[::]:8443",
                Some(("/etc/sessiond/cert.pem", "/etc/sessiond/key.pem"))
            ),
            telnet("WX", "[::]:8023", None),
            ListenRequest {
                listen: Some(listen_request::Listen::Ssh(packet_api::SshListen {
                    address: Some(packet_api::Socket { address: "127.0.0.1:8022".into() }),
                    host_key: "/etc/sessiond/ssh_host_key".into(),
                    service: "ssh".to_owned(),
                })),
                backlog: None,
            },
        ]
    );

    config.tls = Some(crate::config::Tls::SelfSigned);
    config.services.as_mut().unwrap().bbs.as_mut().unwrap().srp = false;
    let requests = Listeners::terminals(&config).requests(&offering(&[]));
    assert_eq!(
        requests[0].request,
        ListenRequest {
            listen: Some(listen_request::Listen::Telnet(packet_api::TelnetListen {
                address: Some(packet_api::Socket { address: "127.0.0.1:8010".into() }),
                tls: None,
                srp: false,
                service: "telnet".to_owned(),
            })),
            backlog: None,
        },
        "a binding without a tls block of its own is plain, whatever the station's certificate"
    );

    config.services.as_mut().unwrap().spawn[0].address[1] = ServiceAddress::Tcp(TcpBinding {
        addr: "[::]:8023".parse().unwrap(),
        tls: Some(Tls::Station),
    });
    let requests = Listeners::terminals(&config).requests(&offering(&[]));
    assert_eq!(
        requests[2].request,
        ListenRequest {
            listen: Some(listen_request::Listen::Telnet(packet_api::TelnetListen {
                address: Some(packet_api::Socket { address: "[::]:8023".into() }),
                tls: Some(packet_api::Tls { cert: String::new(), key: String::new() }),
                srp: false,
                service: "WX".to_owned(),
            })),
            backlog: None,
        },
        "tls {{}} presents the station's certificate, and auto_cert is self-signed"
    );
}
