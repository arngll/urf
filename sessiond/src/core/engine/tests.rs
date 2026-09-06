// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! The client held to the session interface by a server that serves
//! it.
//!
//! [`Double`] implements `Sessions` in the test process and reports
//! everything it heard, so these tests say what the client puts on
//! the wire and what it does with the answers, without needing ukza.

use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::Stream;
use tokio::sync::Notify;
use tonic::{Request, Response, Status};
use usession::sessions_server::{Sessions, SessionsServer};
use usession::{
    Address, Ax25Endpoint, Close, CloseListenerReply, CloseListenerRequest, CloseReason,
    Established, Event, Failed, FailureReason, FromEngine, Inbound, ListenReply, ListenRequest,
    MonitorRequest, Port, PortsReply, Protocol, RecvMsgRequest, RoutesReply, RoutesRequest,
    SendMsgReply, Station, StatusReply, StatusRequest, endpoint, from_engine, inbound,
};

use super::*;

/// What the engine greets a caller with, so a test can tell the
/// engine's bytes from its own.
const GREETING: &[u8] = b"N7LEM:LEMHUB} ";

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
}

/// What the engine heard from the client.
#[derive(Debug, PartialEq)]
enum Heard {
    /// It asked which ports the engine offers.
    AskedForPorts,
    /// It registered a listener.
    Registered(Box<ListenRequest>),
    /// It dialled out.
    Dialled(Box<usession::Endpoint>),
    /// It took a circuit from a listener.
    Took(u64),
    /// It sent bytes on a circuit.
    Data(Bytes),
    /// It sent a datagram outside any circuit.
    Datagram(Box<SendMsgRequest>),
    /// It said it was done with a circuit.
    Disconnected,
}

/// A `Sessions` server that answers what a test told it to.
struct Double {
    /// What a `Connect` gets.
    answer: Answer,
    /// The ports the engine offers.
    ports: Vec<Port>,
    /// Everything the engine heard, for the test to assert on.
    heard: mpsc::UnboundedSender<Heard>,
    /// Released when a deaf engine should start reading.
    listening: Arc<Notify>,
    /// The reference the next `Listen` gets.
    next_listener: AtomicU64,
}

/// The engine's half of a circuit stream.
type Replies = Pin<Box<dyn Stream<Item = Result<FromEngine, Status>> + Send>>;

impl Double {
    /// An engine that answers `answer` and offers `ports`.
    fn new(answer: Answer, ports: &[u32]) -> (Arc<Self>, mpsc::UnboundedReceiver<Heard>) {
        let (heard, overheard) = mpsc::unbounded_channel();
        let double = Self {
            answer,
            ports: ports
                .iter()
                .map(|p| Port { port: *p, name: format!("port{p}"), station: None })
                .collect(),
            heard,
            listening: Arc::new(Notify::new()),
            next_listener: AtomicU64::new(1),
        };
        (Arc::new(double), overheard)
    }
}

#[tonic::async_trait]
impl Sessions for Double {
    type AcceptStream = Replies;
    type ConnectStream = Replies;
    type RecvMsgStream = Pin<Box<dyn Stream<Item = Result<usession::Message, Status>> + Send>>;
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

    async fn connect(
        &self,
        request: Request<tonic::Streaming<Outbound>>,
    ) -> Result<Response<Self::ConnectStream>, Status> {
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

        let (tx, rx) = mpsc::channel(16);
        match self.answer.clone() {
            Answer::Refuse(failed) => {
                let _ = tx.send(Ok(engine_says(from_engine::Message::Failed(failed)))).await;
            }
            Answer::Converse(established) => {
                let _ =
                    tx.send(Ok(engine_says(from_engine::Message::Established(established)))).await;
                tokio::spawn(converse(from_client, tx, self.heard.clone()));
            }
            Answer::Deaf(established) => {
                let _ =
                    tx.send(Ok(engine_says(from_engine::Message::Established(established)))).await;
                let listening = self.listening.clone();
                let heard = self.heard.clone();
                // Hold the client's half without reading it: that is
                // what a far end that has stopped reading looks like.
                tokio::spawn(async move {
                    listening.notified().await;
                    drain(from_client, heard).await;
                    drop(tx);
                });
            }
        }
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

        // Nothing is pending, so the accept waits: hold the stream
        // open and answer nothing, which is what blocking looks like.
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            let _held = (from_client, tx);
            std::future::pending::<()>().await;
        });
        Ok(Response::new(replies(rx)))
    }

    async fn send_msg(
        &self,
        request: Request<SendMsgRequest>,
    ) -> Result<Response<SendMsgReply>, Status> {
        let _ = self.heard.send(Heard::Datagram(Box::new(request.into_inner())));
        Ok(Response::new(SendMsgReply {}))
    }

    async fn ports(&self, _: Request<PortsRequest>) -> Result<Response<PortsReply>, Status> {
        let _ = self.heard.send(Heard::AskedForPorts);
        Ok(Response::new(PortsReply { ports: self.ports.clone() }))
    }

    async fn close_listener(
        &self,
        _: Request<CloseListenerRequest>,
    ) -> Result<Response<CloseListenerReply>, Status> {
        Err(Status::unimplemented("the tests do not close listeners"))
    }

    async fn recv_msg(
        &self,
        _: Request<RecvMsgRequest>,
    ) -> Result<Response<Self::RecvMsgStream>, Status> {
        Err(Status::unimplemented("the tests do not receive datagrams"))
    }

    async fn monitor(
        &self,
        _: Request<MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        Err(Status::unimplemented("the tests do not monitor"))
    }

    async fn routes(&self, _: Request<RoutesRequest>) -> Result<Response<RoutesReply>, Status> {
        Err(Status::unimplemented("the tests do not read the routing tables"))
    }

    async fn status(&self, _: Request<StatusRequest>) -> Result<Response<StatusReply>, Status> {
        Err(Status::unimplemented("the tests do not read the status"))
    }
}

