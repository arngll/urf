// SPDX-License-Identifier: ISC

use std::collections::BTreeMap as Map;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v0 as v1;
use packet_api::v0::packet_client::PacketClient;
use packet_api::v0::station_client::StationClient;
use protocol::ax25::Unnumbered;
use tokio_stream::StreamExt;
use tonic::transport::Channel;
use tonic_types::StatusExt;
use urf::types::netrom::routing::Quality;
use urf::types::station;
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

use super::Service;
use crate::{port, switch};
use urf::types::arngll::testing::ham;
use urf::types::station::testing::id;

const VHF: port::Num = port::num(1);

type Started = tokio::sync::mpsc::UnboundedReceiver<(Duration, tokio::sync::oneshot::Sender<()>)>;

struct Manual(tokio::sync::mpsc::UnboundedSender<(Duration, tokio::sync::oneshot::Sender<()>)>);

impl crate::acks::Timer for Manual {
    fn elapse(
        &self,
        after: Duration,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        let (fire, fired) = tokio::sync::oneshot::channel();
        let _ = self.0.send((after, fire));
        Box::pin(async move {
            let _ = fired.await;
        })
    }
}

struct Engine {
    switch: switch::Handle,
    wire: crossbeam_channel::Receiver<crate::port::Leaving>,
    address: String,
    timers: Started,
    graces: Started,
}

fn timed(switch: switch::Handle, stack: crate::stack::Stack) -> (Service, Started, Started) {
    let (started, timers) = tokio::sync::mpsc::unbounded_channel();
    let (grace, graces) = tokio::sync::mpsc::unbounded_channel();
    let service = Service::with_timers(switch, Arc::new(stack), Manual(started), Manual(grace));
    (service, timers, graces)
}

async fn served(service: Service) -> String {
    let bound =
        urf::listen::bind(&urf::listen::Listen::Tcp("127.0.0.1:0".parse().unwrap())).await.unwrap();
    let address = format!("http://{}", bound.at().unwrap());
    let server = super::server(service.clone());
    tokio::spawn(
        async move { urf::listen::serve(service.incoming(bound.incoming()), server).await },
    );
    address
}

async fn engine() -> Engine {
    engine_with_mac(|tx| test_mac_of("NJ7P", tx)).await
}

fn test_mac_of(call: &str, tx: crossbeam_channel::Sender<crate::port::Leaving>) -> Arc<port::Mac> {
    Arc::new(bare_mac_of(call, tx))
}

fn bare_mac_of(call: &str, tx: crossbeam_channel::Sender<crate::port::Leaving>) -> port::Mac {
    port::Mac::station_for_tests("vhf", call, tx).with_digipeat(vec![id("RELAY")], None)
}

async fn engine_with_mac(
    mac: impl FnOnce(crossbeam_channel::Sender<crate::port::Leaving>) -> Arc<port::Mac>,
) -> Engine {
    let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
    let (wire_tx, wire) = crossbeam_channel::unbounded();
    let mut ports = Map::new();
    ports.insert(VHF, mac(wire_tx));
    let switch = switch::Handle::new(Arc::new(ports), id("NJ7P"), mgmt_tx);

    let mgmt = switch.clone();
    std::thread::spawn(move || switch::run_management(&mgmt_rx, mgmt));

    let (service, timers, graces) =
        timed(switch.clone(), crate::stack::Stack::new(switch.clone(), None, None));
    let address = served(service).await;

    Engine { switch, wire, address, timers, graces }
}

/// An engine that does NET/ROM as `call`: its router broadcasts
/// NODES every second, and its wire is what it sends.
async fn netrom_engine(call: &str) -> Engine {
    netrom_engine_with(call, vec![], None).await
}

/// The same, with configured neighbors and INP3 as given.
async fn netrom_engine_with(
    call: &str,
    routes: Vec<crate::identity::Neighbor>,
    inp3: Option<crate::config::Inp3Config>,
) -> Engine {
    netrom_engine_as(call, routes, inp3, true).await
}

async fn netrom_engine_as(
    call: &str,
    routes: Vec<crate::identity::Neighbor>,
    inp3: Option<crate::config::Inp3Config>,
    configured: bool,
) -> Engine {
    let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
    let (wire_tx, wire) = crossbeam_channel::unbounded();
    let mut ports = Map::new();
    ports.insert(VHF, test_mac_of(call, wire_tx));
    let (tap_tx, tap_rx) = crossbeam_channel::bounded(1024);
    let switch = switch::Handle::new(Arc::new(ports), id("NJ7P"), mgmt_tx)
        .with_taps(switch::Taps { netrom: Some(tap_tx), rose: None });
    // The session daemon's node answers at the node's own callsign;
    // a node nothing answers at announces nothing (ukza-4y8).
    let _ = switch.listeners().register(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(id(call)),
        crate::listener::Ports::Every,
        std::num::NonZeroUsize::new(4).unwrap(),
    );
    let mgmt = switch.clone();
    std::thread::spawn(move || switch::run_management(&mgmt_rx, mgmt));
    let netrom = crate::stack::Netrom {
        config: crate::config::NetromConfig {
            quality: Quality::new(200).unwrap(),
            broadcast_interval: Duration::from_secs(1),
            ttl: 7,
            min_quality: 10,
            max_destinations: std::num::NonZeroU16::new(200).unwrap(),
            obsolescence_init: 6,
            window: protocol::netrom::transport::Window::new(4).unwrap(),
            paclen: std::num::NonZeroU16::new(236).unwrap(),
            n2: 3,
            ack_delay: Duration::from_millis(200),
            inp3,
        },
        ports: [(VHF, crate::config::PortNetrom::default())].into_iter().collect(),
        tap: tap_rx,
    };
    let stack = crate::stack::Stack::new(switch.clone(), Some(netrom), None);
    for route in routes {
        stack.add_neighbor(route).unwrap();
    }
    let node =
        crate::identity::NetromNode { callsign: id(call), alias: urf::types::netrom::Alias::BLANK };
    let identity = crate::identity::Identity { netrom: Some(node), ..Default::default() };
    if configured {
        stack.configure(None, identity).unwrap();
    }
    let (service, timers, graces) = timed(switch.clone(), stack);
    let address = served(service).await;

    Engine { switch, wire, address, timers, graces }
}

/// Everything one engine sends, the other hears, both ways.  The
/// wires are taken: a frame goes to one receiver, so a receiver
/// left behind would swallow half of them.
fn wire_together(a: &mut Engine, b: &mut Engine) {
    wire_together_losing(a, b, |_, _| false);
}

/// The same, but a frame `lose(nth, frame)` says is lost on the
/// way from A to B (`nth` counts A's frames from zero).
fn wire_together_losing(
    a: &mut Engine,
    b: &mut Engine,
    lose: impl Fn(usize, &protocol::ax25::Frame) -> bool + Send + 'static,
) {
    let a_wire = std::mem::replace(&mut a.wire, crossbeam_channel::never());
    let b_wire = std::mem::replace(&mut b.wire, crossbeam_channel::never());
    carry(a_wire, b.switch.clone(), lose);
    carry(b_wire, a.switch.clone(), |_, _| false);
}

fn carry(
    wire: crossbeam_channel::Receiver<crate::port::Leaving>,
    to: switch::Handle,
    lose: impl Fn(usize, &protocol::ax25::Frame) -> bool + Send + 'static,
) {
    std::thread::spawn(move || {
        for (nth, bytes) in wire.into_iter().enumerate() {
            // Read at v2.2, which is what two engines agree on.
            let parsed = protocol::ax25::Addressed::parse(&bytes)
                .ok()
                .and_then(|a| a.into_frame(Modulus::Mod128).ok());
            let lost = parsed.is_some_and(|frame| {
                let lost = lose(nth, &frame);
                tracing::debug!(
                    src = %frame.src_id(), dst = %frame.dst_id(), control = ?frame.control(),
                    pid = ?frame.pid(), len = frame.info().len(), lost, "wire"
                );
                lost
            });
            if !lost {
                to.route_frame(VHF, &bytes);
            }
        }
    });
}

/// Wait for a frame of the given control shape, discarding others.
fn wait_for(
    wire: &crossbeam_channel::Receiver<crate::port::Leaving>,
    want: impl Fn(&protocol::ax25::Frame) -> bool,
) -> protocol::ax25::Frame {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        match wire.recv_timeout(Duration::from_millis(200)) {
            Ok(raw) => {
                let frame = protocol::ax25::Frame::parse(&raw).expect("valid AX.25");
                if want(&frame) {
                    return frame;
                }
            }
            Err(_) => continue,
        }
    }
    panic!("the frame never came");
}

/// The caller's first text frame, which is what makes its session.
fn first_text(dst: &str, src: &str, modulus: Modulus) -> Bytes {
    protocol::ax25::Frame::command_i(
        id(dst),
        id(src),
        Seq::zero(modulus),
        Seq::zero(modulus),
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::from_static(b"hello"),
    )
    .encode()
}