/// Greet the caller, then echo what it sends until it is done.
async fn converse(
    mut from_client: tonic::Streaming<Outbound>,
    tx: mpsc::Sender<Result<FromEngine, Status>>,
    heard: mpsc::UnboundedSender<Heard>,
) {
    let _ = tx.send(Ok(engine_says(from_engine::Message::Data(GREETING.to_vec())))).await;
    while let Ok(Some(Outbound { message: Some(message) })) = from_client.message().await {
        match message {
            outbound::Message::Data(bytes) => {
                let _ = heard.send(Heard::Data(Bytes::from(bytes.clone())));
                if tx.send(Ok(engine_says(from_engine::Message::Data(bytes)))).await.is_err() {
                    return;
                }
            }
            outbound::Message::Disconnect(_) => {
                let _ = heard.send(Heard::Disconnected);
                let close = Close { reason: CloseReason::Normal as i32, detail: String::new() };
                let _ = tx.send(Ok(engine_says(from_engine::Message::Close(close)))).await;
                return;
            }
            outbound::Message::Endpoint(_) => return,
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
        match message {
            outbound::Message::Data(bytes) => {
                let _ = heard.send(Heard::Data(Bytes::from(bytes)));
            }
            outbound::Message::Disconnect(_) => {
                let _ = heard.send(Heard::Disconnected);
                return;
            }
            outbound::Message::Endpoint(_) => return,
        }
    }
}

fn engine_says(message: from_engine::Message) -> FromEngine {
    FromEngine { message: Some(message) }
}

fn replies(rx: mpsc::Receiver<Result<FromEngine, Status>>) -> Replies {
    Box::pin(futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|message| (message, rx))
    }))
}

/// Serve `double` on a loopback port, and give back what to dial.
async fn serve(double: Arc<Double>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let address = listener.local_addr().expect("the port just bound");
    listener.set_nonblocking(true).expect("a non-blocking listener");
    let listener = tokio::net::TcpListener::from_std(listener).expect("a tokio listener");
    let incoming = futures_util::stream::unfold(listener, |listener| async move {
        Some((listener.accept().await.map(|(stream, _)| stream), listener))
    });
    tokio::spawn(async move {
        let _ = tonic::transport::Server::builder()
            .add_service(SessionsServer::from_arc(double))
            .serve_with_incoming(incoming)
            .await;
    });
    format!("http://{address}")
}

// ── Fixtures ─────────────────────────────────────────────────────

fn id(name: &str) -> station::Id {
    station::Id::parse(name).expect("a callsign")
}

fn wire(callsign: &str, ssid: u32) -> Station {
    Station { callsign: callsign.to_owned(), ssid }
}

fn at(callsign: &str, ssid: u32) -> Address {
    Address { address: Some(usession::address::Address::Station(wire(callsign, ssid))) }
}

fn established(local: &str, remote: &str, on: Option<u32>) -> Established {
    Established {
        circuit_id: 1,
        protocol: Protocol::Ax25 as i32,
        port: on,
        remote: Some(at(remote, 0)),
        local: Some(at(local, 0)),
    }
}

fn a_call_to(dst: &str) -> Route {
    Route::Ax25 {
        port: port::Num::new(1).expect("port 1"),
        dst: id(dst),
        via: Vec::new(),
        src: id("N7LEM"),
    }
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
            Some(_) => continue,
            None => panic!("the engine stopped listening before it heard {expected:?}"),
        }
    }
}

// ── Outbound ─────────────────────────────────────────────────────

#[tokio::test]
async fn a_call_that_is_answered_carries_bytes_both_ways() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", Some(1))), &[1]);
    let engine = Attached::attach(&serve(double).await).expect("a well-formed address");

    let circuit = engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered");

    // The endpoint is the first thing on the wire, and it says
    // everything the operator dialled.
    heard(
        &mut overheard,
        &Heard::Dialled(Box::new(usession::Endpoint {
            endpoint: Some(endpoint::Endpoint::Ax25(Ax25Endpoint {
                dst: Some(wire("VK2DOT", 0)),
                src: Some(wire("N7LEM", 0)),
                via: Vec::new(),
                port: Some(1),
            })),
        })),
    )
    .await;

    assert_eq!(circuit.recv().await.unwrap(), Some(Bytes::from_static(GREETING)));
    circuit.send(Bytes::from_static(b"BBS\r")).await.expect("the circuit took it");
    heard(&mut overheard, &Heard::Data(Bytes::from_static(b"BBS\r"))).await;
    assert_eq!(circuit.recv().await.unwrap(), Some(Bytes::from_static(b"BBS\r")));

    // Disconnecting says so on the circuit, and reads as the end of
    // the conversation here.
    circuit.disconnect();
    heard(&mut overheard, &Heard::Disconnected).await;
    assert_eq!(circuit.recv().await.unwrap(), None);
}

#[tokio::test]
async fn a_call_the_engine_refuses_says_why() {
    let failed = Failed {
        reason: FailureReason::NoRoute as i32,
        detail: "nothing heard from VK2DOT".to_owned(),
    };
    let (double, _overheard) = Double::new(Answer::Refuse(failed), &[1]);
    let engine = Attached::attach(&serve(double).await).expect("a well-formed address");

    assert_eq!(
        engine.connect(a_call_to("VK2DOT")).await.err(),
        Some(ConnectError::Failed("no route: nothing heard from VK2DOT".to_owned()))
    );
}

#[tokio::test]
async fn a_reader_that_stops_reading_stops_the_writer() {
    let (double, mut overheard) =
        Double::new(Answer::Deaf(established("N7LEM", "VK2DOT", Some(1))), &[1]);
    let listening = double.listening.clone();
    let engine = Attached::attach(&serve(double).await).expect("a well-formed address");

    let circuit = engine.connect(a_call_to("VK2DOT")).await.expect("the engine answered");

    // The engine is not reading, so the circuit's window closes and
    // the writer stops.  Nothing takes bytes on the engine's behalf
    // without bound: what stops the writer is the circuit's window
    // plus hyper's one-megabyte HTTP/2 send buffer (usrv-h6i.6.6), so
    // two megabytes is past everything that can hold a byte.
    let chunk = Bytes::from(vec![0x42; 1024]);
    let mut accepted = 0usize;
    while let Ok(result) =
        tokio::time::timeout(Duration::from_millis(250), circuit.send(chunk.clone())).await
    {
        result.expect("the circuit is still open");
        accepted += 1;
        assert!(accepted < 2048, "the writer never stopped: {accepted} KiB went out");
    }
    assert!(accepted > 0, "the writer stopped before it wrote anything");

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
async fn a_datagram_goes_out_as_an_unnumbered_frame() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", Some(1))), &[1]);
    let engine = Attached::attach(&serve(double).await).expect("a well-formed address");

    engine
        .send_ui(
            port::Num::new(2).expect("port 2"),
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
            port: 2,
            addressing: Some(send_msg_request::Addressing::Ax25(Ax25Datagram {
                src: Some(wire("N7LEM", 9)),
                dst: Some(wire("BEACON", 0)),
                via: vec![wire("WIDE1", 1)],
            })),
            payload: b"N7LEM is here".to_vec(),
        })),
    )
    .await;
}

#[tokio::test]
async fn the_ports_the_engine_offers_are_read_as_the_attachment_starts() {
    let (double, mut overheard) =
        Double::new(Answer::Converse(established("N7LEM", "VK2DOT", None)), &[1, 3]);
    let engine = Attached::attach(&serve(double).await).expect("a well-formed address");

    heard(&mut overheard, &Heard::AskedForPorts).await;

    // The cache is written just after the reply lands, so give the
    // attachment a moment to record it.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while engine.ports().is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        engine.ports(),
        BTreeSet::from([port::Num::new(1).unwrap(), port::Num::new(3).unwrap()])
    );
}