fn sabm() -> Bytes {
    protocol::ax25::Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabm, Poll::Poll).encode()
}

fn unnumbered(kind: UnnumberedKind) -> impl Fn(&protocol::ax25::Frame) -> bool {
    move |f| matches!(f.control(), ControlField::U { kind: sent, .. } if sent == kind)
}

fn information(f: &protocol::ax25::Frame) -> bool {
    matches!(f.control(), ControlField::I { .. })
}

/// The caller's I-frame at `ns` on the mod-8 link, with `pid` and `info`.
fn caller_i_frame(ns: u8, pid: Pid, info: &'static [u8]) -> Bytes {
    protocol::ax25::Frame::command_i(
        id("NJ7P"),
        id("N7LEM"),
        Seq::new(ns, Modulus::Mod8).unwrap(),
        Seq::zero(Modulus::Mod8),
        Poll::NoPoll,
        pid,
        Bytes::from_static(info),
    )
    .encode()
}

fn traced() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
}

struct Client {
    packet: PacketClient<Channel>,
    station: StationClient<Channel>,
    descriptor: Vec<u8>,
}

async fn channel(address: &str) -> Channel {
    for _ in 0..50 {
        if let Ok(channel) =
            tonic::transport::Endpoint::from_shared(address.to_owned()).unwrap().connect().await
        {
            return channel;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the server never came up");
}

async fn registered(address: &str) -> Client {
    let channel = channel(address).await;
    let mut packet = PacketClient::new(channel.clone());
    let reply = packet.register(v1::RegisterRequest { resume: None }).await.unwrap().into_inner();
    Client {
        packet,
        station: StationClient::new(channel),
        descriptor: reply.client.unwrap().descriptor,
    }
}

fn reason(status: &tonic::Status) -> (tonic::Code, String) {
    let info = status.get_error_details().error_info().cloned().expect("an ErrorInfo");
    assert_eq!(info.domain, "packet.v1");
    (status.code(), info.reason)
}

fn address(call: &str) -> v1::ax25::Address {
    v1::ax25::Address::from(id(call))
}

async fn until_learned(client: &mut Client, learned: impl Fn(&v1::RouteStatReply) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let routes = client.station.route_stat(v1::RouteStatRequest {}).await.unwrap().into_inner();
        if learned(&routes) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "never learned {routes:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

type Up = tokio::sync::mpsc::Sender<v1::AttachUp>;

async fn attach(
    client: &mut Client,
    circuit: v1::Circuit,
    read: u64,
) -> (Up, tonic::Streaming<v1::CircuitEvent>) {
    let (up, ups) = tokio::sync::mpsc::channel(4);
    up.send(v1::AttachUp {
        message: Some(v1::attach_up::Message::Attach(v1::Attach { circuit: Some(circuit), read })),
    })
    .await
    .unwrap();
    let events = client
        .packet
        .attach(tokio_stream::wrappers::ReceiverStream::new(ups))
        .await
        .unwrap()
        .into_inner();
    (up, events)
}

async fn next(events: &mut tonic::Streaming<v1::CircuitEvent>) -> v1::circuit_event::Event {
    tokio::time::timeout(Duration::from_secs(5), events.message())
        .await
        .expect("an event should arrive")
        .unwrap()
        .expect("the stream ended")
        .event
        .unwrap()
}

fn data(bytes: &[u8]) -> v1::AttachUp {
    v1::AttachUp { message: Some(v1::attach_up::Message::Data(bytes.to_vec())) }
}

async fn listen_ax25(client: &mut Client, call: &str) -> v1::ListenReply {
    client
        .packet
        .listen(v1::ListenRequest {
            r#type: v1::SocketType::Stream.into(),
            protocol: Some(v1::listen_request::Protocol::Ax25(v1::ax25::Listen {
                address: Some(address(call)),
                ports: Vec::new(),
                options: None,
            })),
            backlog: None,
            hold: None,
        })
        .await
        .unwrap()
        .into_inner()
}

async fn held(
    client: &mut Client,
    listener: v1::Listener,
) -> (v1::Held, tonic::Streaming<v1::CallsEvent>) {
    let mut calls = client
        .packet
        .calls(v1::CallsRequest { listener: Some(listener) })
        .await
        .unwrap()
        .into_inner();
    let event = tokio::time::timeout(Duration::from_secs(5), calls.message())
        .await
        .expect("a call should be offered")
        .unwrap()
        .unwrap();
    let Some(v1::calls_event::Event::Held(held)) = event.event else {
        panic!("expected Held, got {event:?}");
    };
    (held, calls)
}

async fn accepted_circuit(
    engine: &Engine,
    client: &mut Client,
) -> (v1::Circuit, Up, tonic::Streaming<v1::CircuitEvent>) {
    let listener = listen_ax25(client, "NJ7P").await.listener.unwrap();
    engine.switch.route_frame(VHF, &sabm());
    let (held, _calls) = held(client, listener).await;
    let circuit = held.circuit.unwrap();
    client
        .packet
        .accept(v1::AcceptRequest { circuit: Some(circuit.clone()), options: None })
        .await
        .unwrap();
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Ua));
    engine.switch.route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod8));
    let (up, mut events) = attach(client, circuit.clone(), 0).await;
    let v1::circuit_event::Event::Attached(attached) = next(&mut events).await else {
        panic!("Attached first");
    };
    assert_eq!(attached.state(), v1::State::Established);
    assert_eq!(next(&mut events).await, v1::circuit_event::Event::Data(b"hello".to_vec()));
    (circuit, up, events)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_registers_and_hears_the_instance_the_grace_and_the_retention() {
    let engine = engine().await;
    let channel = channel(&engine.address).await;
    let reply = PacketClient::new(channel.clone())
        .register(v1::RegisterRequest { resume: None })
        .await
        .unwrap()
        .into_inner();
    let info = StationClient::new(channel).info(v1::InfoRequest {}).await.unwrap().into_inner();
    assert_eq!(reply.client.unwrap().descriptor.len(), 49);
    assert_eq!(reply.instance, info.instance);
    assert_eq!(reply.grace, Some(prost_types::Duration { seconds: 30, nanos: 0 }));
    assert_eq!(reply.retention, Some(prost_types::Duration { seconds: 300, nanos: 0 }));
    assert!(info.software.starts_with("packetd "));
    assert_eq!((info.ax25, info.netrom, info.rose, info.arngll), (true, false, false, true));
    assert_eq!(info.max_queued, 8);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_has_not_registered_may_do_nothing_but_register() {
    let engine = engine().await;
    let mut packet = PacketClient::new(channel(&engine.address).await);
    let status = packet.listen(v1::ListenRequest::default()).await.unwrap_err();
    assert_eq!(reason(&status), (tonic::Code::FailedPrecondition, "NOT_REGISTERED".to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_call_is_accepted_and_moves_data_both_ways_until_the_far_end_disconnects() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let (_circuit, up, mut events) = accepted_circuit(&engine, &mut client).await;

    up.send(data(b"HELLO OM")).await.unwrap();
    assert_eq!(wait_for(&engine.wire, information).info().as_ref(), b"HELLO OM");

    engine.switch.route_frame(VHF, &caller_i_frame(1, Pid::NoLayer3, b"HI THERE"));
    assert_eq!(next(&mut events).await, v1::circuit_event::Event::Data(b"HI THERE".to_vec()));

    let disc =
        protocol::ax25::Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Disc, Poll::Poll);
    engine.switch.route_frame(VHF, &disc.encode());
    assert_eq!(
        next(&mut events).await,
        v1::circuit_event::Event::Closed(v1::Closed {
            cause: Some(v1::closed::Cause::Ax25(v1::ax25::Closed {
                reason: v1::ax25::closed::Reason::Disconnected.into()
            }))
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_call_offers_its_caller() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let listener = listen_ax25(&mut client, "NJ7P").await.listener.unwrap();
    engine.switch.route_frame(VHF, &sabm());
    let (held, _calls) = held(&mut client, listener).await;
    let Some(v1::caller::Protocol::Ax25(caller)) = held.caller.unwrap().protocol else {
        panic!("an AX.25 caller");
    };
    assert_eq!(
        (caller.remote, caller.local, caller.port),
        (Some(address("N7LEM")), Some(address("NJ7P")), "vhf".to_owned())
    );
}

async fn connect_ax25(client: &mut Client, destination: &str, source: &str) -> v1::ConnectReply {
    client
        .packet
        .connect(v1::ConnectRequest {
            r#type: v1::SocketType::Stream.into(),
            protocol: Some(v1::connect_request::Protocol::Ax25(v1::ax25::Connect {
                destination: Some(address(destination)),
                source: Some(address(source)),
                via: Vec::new(),
                port: Some("vhf".to_owned()),
                options: None,
            })),
        })
        .await
        .unwrap()
        .into_inner()
}

fn ua_to(dst: &str) -> Bytes {
    protocol::ax25::Frame::response_u(
        id(dst),
        id("N7LEM"),
        Unnumbered::Ua,
        urf_protocol::ax25::Final::Final,
    )
    .encode()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connect_returns_at_once_and_tells_of_its_establishment_and_its_orderly_end() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let reply = connect_ax25(&mut client, "N7LEM", "NJ7P").await;
    let circuit = reply.circuit.unwrap();
    let (_up, mut events) = attach(&mut client, circuit.clone(), 0).await;
    let v1::circuit_event::Event::Attached(attached) = next(&mut events).await else {
        panic!("Attached first");
    };
    assert_eq!(attached.state(), v1::State::Connecting);
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Sabm));
    engine.switch.route_frame(VHF, &ua_to("NJ7P"));
    let v1::circuit_event::Event::Established(established) = next(&mut events).await else {
        panic!("Established");
    };
    assert_eq!(established.number, reply.number);

    let found = client
        .packet
        .disconnect(v1::DisconnectRequest { circuit: Some(circuit) })
        .await
        .unwrap()
        .into_inner()
        .found;
    assert_eq!(
        found,
        Some(v1::Found { found: Some(v1::found::Found::State(v1::State::Established.into())) })
    );
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Disc));
    engine.switch.route_frame(VHF, &ua_to("NJ7P"));
    assert_eq!(
        next(&mut events).await,
        v1::circuit_event::Event::Closed(v1::Closed {
            cause: Some(v1::closed::Cause::Ax25(v1::ax25::Closed {
                reason: v1::ax25::closed::Reason::Shutdown.into()
            }))
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connect_abandoned_closes_at_once_as_aborted() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let circuit = connect_ax25(&mut client, "N7LEM", "NJ7P").await.circuit.unwrap();
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Sabm));
    let (_up, mut events) = attach(&mut client, circuit.clone(), 0).await;
    next(&mut events).await;
    client.packet.abort(v1::AbortRequest { circuit: Some(circuit.clone()) }).await.unwrap();
    assert_eq!(
        next(&mut events).await,
        v1::circuit_event::Event::Closed(v1::Closed {
            cause: Some(v1::closed::Cause::Local(v1::Local {
                reason: v1::local::Reason::Aborted.into()
            }))
        })
    );
    let again = client
        .packet
        .abort(v1::AbortRequest { circuit: Some(circuit) })
        .await
        .unwrap()
        .into_inner();
    assert!(again.found.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connect_from_a_callsign_no_port_answers_to_fails_as_no_such_port() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let circuit = client
        .packet
        .connect(v1::ConnectRequest {
            r#type: v1::SocketType::Stream.into(),
            protocol: Some(v1::connect_request::Protocol::Ax25(v1::ax25::Connect {
                destination: Some(address("W1AW")),
                source: Some(address("K7ABC")),
                via: Vec::new(),
                port: None,
                options: None,
            })),
        })
        .await
        .unwrap()
        .into_inner()
        .circuit
        .unwrap();
    let (_up, mut events) = attach(&mut client, circuit, 0).await;
    next(&mut events).await;
    assert_eq!(
        next(&mut events).await,
        v1::circuit_event::Event::ConnectFailed(v1::ConnectFailed {
            cause: Some(v1::connect_failed::Cause::Local(v1::Local {
                reason: v1::local::Reason::NoSuchPort.into()
            }))
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn what_an_attachment_took_and_nobody_read_is_reported_as_loss_on_the_next() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let (circuit, up, events) = accepted_circuit(&engine, &mut client).await;
    engine.switch.route_frame(VHF, &caller_i_frame(1, Pid::NoLayer3, b"LOST"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop((up, events));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (_up, mut again) = attach(&mut client, circuit, 5).await;
    let v1::circuit_event::Event::Attached(_) = next(&mut again).await else {
        panic!("Attached first");
    };
    let event = next(&mut again).await;
    match event {
        v1::circuit_event::Event::Loss(loss) => assert_eq!(loss.bytes, Some(4)),
        v1::circuit_event::Event::Data(data) => assert_eq!(data, b"LOST".to_vec()),
        other => panic!("expected Loss or the data, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bind_sends_ui_from_its_address_and_hears_ui_on_its_port() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let bind = client
        .packet
        .bind(v1::BindRequest {
            port: "vhf".to_owned(),
            protocol: Some(v1::bind_request::Protocol::Ax25(address("N7LEM-10"))),
        })
        .await
        .unwrap()
        .into_inner()
        .bind;
    let (up, ups) = tokio::sync::mpsc::channel(4);
    up.send(v1::DatagramUp {
        message: Some(v1::datagram_up::Message::Open(v1::DatagramOpen { bind, filter: None })),
    })
    .await
    .unwrap();
    let mut events = client
        .packet
        .datagram(tokio_stream::wrappers::ReceiverStream::new(ups))
        .await
        .unwrap()
        .into_inner();
    let opened = events.next().await.unwrap().unwrap();
    assert_eq!(opened.event, Some(v1::datagram_event::Event::Opened(v1::Opened {})));
    up.send(v1::DatagramUp {
        message: Some(v1::datagram_up::Message::Send(v1::DatagramSend {
            sequence: 7,
            message: Some(v1::datagram_send::Message::Ui(v1::ax25::UiFrame {
                source: None,
                destination: Some(address("APZURF")),
                via: Vec::new(),
                pid: 0xF0,
                command: true,
                poll: false,
                info: b"!4903.50N/07201.75W-".to_vec(),
            })),
        })),
    })
    .await
    .unwrap();
    let ui = wait_for(&engine.wire, unnumbered(UnnumberedKind::Ui));
    assert_eq!((ui.src_id(), ui.dst_id()), (&id("N7LEM-10"), &id("APZURF")));
    let sent = events.next().await.unwrap().unwrap();
    assert_eq!(
        sent.event,
        Some(v1::datagram_event::Event::Sent(v1::Sent {
            sequence: 7,
            protocol: Some(v1::sent::Protocol::Ax25(v1::ax25::Sent {}))
        }))
    );

    let heard =
        protocol::ax25::Frame::ui(id("APRS"), id("W1AW"), &[], Pid::NoLayer3, b"hi").encode();
    engine.switch.route_frame(VHF, &heard);
    let received = tokio::time::timeout(Duration::from_secs(5), events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Some(v1::datagram_event::Event::Received(received)) = received.event else {
        panic!("expected Received");
    };
    let Some(v1::received::Protocol::Ax25(ui)) = received.protocol else {
        panic!("an AX.25 UI frame");
    };
    assert_eq!(
        (ui.source, ui.destination, ui.info),
        (Some(address("W1AW")), Some(address("APRS")), b"hi".to_vec())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_another_client_holds_is_in_use() {
    let engine = engine().await;
    let mut first = registered(&engine.address).await;
    let mut second = registered(&engine.address).await;
    let bind = |port: &str| v1::BindRequest {
        port: port.to_owned(),
        protocol: Some(v1::bind_request::Protocol::Ax25(address("N7LEM-10"))),
    };
    first.packet.bind(bind("vhf")).await.unwrap();
    first.packet.bind(bind("vhf")).await.unwrap();
    let status = second.packet.bind(bind("vhf")).await.unwrap_err();
    assert_eq!(reason(&status), (tonic::Code::AlreadyExists, "IN_USE".to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_monitor_tells_of_each_frame_decoded() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let mut watching = client
        .packet
        .monitor(v1::MonitorRequest { heard: false, frames: true, ports: Vec::new(), filter: None })
        .await
        .unwrap()
        .into_inner();
    let heard =
        protocol::ax25::Frame::ui(id("APRS"), id("W1AW"), &[], Pid::NoLayer3, b"hi").encode();
    engine.switch.route_frame(VHF, &heard);
    let event = tokio::time::timeout(Duration::from_secs(5), watching.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Some(v1::monitor_event::Event::Observed(observed)) = event.event else {
        panic!("expected Observed");
    };
    assert_eq!(observed.port, "vhf");
    assert_eq!(observed.direction(), v1::Direction::Received);
    let Some(v1::observed::Frame::Ax25(frame)) = observed.frame else {
        panic!("an AX.25 frame");
    };
    assert_eq!(
        (frame.source, frame.destination, frame.pid, frame.info),
        (Some(address("W1AW")), Some(address("APRS")), Some(0xF0), b"hi".to_vec())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reaped_client_has_its_circuits_disconnected() {
    let mut engine = engine().await;
    let channel = channel(&engine.address).await;
    let mut client = Client {
        packet: PacketClient::new(channel.clone()),
        station: StationClient::new(channel.clone()),
        descriptor: Vec::new(),
    };
    client.packet.register(v1::RegisterRequest { resume: None }).await.unwrap();
    let (_circuit, up, events) = accepted_circuit(&engine, &mut client).await;
    drop((up, events, client, channel));
    loop {
        let (after, fire) = tokio::time::timeout(Duration::from_secs(5), engine.graces.recv())
            .await
            .unwrap()
            .unwrap();
        if after == Duration::from_secs(30) {
            let _ = fire.send(());
            break;
        }
    }
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Disc));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_station_lists_its_ports_and_a_clients_objects() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    listen_ax25(&mut client, "NJ7P").await;
    let ports = client.station.ports(v1::PortsRequest {}).await.unwrap().into_inner();
    assert_eq!(ports.ports.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["vhf", "LOCAL"]);
    let objects = client.station.objects(v1::ObjectsRequest {}).await.unwrap().into_inner();
    assert_eq!(objects.listeners.len(), 1);
    assert!(objects.listeners[0].mine);
    let unregister = v1::UnregisterRequest {
        client: Some(v1::Client { descriptor: client.descriptor.clone() }),
    };
    client.packet.unregister(unregister).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_netrom_circuit_between_two_nodes_is_placed_held_accepted_and_spoken_on() {
    traced();
    let mut a = netrom_engine("N7LEM").await;
    let mut b = netrom_engine("VK2DOT").await;
    wire_together(&mut a, &mut b);
    let mut on_a = registered(&a.address).await;
    let mut on_b = registered(&b.address).await;
    let listener = on_a
        .packet
        .listen(v1::ListenRequest {
            r#type: v1::SocketType::Seqpacket.into(),
            protocol: Some(v1::listen_request::Protocol::Netrom(v1::netrom::Listen {
                address: Some(address("N7LEM")),
                advertise: vec![v1::netrom::Advertisement {
                    alias: Some(v1::netrom::Alias { alias: "NODEA".to_owned() }),
                    quality: 255,
                }],
                options: None,
            })),
            backlog: None,
            hold: None,
        })
        .await
        .unwrap()
        .into_inner()
        .listener
        .unwrap();
    until_learned(&mut on_b, |routes| {
        routes.destinations.iter().any(|d| d.node == Some(address("N7LEM")))
    })
    .await;
    until_learned(&mut on_a, |routes| {
        routes.neighbours.iter().any(|n| n.node == Some(address("VK2DOT")))
    })
    .await;
    let connected = on_b
        .packet
        .connect(v1::ConnectRequest {
            r#type: v1::SocketType::Seqpacket.into(),
            protocol: Some(v1::connect_request::Protocol::Netrom(v1::netrom::Connect {
                destination: Some(address("N7LEM")),
                user: Some(address("VK2DOT-5")),
                options: None,
            })),
        })
        .await
        .unwrap()
        .into_inner();
    let (b_up, mut b_events) = attach(&mut on_b, connected.circuit.unwrap(), 0).await;
    next(&mut b_events).await;
    let (held, _calls) = held(&mut on_a, listener).await;
    let a_circuit = held.circuit.unwrap();
    on_a.packet
        .accept(v1::AcceptRequest { circuit: Some(a_circuit.clone()), options: None })
        .await
        .unwrap();
    let v1::circuit_event::Event::Established(established) = next(&mut b_events).await else {
        panic!("B's circuit is established");
    };
    assert_eq!(
        established.protocol,
        Some(v1::established::Protocol::Netrom(v1::netrom::Established {
            remote: Some(v1::netrom::Address {
                node: Some(address("N7LEM")),
                user: Some(address("N7LEM"))
            }),
            local: Some(v1::netrom::Address {
                node: Some(address("VK2DOT")),
                user: Some(address("VK2DOT-5"))
            }),
            window: 0,
        })),
        "the node called, and the operator here it is for"
    );
    let (a_up, mut a_events) = attach(&mut on_a, a_circuit, 0).await;
    next(&mut a_events).await;
    a_up.send(data(b"WELCOME")).await.unwrap();
    assert_eq!(next(&mut b_events).await, v1::circuit_event::Event::Data(b"WELCOME".to_vec()));
    b_up.send(data(b"HELLO")).await.unwrap();
    assert_eq!(next(&mut a_events).await, v1::circuit_event::Event::Data(b"HELLO".to_vec()));
    b_up.send(v1::AttachUp {
        message: Some(v1::attach_up::Message::Disconnect(v1::Disconnect {})),
    })
    .await
    .unwrap();
    assert!(
        matches!(next(&mut a_events).await, v1::circuit_event::Event::Closed(_)),
        "A hears B hang up"
    );
    assert!(
        matches!(next(&mut b_events).await, v1::circuit_event::Event::Closed(_)),
        "B's disconnect completes"
    );
}

/// An engine whose one port, NJ7P, is a DAMA slave.
async fn dama_engine() -> Engine {
    engine_with_mac(|tx| Arc::new(bare_mac_of("NJ7P", tx).with_dama_slave())).await
}

/// A master's SABM to us, which is a poll.
fn master_sabm(from: &str) -> Bytes {
    protocol::ax25::Frame::command_u(id("NJ7P"), id(from), Unnumbered::Sabm, Poll::Poll)
        .as_dama_master()
        .encode()
}

/// A master's poll: an RR command with P set, acknowledging `nr`.
fn master_poll(from: &str, nr: u8) -> Bytes {
    protocol::ax25::Frame::command_s(
        id("NJ7P"),
        id(from),
        SupervisoryKind::Rr,
        Seq::new(nr, Modulus::Mod8).unwrap(),
        Poll::Poll,
    )
    .as_dama_master()
    .encode()
}

/// A master's I-frame, which asks for nothing: the turn is not
/// given until it polls.
fn master_data(from: &str, ns: u8, text: &[u8]) -> Bytes {
    protocol::ax25::Frame::command_i(
        id("NJ7P"),
        id(from),
        Seq::new(ns, Modulus::Mod8).unwrap(),
        Seq::new(0, Modulus::Mod8).unwrap(),
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::copy_from_slice(text),
    )
    .as_dama_master()
    .encode()
}

/// The next frame on the wire, read under mod 8.
#[allow(clippy::items_after_test_module)]
fn on_wire(wire: &crossbeam_channel::Receiver<crate::port::Leaving>) -> protocol::ax25::Frame {
    let raw = wire.recv_timeout(Duration::from_secs(5)).expect("a frame on the wire");
    protocol::ax25::Addressed::parse(&raw)
        .expect("an AX.25 frame")
        .into_frame(Modulus::Mod8)
        .expect("mod 8")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dama_slave_port_answers_a_master_only_in_the_turn_it_is_given() {
    let engine = dama_engine().await;
    let mut client = registered(&engine.address).await;
    let listener = listen_ax25(&mut client, "NJ7P").await.listener.unwrap();
    engine.switch.route_frame(VHF, &master_sabm("N7LEM"));
    let (held, _calls) = held(&mut client, listener).await;
    client.packet.accept(v1::AcceptRequest { circuit: held.circuit, options: None }).await.unwrap();
    assert_eq!(
        on_wire(&engine.wire).control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) },
        "the SABM is a poll, and the UA answers it"
    );

    // Data the master sends without polling: the acknowledgment
    // waits for a turn, however long T2 is.
    engine.switch.route_frame(VHF, &master_data("N7LEM", 0, b"held"));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(engine.wire.try_recv().is_err(), "nothing goes unpolled");

    engine.switch.route_frame(VHF, &master_poll("N7LEM", 0));
    assert_eq!(
        on_wire(&engine.wire).control(),
        ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: Seq::new(1, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::Final),
        },
        "the turn takes the acknowledgment the master is owed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_poll_on_one_link_gives_the_turn_to_every_link_of_the_port() {
    let engine = dama_engine().await;
    let mut client = registered(&engine.address).await;
    let listener = listen_ax25(&mut client, "NJ7P").await.listener.unwrap();
    let mut calls = client
        .packet
        .calls(v1::CallsRequest { listener: Some(listener) })
        .await
        .unwrap()
        .into_inner();
    for master in ["N7LEM", "VK3XX"] {
        engine.switch.route_frame(VHF, &master_sabm(master));
        let event = tokio::time::timeout(Duration::from_secs(5), calls.message())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let Some(v1::calls_event::Event::Held(held)) = event.event else {
            panic!("expected Held");
        };
        client
            .packet
            .accept(v1::AcceptRequest { circuit: held.circuit, options: None })
            .await
            .unwrap();
        assert_eq!(
            on_wire(&engine.wire).control().to_owned(),
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
    }

    // The second master's data waits, and the first master's poll
    // is what sends the answer to it.
    engine.switch.route_frame(VHF, &master_data("VK3XX", 0, b"held"));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(engine.wire.try_recv().is_err(), "nothing goes unpolled");

    engine.switch.route_frame(VHF, &master_poll("N7LEM", 0));
    let mut answered: Vec<(station::Id, ControlField)> = Vec::new();
    for _ in 0..2 {
        let frame = on_wire(&engine.wire);
        answered.push((*frame.dst_id(), frame.control()));
    }
    answered.sort_by_key(|(dst, _)| *dst);
    assert_eq!(
        answered,
        vec![
            (
                id("N7LEM"),
                ControlField::S {
                    kind: SupervisoryKind::Rr,
                    nr: Seq::new(0, Modulus::Mod8).unwrap(),
                    poll_final: PollFinal::Final(Final::Final),
                }
            ),
            (
                id("VK3XX"),
                ControlField::S {
                    kind: SupervisoryKind::Rr,
                    nr: Seq::new(1, Modulus::Mod8).unwrap(),
                    poll_final: PollFinal::Final(Final::NotFinal),
                }
            ),
        ],
        "the link polled answers the poll, and the other sends the \
         acknowledgment it owed"
    );
}

async fn arngll_engine(policy: crate::config::PortArngll) -> Engine {
    engine_with_mac(move |tx| Arc::new(bare_mac_of("NJ7P", tx).with_arngll(policy))).await
}

fn arngll_on_wire(
    wire: &crossbeam_channel::Receiver<crate::port::Leaving>,
) -> (protocol::arngll::FrameInfo, Vec<u8>, Bytes) {
    let raw = wire.recv_timeout(Duration::from_secs(5)).expect("an ARNGLL frame on the wire");
    let (info, payload) = protocol::arngll::FrameInfo::parse(&raw).expect("ARNGLL");
    (info, payload.to_vec(), raw.frame)
}

async fn started(timers: &mut Started) -> (Duration, tokio::sync::oneshot::Sender<()>) {
    tokio::time::timeout(Duration::from_secs(5), timers.recv())
        .await
        .expect("a timeout started")
        .expect("running")
}

#[tokio::test(flavor = "multi_thread")]
async fn an_arngll_message_to_a_station_is_sent_again_until_acknowledged() {
    let mut engine = arngll_engine(crate::config::PortArngll::default()).await;
    let mut client = registered(&engine.address).await;
    let bind = client
        .packet
        .bind(v1::BindRequest {
            port: "vhf".to_owned(),
            protocol: Some(v1::bind_request::Protocol::Arngll(v1::arngll::Address {
                address: "NJ7P".to_owned(),
            })),
        })
        .await
        .unwrap()
        .into_inner()
        .bind;
    let (up, ups) = tokio::sync::mpsc::channel(4);
    up.send(v1::DatagramUp {
        message: Some(v1::datagram_up::Message::Open(v1::DatagramOpen { bind, filter: None })),
    })
    .await
    .unwrap();
    let mut events = client
        .packet
        .datagram(tokio_stream::wrappers::ReceiverStream::new(ups))
        .await
        .unwrap()
        .into_inner();
    events.next().await.unwrap().unwrap();
    let send = |sequence: u64, payload: &[u8]| v1::DatagramUp {
        message: Some(v1::datagram_up::Message::Send(v1::DatagramSend {
            sequence,
            message: Some(v1::datagram_send::Message::Arngll(v1::arngll::Send {
                destination: Some(v1::arngll::Address { address: "N7LEM".to_owned() }),
                relay: None,
                acknowledge: None,
                payload: payload.to_vec(),
            })),
        })),
    };
    up.send(send(1, b"hello")).await.unwrap();
    let (first, payload, raw) = arngll_on_wire(&engine.wire);
    assert!(first.ack_requested());
    assert_eq!(first.dst(), ham("N7LEM"));
    assert_eq!(payload, b"hello");
    let (after, expire) = started(&mut engine.timers).await;
    assert_eq!(after, Duration::from_millis(3000));
    expire.send(()).unwrap();
    let (again, _, raw_again) = arngll_on_wire(&engine.wire);
    assert_eq!(raw_again, raw, "the same frame goes again");
    let (_, _pending) = started(&mut engine.timers).await;
    let ack = protocol::arngll::relay::generate_ack(&again, &raw).unwrap();
    engine.switch.route_frame(VHF, &ack.to_vec(&[]));
    let sent = tokio::time::timeout(Duration::from_secs(5), events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        sent.event,
        Some(v1::datagram_event::Event::Sent(v1::Sent {
            sequence: 1,
            protocol: Some(v1::sent::Protocol::Arngll(v1::arngll::Sent {
                acknowledged: true,
                tries: 2
            }))
        }))
    );
}

fn quiet(
    wire: &crossbeam_channel::Receiver<crate::port::Leaving>,
    during: Duration,
) -> Vec<protocol::ax25::Frame> {
    let deadline = std::time::Instant::now() + during;
    let mut sent = Vec::new();
    while let Ok(raw) = wire.recv_deadline(deadline) {
        sent.push(protocol::ax25::Frame::parse(&raw).expect("valid AX.25"));
    }
    sent
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_is_held_unanswered_until_it_is_accepted_and_its_sabm_again_is_the_same_call() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let listener = listen_ax25(&mut client, "NJ7P").await.listener.unwrap();
    engine.switch.route_frame(VHF, &sabm());
    let (held, mut calls) = held(&mut client, listener).await;
    engine.switch.route_frame(VHF, &sabm());
    assert_eq!(
        quiet(&engine.wire, Duration::from_millis(300)),
        Vec::new(),
        "no UA before the accept"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(300), calls.message()).await.is_err(),
        "the SABM again is the call already held"
    );
    client.packet.accept(v1::AcceptRequest { circuit: held.circuit, options: None }).await.unwrap();
    let ua = wait_for(&engine.wire, unnumbered(UnnumberedKind::Ua));
    assert_eq!(ua.dst_id(), &id("N7LEM"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_call_refused_is_answered_dm() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let listener = listen_ax25(&mut client, "NJ7P").await.listener.unwrap();
    engine.switch.route_frame(VHF, &sabm());
    let (held, _calls) = held(&mut client, listener).await;
    client
        .packet
        .refuse(v1::RefuseRequest { circuit: held.circuit, protocol: None })
        .await
        .unwrap();
    let dm = wait_for(&engine.wire, unnumbered(UnnumberedKind::Dm));
    assert_eq!(dm.dst_id(), &id("N7LEM"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_call_nobody_answers_in_its_hold_is_answered_dm() {
    let mut engine = engine().await;
    let mut client = registered(&engine.address).await;
    let reply = listen_ax25(&mut client, "NJ7P").await;
    assert_eq!(reply.hold, Some(prost_types::Duration { seconds: 5, nanos: 0 }));
    engine.switch.route_frame(VHF, &sabm());
    let (_held, _calls) = held(&mut client, reply.listener.unwrap()).await;
    let (after, fire) =
        tokio::time::timeout(Duration::from_secs(5), engine.graces.recv()).await.unwrap().unwrap();
    assert_eq!(after, Duration::from_secs(5));
    let _ = fire.send(());
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Dm));
}

async fn bound_datagrams(
    client: &mut Client,
    address_bound: &str,
) -> (tokio::sync::mpsc::Sender<v1::DatagramUp>, tonic::Streaming<v1::DatagramEvent>) {
    let bind = client
        .packet
        .bind(v1::BindRequest {
            port: "vhf".to_owned(),
            protocol: Some(v1::bind_request::Protocol::Ax25(address(address_bound))),
        })
        .await
        .unwrap()
        .into_inner()
        .bind;
    let (up, ups) = tokio::sync::mpsc::channel(4);
    up.send(v1::DatagramUp {
        message: Some(v1::datagram_up::Message::Open(v1::DatagramOpen { bind, filter: None })),
    })
    .await
    .unwrap();
    let mut events = client
        .packet
        .datagram(tokio_stream::wrappers::ReceiverStream::new(ups))
        .await
        .unwrap()
        .into_inner();
    events.next().await.unwrap().unwrap();
    (up, events)
}

fn raw(
    source: &str,
    via: &[(&str, bool)],
    command: bool,
    control: v1::ax25::control::Kind,
) -> v1::DatagramUp {
    v1::DatagramUp {
        message: Some(v1::datagram_up::Message::Send(v1::DatagramSend {
            sequence: 3,
            message: Some(v1::datagram_send::Message::Raw(v1::ax25::Frame {
                destination: Some(address("W1AW")),
                source: Some(address(source)),
                via: via
                    .iter()
                    .map(|&(hop, repeated)| v1::ax25::Digipeater {
                        address: Some(address(hop)),
                        repeated,
                    })
                    .collect(),
                command,
                control: Some(v1::ax25::Control { kind: Some(control) }),
                modulus: v1::ax25::Modulus::Modulus8.into(),
                pid: Some(0xF0),
                info: b"raw".to_vec(),
            })),
        })),
    }
}

fn ui_control() -> v1::ax25::control::Kind {
    v1::ax25::control::Kind::U(v1::ax25::Unnumbered {
        kind: v1::ax25::unnumbered::Kind::Ui.into(),
        poll_final: false,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_raw_frame_goes_as_given_from_the_bound_address_or_through_it() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let (up, mut events) = bound_datagrams(&mut client, "N7LEM-10").await;

    up.send(raw("N7LEM-10", &[], true, ui_control())).await.unwrap();
    assert_eq!(
        wait_for(&engine.wire, unnumbered(UnnumberedKind::Ui)),
        protocol::ax25::Frame::ui(id("W1AW"), id("N7LEM-10"), &[], Pid::NoLayer3, b"raw")
    );
    events.next().await.unwrap().unwrap();

    up.send(raw("VK2DOT", &[("N7LEM-10", true)], true, ui_control())).await.unwrap();
    let mut repeated =
        protocol::ax25::Frame::ui(id("W1AW"), id("VK2DOT"), &[], Pid::NoLayer3, b"raw");
    repeated.along(&[(id("N7LEM-10"), true)]);
    assert_eq!(wait_for(&engine.wire, unnumbered(UnnumberedKind::Ui)), repeated);
    events.next().await.unwrap().unwrap();

    let rr = v1::ax25::control::Kind::S(v1::ax25::Supervisory {
        kind: v1::ax25::supervisory::Kind::Rr.into(),
        nr: 3,
        poll_final: true,
    });
    up.send(raw("N7LEM-10", &[], false, rr)).await.unwrap();
    assert_eq!(
        wait_for(&engine.wire, |f| matches!(f.control(), ControlField::S { .. })),
        protocol::ax25::Frame::response_s(
            id("W1AW"),
            id("N7LEM-10"),
            SupervisoryKind::Rr,
            Seq::new(3, Modulus::Mod8).unwrap(),
            Final::Final
        )
    );
    events.next().await.unwrap().unwrap();

    up.send(raw("VK2DOT", &[("N7LEM-10", false)], true, ui_control())).await.unwrap();
    let status = events.next().await.unwrap().unwrap_err();
    assert_eq!(reason(&status), (tonic::Code::InvalidArgument, "SOURCE_NOT_BOUND".to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_alias_advertised_for_one_callsign_is_in_use_for_another() {
    let mut a = netrom_engine("N7LEM").await;
    let mut b = netrom_engine("VK2DOT").await;
    wire_together(&mut a, &mut b);
    let mut client = registered(&a.address).await;
    let listen = |call: &str| v1::ListenRequest {
        r#type: v1::SocketType::Seqpacket.into(),
        protocol: Some(v1::listen_request::Protocol::Netrom(v1::netrom::Listen {
            address: Some(address(call)),
            advertise: vec![v1::netrom::Advertisement {
                alias: Some(v1::netrom::Alias { alias: "LEMBBS".to_owned() }),
                quality: 200,
            }],
            options: None,
        })),
        backlog: None,
        hold: None,
    };
    client.packet.listen(listen("N7LEM-1")).await.unwrap();
    let status = client.packet.listen(listen("N7LEM-2")).await.unwrap_err();
    assert_eq!(reason(&status), (tonic::Code::AlreadyExists, "ALIAS_IN_USE".to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_calls_stream_replaces_the_old_and_is_offered_the_calls_still_held() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let listener = listen_ax25(&mut client, "NJ7P").await.listener.unwrap();
    engine.switch.route_frame(VHF, &sabm());
    let (first, mut old) = held(&mut client, listener.clone()).await;
    let (again, _new) = held(&mut client, listener).await;
    assert_eq!(again.circuit, first.circuit);
    let replaced =
        tokio::time::timeout(Duration::from_secs(5), old.message()).await.unwrap().unwrap_err();
    assert_eq!(reason(&replaced), (tonic::Code::Aborted, "REPLACED".to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_monitor_that_falls_behind_is_told_how_many_frames_it_lost() {
    let engine = engine().await;
    let channel = tonic::transport::Endpoint::from_shared(engine.address.clone())
        .unwrap()
        .initial_stream_window_size(1024)
        .connect()
        .await
        .unwrap();
    let mut packet = PacketClient::new(channel);
    packet.register(v1::RegisterRequest { resume: None }).await.unwrap();
    let mut watching = packet
        .monitor(v1::MonitorRequest { heard: false, frames: true, ports: Vec::new(), filter: None })
        .await
        .unwrap()
        .into_inner();
    let heard =
        protocol::ax25::Frame::ui(id("APRS"), id("W1AW"), &[], Pid::NoLayer3, b"hi").encode();
    engine.switch.route_frame(VHF, &heard);
    tokio::time::timeout(Duration::from_secs(5), watching.next()).await.unwrap().unwrap().unwrap();
    for _ in 0..1000 {
        engine.switch.route_frame(VHF, &heard);
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), watching.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Some(v1::monitor_event::Event::Dropped(dropped)) = event.event {
            assert!(dropped.count > 0);
            return;
        }
        assert!(std::time::Instant::now() < deadline, "no Dropped was reported");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_monitor_decodes_a_nodes_broadcast() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let mut watching = client
        .packet
        .monitor(v1::MonitorRequest { heard: false, frames: true, ports: Vec::new(), filter: None })
        .await
        .unwrap()
        .into_inner();
    let mut body = vec![0xFF];
    body.extend_from_slice(b"LEMHUB");
    let nodes =
        protocol::ax25::Frame::ui(id("NODES"), id("N7LEM"), &[], Pid::NetRom, &body).encode();
    engine.switch.route_frame(VHF, &nodes);
    let event = tokio::time::timeout(Duration::from_secs(5), watching.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Some(v1::monitor_event::Event::Observed(observed)) = event.event else {
        panic!("expected Observed");
    };
    let Some(v1::observed::Layer3::Netrom(packet)) = observed.layer3 else {
        panic!("a NET/ROM packet, got {:?}", observed.layer3);
    };
    assert_eq!(
        packet.body,
        Some(v1::netrom::packet::Body::Nodes(v1::netrom::Nodes {
            sender: Some(v1::netrom::Alias { alias: "LEMHUB".to_owned() }),
            entries: Vec::new(),
        }))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_monitor_tells_who_was_heard_and_through_whom() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let mut watching = client
        .packet
        .monitor(v1::MonitorRequest { heard: true, frames: false, ports: Vec::new(), filter: None })
        .await
        .unwrap()
        .into_inner();
    let mut heard = protocol::ax25::Addressed::parse(
        &protocol::ax25::Frame::ui(
            id("APRS"),
            id("W1AW"),
            &[id("RELAY"), id("WIDE2-1")],
            Pid::NoLayer3,
            b"hi",
        )
        .encode(),
    )
    .unwrap();
    heard.digipeat(&[id("RELAY")]);
    engine.switch.route_frame(VHF, &heard.encode());
    let event = tokio::time::timeout(Duration::from_secs(5), watching.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Some(v1::monitor_event::Event::Heard(heard)) = event.event else {
        panic!("expected Heard, got {event:?}");
    };
    assert_eq!(
        (heard.port.as_str(), heard.station, heard.via),
        (
            "vhf",
            Some(v1::heard::Station::Ax25(address("W1AW"))),
            vec![
                v1::ax25::Digipeater { address: Some(address("RELAY")), repeated: true },
                v1::ax25::Digipeater { address: Some(address("WIDE2-1")), repeated: false },
            ]
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_monitor_decodes_a_connect_request_with_its_window_its_user_and_its_node() {
    use urf::codec::netrom::header::{
        ConnectRequestInfo, NetworkHeader, NodeAddress, TransportHeader,
    };
    use urf_protocol::netrom::Opcode;
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let mut watching = client
        .packet
        .monitor(v1::MonitorRequest { heard: false, frames: true, ports: Vec::new(), filter: None })
        .await
        .unwrap()
        .into_inner();
    let request = ConnectRequestInfo { window: 4, user: id("KF7HVM"), node: id("N7LEM"), t1: None };
    let netrom = urf::codec::netrom::frame::Frame::new(
        NetworkHeader::new(NodeAddress::from(id("G8BPQ")), NodeAddress::from(id("W1AW")), 7),
        &TransportHeader::new(1, 2, 0, 0, Opcode::ConnectRequest),
        &request.encode(),
    );
    let frame =
        protocol::ax25::Frame::ui(id("W1AW"), id("G8BPQ"), &[], Pid::NetRom, &netrom.encode())
            .encode();
    engine.switch.route_frame(VHF, &frame);
    let event = tokio::time::timeout(Duration::from_secs(5), watching.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Some(v1::monitor_event::Event::Observed(observed)) = event.event else {
        panic!("expected Observed");
    };
    let Some(v1::observed::Layer3::Netrom(packet)) = observed.layer3 else {
        panic!("a NET/ROM packet, got {:?}", observed.layer3);
    };
    assert_eq!(
        packet.body,
        Some(v1::netrom::packet::Body::Transport(v1::netrom::Transport {
            circuit_index: 1,
            circuit_id: 2,
            tx_sequence: 0,
            rx_sequence: 0,
            opcode: v1::netrom::transport::Opcode::ConnectRequest.into(),
            choke: false,
            nak: false,
            more: false,
            info: request.encode(),
            detail: Some(v1::netrom::transport::Detail::ConnectRequest(
                v1::netrom::ConnectRequest {
                    window: 4,
                    user: Some(address("KF7HVM")),
                    node: Some(address("N7LEM")),
                }
            )),
        }))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_live_circuit_takes_a_new_paclen() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let (circuit, up, _events) = accepted_circuit(&engine, &mut client).await;
    let paclen = |n: u32| v1::Options {
        protocol: Some(v1::options::Protocol::Ax25(v1::ax25::Options {
            paclen: Some(n),
            ..Default::default()
        })),
    };
    let effective = client
        .packet
        .set_options(v1::SetOptionsRequest { circuit: Some(circuit), options: Some(paclen(4)) })
        .await
        .unwrap()
        .into_inner()
        .effective;
    assert_eq!(effective, Some(paclen(4)));
    up.send(data(b"ABCDEFGH")).await.unwrap();
    assert_eq!(wait_for(&engine.wire, information).info().as_ref(), b"ABCD");
    assert_eq!(wait_for(&engine.wire, information).info().as_ref(), b"EFGH");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_monitor_decodes_a_rose_clear_request() {
    use urf::codec::rose::packet::{Cause, Lci, Packet, PacketBody};
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let mut watching = client
        .packet
        .monitor(v1::MonitorRequest { heard: false, frames: true, ports: Vec::new(), filter: None })
        .await
        .unwrap()
        .into_inner();
    let clear = Packet {
        lci: Lci::try_from(5).unwrap(),
        body: PacketBody::ClearRequest {
            cause: Cause::NumberBusy,
            diagnostic: 0x42,
            facilities: Bytes::new(),
        },
    };
    let frame =
        protocol::ax25::Frame::ui(id("NJ7P"), id("W1AW"), &[], Pid::X25Plp, &clear.encode())
            .encode();
    engine.switch.route_frame(VHF, &frame);
    let event = tokio::time::timeout(Duration::from_secs(5), watching.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Some(v1::monitor_event::Event::Observed(observed)) = event.event else {
        panic!("expected Observed");
    };
    assert_eq!(
        observed.layer3,
        Some(v1::observed::Layer3::Rose(v1::rose::Packet {
            lci: 5,
            r#type: v1::rose::packet::Type::ClearRequest.into(),
            calling: None,
            called: None,
            cleared: Some(v1::rose::Cleared { cause: 1, diagnostic: 0x42, local: false }),
            data: Vec::new(),
        }))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_monitor_decodes_an_arp_request_with_its_callsign() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let mut watching = client
        .packet
        .monitor(v1::MonitorRequest { heard: false, frames: true, ports: Vec::new(), filter: None })
        .await
        .unwrap()
        .into_inner();
    let mut request = vec![0, 3, 0x08, 0x00, 7, 4, 0, 1];
    request.extend_from_slice(&[0xAE, 0x62, 0x82, 0xAE, 0x40, 0x40, 0x60]);
    request.extend_from_slice(&[44, 88, 1, 1]);
    request.extend_from_slice(&[0; 7]);
    request.extend_from_slice(&[44, 88, 2, 2]);
    let frame =
        protocol::ax25::Frame::ui(id("QST"), id("W1AW"), &[], Pid::ArpaAddress, &request).encode();
    engine.switch.route_frame(VHF, &frame);
    let event = tokio::time::timeout(Duration::from_secs(5), watching.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Some(v1::monitor_event::Event::Observed(observed)) = event.event else {
        panic!("expected Observed");
    };
    assert_eq!(
        observed.layer3,
        Some(v1::observed::Layer3::Arp(v1::Arp {
            operation: 1,
            sender_hardware: Some(address("W1AW")),
            sender: 0x2C58_0101,
            target_hardware: None,
            target: 0x2C58_0202,
        }))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_monitor_decodes_an_ip_header_with_its_ports() {
    let engine = engine().await;
    let mut client = registered(&engine.address).await;
    let mut watching = client
        .packet
        .monitor(v1::MonitorRequest { heard: false, frames: true, ports: Vec::new(), filter: None })
        .await
        .unwrap()
        .into_inner();
    let mut datagram = vec![0x45, 0x00, 0x00, 0x28, 0x00, 0x01, 0x00, 0x00, 0x40, 0x11, 0, 0];
    datagram.extend_from_slice(&[44, 88, 1, 1, 44, 88, 2, 2, 0x00, 0x35, 0x04, 0xD2]);
    let frame =
        protocol::ax25::Frame::ui(id("N7LEM"), id("W1AW"), &[], Pid::ArpaInternet, &datagram)
            .encode();
    engine.switch.route_frame(VHF, &frame);
    let event = tokio::time::timeout(Duration::from_secs(5), watching.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Some(v1::monitor_event::Event::Observed(observed)) = event.event else {
        panic!("expected Observed");
    };
    assert_eq!(
        observed.layer3,
        Some(v1::observed::Layer3::Ip(v1::Ip {
            src: 0x2C58_0101,
            dst: 0x2C58_0202,
            protocol: 17,
            length: 40,
            ports: Some(v1::Ports { src: 53, dst: 1234 }),
        }))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_netrom_call_is_held_unconfirmed_until_refused() {
    let mut a = netrom_engine("N7LEM").await;
    let mut b = netrom_engine("VK2DOT").await;
    wire_together(&mut a, &mut b);
    let mut on_a = registered(&a.address).await;
    let mut on_b = registered(&b.address).await;
    let listener = on_a
        .packet
        .listen(v1::ListenRequest {
            r#type: v1::SocketType::Seqpacket.into(),
            protocol: Some(v1::listen_request::Protocol::Netrom(v1::netrom::Listen {
                address: Some(address("N7LEM")),
                advertise: vec![v1::netrom::Advertisement {
                    alias: Some(v1::netrom::Alias { alias: "NODEA".to_owned() }),
                    quality: 255,
                }],
                options: None,
            })),
            backlog: None,
            hold: None,
        })
        .await
        .unwrap()
        .into_inner()
        .listener
        .unwrap();
    until_learned(&mut on_b, |routes| {
        routes.destinations.iter().any(|d| d.node == Some(address("N7LEM")))
    })
    .await;
    until_learned(&mut on_a, |routes| {
        routes.neighbours.iter().any(|n| n.node == Some(address("VK2DOT")))
    })
    .await;
    let connected = on_b
        .packet
        .connect(v1::ConnectRequest {
            r#type: v1::SocketType::Seqpacket.into(),
            protocol: Some(v1::connect_request::Protocol::Netrom(v1::netrom::Connect {
                destination: Some(address("N7LEM")),
                user: Some(address("VK2DOT-5")),
                options: None,
            })),
        })
        .await
        .unwrap()
        .into_inner();
    let (_b_up, mut b_events) = attach(&mut on_b, connected.circuit.unwrap(), 0).await;
    next(&mut b_events).await;
    let (held, _calls) = held(&mut on_a, listener).await;
    let unanswered = tokio::time::timeout(Duration::from_millis(500), b_events.message()).await;
    assert!(unanswered.is_err(), "B heard {unanswered:?} before A answered");
    on_a.packet.refuse(v1::RefuseRequest { circuit: held.circuit, protocol: None }).await.unwrap();
    let v1::circuit_event::Event::ConnectFailed(failed) = next(&mut b_events).await else {
        panic!("B's call fails");
    };
    assert_eq!(
        failed.cause,
        Some(v1::connect_failed::Cause::Netrom(v1::netrom::ConnectFailed {
            reason: v1::netrom::connect_failed::Reason::Refused.into()
        }))
    );
}

#[test]
fn a_placed_rose_circuit_names_the_address_called_and_this_node_with_its_user() {
    let here = urf::types::rose::Address::parse("2080000002").unwrap();
    let there = urf::types::rose::Address::parse("2080000001").unwrap();
    assert_eq!(
        super::wire::rose_placed(there, id("N7LEM-9"), here, id("VK2DOT-5")),
        v1::established::Protocol::Rose(v1::rose::Established {
            remote: Some(v1::rose::Station {
                address: Some(v1::rose::Address { dnic: "2080".into(), number: "000001".into() }),
                callsign: Some(address("N7LEM-9")),
            }),
            local: Some(v1::rose::Station {
                address: Some(v1::rose::Address { dnic: "2080".into(), number: "000002".into() }),
                callsign: Some(address("VK2DOT-5")),
            }),
            lci: 0,
        })
    );
}

fn node_named(call: &str, alias: &str) -> v1::ConfigureRequest {
    v1::ConfigureRequest {
        netrom: Some(v1::netrom::Node {
            callsign: Some(address(call)),
            alias: Some(v1::netrom::Alias { alias: alias.to_owned() }),
        }),
        ports: vec![v1::PortIdentity {
            port: "vhf".to_owned(),
            digipeat: vec![address("RELAY")],
            callsign: Some(address(call)),
        }],
        ..v1::ConfigureRequest::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_identity_configured_is_the_one_in_force_at_its_generation() {
    let a = netrom_engine_as("N7LEM", vec![], None, false).await;
    let mut client = registered(&a.address).await;
    let none =
        client.station.configuration(v1::ConfigurationRequest {}).await.unwrap().into_inner();
    assert_eq!((none.generation, none.identity), (0, Some(v1::ConfigureRequest::default())));
    let configured = client.station.configure(node_named("N7LEM", "LEMHUB")).await.unwrap();
    assert_eq!(configured.into_inner().generation, 1);
    let again = client.station.configure(node_named("N7LEM", "LEMHUB")).await.unwrap();
    assert_eq!(again.into_inner().generation, 1, "the same identity again changes nothing");
    let read =
        client.station.configuration(v1::ConfigurationRequest {}).await.unwrap().into_inner();
    assert_eq!((read.generation, read.identity), (1, Some(node_named("N7LEM", "LEMHUB"))));
    let stale =
        v1::ConfigureRequest { expected_generation: Some(0), ..node_named("N7LEM", "OTHER") };
    let refused = client.station.configure(stale).await.unwrap_err();
    assert_eq!(reason(&refused), (tonic::Code::Aborted, "CONFIGURATION_CHANGED".to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_netrom_call_before_the_node_is_configured_is_refused_as_such() {
    let a = netrom_engine_as("N7LEM", vec![], None, false).await;
    let mut client = registered(&a.address).await;
    let refused = client
        .packet
        .connect(v1::ConnectRequest {
            r#type: v1::SocketType::Seqpacket.into(),
            protocol: Some(v1::connect_request::Protocol::Netrom(v1::netrom::Connect {
                destination: Some(address("VK2DOT")),
                user: Some(address("N7LEM-5")),
                options: None,
            })),
        })
        .await
        .unwrap_err();
    assert_eq!(reason(&refused), (tonic::Code::FailedPrecondition, "NOT_CONFIGURED".to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_static_netrom_route_is_a_locked_neighbour_until_removed() {
    let a = netrom_engine("N7LEM").await;
    let mut client = registered(&a.address).await;
    let route = v1::netrom::Route {
        neighbour: Some(address("VK2DOT")),
        port: "vhf".to_owned(),
        quality: 192,
        inp3: false,
    };
    client
        .station
        .route_add(v1::RouteAddRequest {
            protocol: Some(v1::route_add_request::Protocol::Netrom(route.clone())),
        })
        .await
        .unwrap();
    let stat = client.station.route_stat(v1::RouteStatRequest {}).await.unwrap().into_inner();
    assert_eq!(
        stat.neighbours,
        vec![v1::netrom::Neighbour {
            node: Some(address("VK2DOT")),
            port: "vhf".to_owned(),
            quality: 192,
            locked: true,
            inp3: false,
        }]
    );
    let remove = || v1::RouteRemoveRequest {
        protocol: Some(v1::route_remove_request::Protocol::Netrom(route.clone())),
    };
    client.station.route_remove(remove()).await.unwrap();
    let stat = client.station.route_stat(v1::RouteStatRequest {}).await.unwrap().into_inner();
    assert_eq!(stat.neighbours.iter().filter(|n| n.locked).count(), 0);
    let missing = client.station.route_remove(remove()).await.unwrap_err();
    assert_eq!(reason(&missing), (tonic::Code::NotFound, "ROUTE_NOT_FOUND".to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_static_route_added_before_the_node_is_configured_is_in_force_once_it_is() {
    let a = netrom_engine_as("N7LEM", vec![], None, false).await;
    let mut client = registered(&a.address).await;
    client
        .station
        .route_add(v1::RouteAddRequest {
            protocol: Some(v1::route_add_request::Protocol::Netrom(v1::netrom::Route {
                neighbour: Some(address("VK2DOT")),
                port: "vhf".to_owned(),
                quality: 150,
                inp3: false,
            })),
        })
        .await
        .unwrap();
    client.station.configure(node_named("N7LEM", "LEMHUB")).await.unwrap();
    let stat = client.station.route_stat(v1::RouteStatRequest {}).await.unwrap().into_inner();
    assert_eq!(
        stat.neighbours.iter().map(|n| (n.node.clone(), n.quality, n.locked)).collect::<Vec<_>>(),
        vec![(Some(address("VK2DOT")), 150, true)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_route_for_a_protocol_the_node_does_not_run_is_refused() {
    let a = engine().await;
    let mut client = registered(&a.address).await;
    let refused = client
        .station
        .route_add(v1::RouteAddRequest {
            protocol: Some(v1::route_add_request::Protocol::Rose(v1::rose::Route {
                prefix: Some(v1::rose::Address {
                    dnic: "2080".to_owned(),
                    number: "000000".to_owned(),
                }),
                digits: 4,
                neighbour: Some(address("VK2RZA")),
                port: "vhf".to_owned(),
            })),
        })
        .await
        .unwrap_err();
    assert_eq!(reason(&refused), (tonic::Code::Unimplemented, "PROTOCOL_NOT_OFFERED".to_owned()));
}

async fn neighbours_layer3_link() -> Engine {
    let at = protocol::netrom::routing::Via { id: id("N7LEM"), port: VHF };
    let netrom = Some(urf::wire::netrom::NeighborSettings::default());
    let route = crate::identity::Neighbor { netrom, ..crate::identity::Neighbor::direct(at) };
    let engine = netrom_engine_with("NJ7P", vec![route], None).await;
    engine.switch.route_frame(VHF, &sabm());
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Ua));
    engine
}

fn link_frames(sent: Vec<protocol::ax25::Frame>) -> Vec<ControlField> {
    sent.into_iter()
        .map(|f| f.control())
        .filter(|c| matches!(c, ControlField::U { kind, .. } if *kind != UnnumberedKind::Ui))
        .collect()
}

async fn text_held_on_the_link(engine: &Engine, client: &mut Client) -> v1::Held {
    let listener = listen_ax25(client, "NJ7P").await.listener.unwrap();
    engine.switch.route_frame(VHF, &caller_i_frame(0, Pid::NoLayer3, b"hello"));
    held(client, listener).await.0
}

async fn discarded_on_layer3_links(client: &mut Client, want: v1::ax25::Discarded) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let objects = client.station.objects(v1::ObjectsRequest {}).await.unwrap().into_inner();
        if objects.text_on_layer3_links == Some(want) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "discarded {:?}, not {want:?}",
            objects.text_on_layer3_links
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn text_on_a_neighbours_layer3_link_is_held_riding_it_and_accepted_with_nothing_on_the_air() {
    let engine = neighbours_layer3_link().await;
    let mut client = registered(&engine.address).await;
    let held = text_held_on_the_link(&engine, &mut client).await;
    let Some(v1::caller::Protocol::Ax25(caller)) = held.caller.unwrap().protocol else {
        panic!("an AX.25 caller");
    };
    assert_eq!(
        (caller.remote, caller.local, caller.on_layer3_link),
        (Some(address("N7LEM")), Some(address("NJ7P")), true)
    );

    let circuit = held.circuit.unwrap();
    client
        .packet
        .accept(v1::AcceptRequest { circuit: Some(circuit.clone()), options: None })
        .await
        .unwrap();
    assert_eq!(link_frames(quiet(&engine.wire, Duration::from_millis(300))), vec![]);
    let (_up, mut events) = attach(&mut client, circuit, 0).await;
    let v1::circuit_event::Event::Attached(attached) = next(&mut events).await else {
        panic!("Attached first");
    };
    assert_eq!(attached.state(), v1::State::Established);
    assert_eq!(next(&mut events).await, v1::circuit_event::Event::Data(b"hello".to_vec()));
}

#[tokio::test(flavor = "multi_thread")]
async fn text_refused_on_a_layer3_link_is_discarded_and_counted_and_the_link_stays() {
    let engine = neighbours_layer3_link().await;
    let mut client = registered(&engine.address).await;
    let held = text_held_on_the_link(&engine, &mut client).await;
    client
        .packet
        .refuse(v1::RefuseRequest { circuit: held.circuit, protocol: None })
        .await
        .unwrap();
    discarded_on_layer3_links(&mut client, v1::ax25::Discarded { count: 1, bytes: 5 }).await;
    assert_eq!(link_frames(quiet(&engine.wire, Duration::from_millis(300))), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn text_held_past_its_hold_on_a_layer3_link_is_discarded_and_counted_and_the_link_stays() {
    let mut engine = neighbours_layer3_link().await;
    let mut client = registered(&engine.address).await;
    let _held = text_held_on_the_link(&engine, &mut client).await;
    let (after, fire) =
        tokio::time::timeout(Duration::from_secs(5), engine.graces.recv()).await.unwrap().unwrap();
    assert_eq!(after, Duration::from_secs(5));
    let _ = fire.send(());
    discarded_on_layer3_links(&mut client, v1::ax25::Discarded { count: 1, bytes: 5 }).await;
    assert_eq!(link_frames(quiet(&engine.wire, Duration::from_millis(300))), vec![]);
}
