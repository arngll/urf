// SPDX-License-Identifier: ISC

//! The session interface exercised end to end: engines wired together
//! over in-memory ports, a gRPC client on each, and what a client
//! hears when it listens, calls, is called, is stopped or goes away,
//! over AX.25, NET/ROM, ROSE and ARNGLL, secured or not, as a DAMA
//! slave, and as a watcher of the traffic.

use super::*;
use std::collections::BTreeMap as Map;
use std::time::Duration;

/// Serve `service` on a free port, and say where.
async fn served(service: Service) -> String {
    let bound = urf::listen::bind(&urf::listen::Listen::Tcp("127.0.0.1:0".parse().unwrap()))
        .await
        .unwrap();
    let address = format!("http://{}", bound.at().unwrap());
    let server = server(service.clone());
    tokio::spawn(
        async move { urf::listen::serve(service.incoming(bound.incoming()), server).await },
    );
    address
}

use urf::types::arngll::HamAddr;
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

use packet_api::packet_client::PacketClient;

const VHF: port::Id = port::Id::num(1);

/// Kilobyte messages the engine holds on the way to the link when
/// the peer never acknowledges: the transmit window's four frames,
/// the one the link holds after the window refused it, the
/// session's request channel, and the one the pump is waiting to
/// hand over.
const ON_THE_WAY: usize = 4 + 1 + session::DOWN_CAPACITY + 1;

const WAITING_CALL: &str = "accept should return the waiting call";

fn id(call: &str) -> station::Id {
    station::Id::try_from(call).unwrap()
}

#[test]
fn a_failure_has_a_detail_only_where_its_reason_does_not_say_it() {
    use session::Closed;
    assert_eq!(failure_of(Closed::NoRoute), (FailureReason::NoRoute, ""));
    assert_eq!(failure_of(Closed::Normal), (FailureReason::Refused, ""));
    assert_eq!(failure_of(Closed::Busy), (FailureReason::Busy, ""));
    assert_eq!(
        failure_of(Closed::AlreadyLinked),
        (FailureReason::AlreadyLinked, "")
    );
    assert_eq!(
        failure_of(Closed::LinkFailure),
        (FailureReason::NoRoute, "link failed")
    );
    assert_eq!(
        failure_of(Closed::Timeout),
        (FailureReason::Timeout, "no answer")
    );
    assert_eq!(
        failure_of(Closed::EngineShutdown),
        (FailureReason::Unspecified, "engine shutting down")
    );
}

#[test]
fn a_netrom_circuit_not_placed_says_why() {
    assert_eq!(
        not_placed(router::NotPlaced::NoRoute, id("NOBODY")),
        (FailureReason::NoRoute, "no route to NOBODY".to_string())
    );
    assert_eq!(
        not_placed(router::NotPlaced::Full, id("N7LEM")),
        (
            FailureReason::EngineFull,
            "every NET/ROM circuit name is in use".to_string()
        )
    );
}

#[test]
fn a_station_crosses_the_wire_by_its_parts() {
    assert_eq!(
        packet_api::Station::from(id("NJ7P-15")),
        packet_api::Station {
            callsign: "NJ7P".into(),
            ssid: 15
        }
    );
    assert_eq!(
        packet_api::Station::from(id("NJ7P")),
        packet_api::Station {
            callsign: "NJ7P".into(),
            ssid: 0
        }
    );
    let back = station_of(
        &packet_api::Station {
            callsign: "NJ7P".into(),
            ssid: 15,
        },
        "dst",
    )
    .unwrap();
    assert_eq!(back, id("NJ7P-15"));
    let bad = station_of(
        &packet_api::Station {
            callsign: "NJ7P".into(),
            ssid: 16,
        },
        "dst",
    )
    .unwrap_err();
    assert_eq!(bad.code(), tonic::Code::InvalidArgument);
    assert_eq!(bad.message(), "dst: SSID 16 is out of range (0-15)");
}

fn test_mac(tx: crossbeam_channel::Sender<Bytes>) -> Arc<port::Mac> {
    test_mac_of("NJ7P", tx)
}

fn test_mac_of(call: &str, tx: crossbeam_channel::Sender<Bytes>) -> Arc<port::Mac> {
    Arc::new(bare_mac_of(call, tx))
}

fn bare_mac_of(call: &str, tx: crossbeam_channel::Sender<Bytes>) -> port::Mac {
    port::Mac::for_tests("vhf", id(call), tx)
        .with_hamaddrs(vec![HamAddr::try_from_callsign(call).unwrap()])
        .with_digipeat(vec![id("RELAY")], None)
}

/// A running engine: a switch with one port, its management thread,
/// and the session interface served on a port the OS chose.
struct Engine {
    switch: switch::Handle,
    wire: crossbeam_channel::Receiver<Bytes>,
    address: String,
    /// The acknowledgment timeouts its ARNGLL sends start.
    timers: Started,
}

/// Each timeout an ARNGLL send starts: its length, and the trigger
/// that ends it.
type Started = tokio::sync::mpsc::UnboundedReceiver<(Duration, tokio::sync::oneshot::Sender<()>)>;

/// A timer that hands each timeout started to the test, with its
/// length and the trigger that ends it, fired or dropped.
struct Manual(tokio::sync::mpsc::UnboundedSender<(Duration, tokio::sync::oneshot::Sender<()>)>);

impl crate::acks::Timer for Manual {
    fn elapse(
        &self,
        after: Duration,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let (trigger, fired) = tokio::sync::oneshot::channel();
            self.0.send((after, trigger)).ok();
            fired.await.ok();
        })
    }
}

/// A service whose ARNGLL sends' timeouts the test ends.
fn timed(
    switch: switch::Handle,
    router: Option<crate::router::Handle>,
    rose: Option<crate::rose::Handle>,
) -> (Service, Started) {
    let (started, timers) = tokio::sync::mpsc::unbounded_channel();
    (
        Service::with_ack_timer(switch, router, rose, Manual(started)),
        timers,
    )
}

async fn engine() -> Engine {
    engine_with_mac(test_mac).await
}

/// An engine whose one port acknowledges ARNGLL as `policy` says.
async fn arngll_engine(policy: crate::config::PortArngll) -> Engine {
    engine_with_mac(move |tx| Arc::new(bare_mac_of("NJ7P", tx).with_arngll(policy))).await
}

/// An engine whose one port, NJ7P, is secured as `security` says
/// and acknowledges ARNGLL as `policy` says.
async fn secured_engine(
    security: crate::config::ArngllSecurity,
    policy: crate::config::PortArngll,
) -> Engine {
    let security = crate::security::Port::start(security).unwrap();
    engine_with_mac(move |tx| {
        Arc::new(
            bare_mac_of("NJ7P", tx)
                .with_arngll(policy)
                .with_security(security),
        )
    })
    .await
}

async fn engine_with_mac(
    mac: impl FnOnce(crossbeam_channel::Sender<Bytes>) -> Arc<port::Mac>,
) -> Engine {
    let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
    let (wire_tx, wire) = crossbeam_channel::unbounded();
    let mut ports = Map::new();
    ports.insert(VHF, mac(wire_tx));
    let switch = switch::Handle::new(Arc::new(ports), id("NJ7P"), mgmt_tx);

    let mgmt = switch.clone();
    std::thread::spawn(move || switch::run_management(&mgmt_rx, mgmt));

    let (service, timers) = timed(switch.clone(), None, None);
    let address = served(service).await;

    Engine {
        switch,
        wire,
        address,
        timers,
    }
}

/// An engine that does ROSE as `call` at `address`, reaching the
/// given prefixes through the given neighbors on VHF.
async fn rose_engine(call: &str, address: &str, routes: Vec<(&str, &str)>) -> Engine {
    let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
    let (wire_tx, wire) = crossbeam_channel::unbounded();
    let mut ports = Map::new();
    ports.insert(VHF, test_mac_of(call, wire_tx));
    let (tap_tx, tap_rx) = crossbeam_channel::bounded(1024);
    let switch =
        switch::Handle::new(Arc::new(ports), id("NJ7P"), mgmt_tx).with_taps(switch::Taps {
            netrom: None,
            rose: Some(tap_tx),
        });
    let mgmt = switch.clone();
    std::thread::spawn(move || switch::run_management(&mgmt_rx, mgmt));
    let mut table = protocol::rose::route::Routes::default();
    for (prefix, via) in routes {
        let padded = format!("{prefix:0<10}");
        table.add(
            urf::types::rose::Address::parse_str(&padded).unwrap(),
            protocol::rose::route::Mask::new(prefix.len() as u8).unwrap(),
            protocol::netrom::routing::Via {
                id: id(via),
                port: VHF,
            },
        );
    }
    let (rose, _thread) = crate::rose::start(crate::rose::Setup {
        switch: switch.clone(),
        address: urf::types::rose::Address::parse_str(address).unwrap(),
        node: id(call),
        routes: table,
        params: protocol::rose::state::Params::default(),
        max_calls: protocol::rose::neighbor::MaxCalls::default(),
        out_of_order: crate::rose::OUT_OF_ORDER,
        random: || 0,
        coverage: vec![],
        user_port: None,
        users: crossbeam_channel::never(),
        tap: tap_rx,
    })
    .unwrap();
    let (service, timers) = timed(switch.clone(), None, Some(rose));
    let address = served(service).await;
    Engine {
        switch,
        wire,
        address,
        timers,
    }
}

/// An engine that does NET/ROM as `call`: its router broadcasts
/// NODES every second, and its wire is what it sends.
async fn netrom_engine(call: &str) -> Engine {
    netrom_engine_with(call, vec![], None).await
}

/// The same, with configured neighbors and INP3 as given.
async fn netrom_engine_with(
    call: &str,
    routes: Vec<crate::config::StaticRoute>,
    inp3: Option<crate::config::Inp3Config>,
) -> Engine {
    let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
    let (wire_tx, wire) = crossbeam_channel::unbounded();
    let mut ports = Map::new();
    ports.insert(VHF, test_mac_of(call, wire_tx));
    let (tap_tx, tap_rx) = crossbeam_channel::bounded(1024);
    let switch =
        switch::Handle::new(Arc::new(ports), id("NJ7P"), mgmt_tx).with_taps(switch::Taps {
            netrom: Some(tap_tx),
            rose: None,
        });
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
    let (router, _thread) = crate::router::start(crate::router::Setup {
        switch: switch.clone(),
        node: id(call),
        alias: urf::types::netrom::Alias::BLANK,
        config: crate::config::NetromConfig {
            callsign: None,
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
            routes,
            inp3,
        },
        ports: [(VHF, crate::config::PortNetrom::default())]
            .into_iter()
            .collect(),
        tap: tap_rx,
    })
    .unwrap();

    let (service, timers) = timed(switch.clone(), Some(router), None);
    let address = served(service).await;

    Engine {
        switch,
        wire,
        address,
        timers,
    }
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
    wire: crossbeam_channel::Receiver<Bytes>,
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

async fn client(engine: &Engine) -> PacketClient<tonic::transport::Channel> {
    // The server is coming up on another task; give it a moment.
    for _ in 0..50 {
        if let Ok(channel) = tonic::transport::Endpoint::from_shared(engine.address.clone())
            .unwrap()
            .connect()
            .await
        {
            return PacketClient::new(channel);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("session server never came up");
}

fn netrom_listen(call: &str, advertise: Vec<packet_api::Advertisement>) -> ListenRequest {
    ListenRequest {
        listen: Some(packet_api::listen_request::Listen::Netrom(
            packet_api::NetromListen {
                station: Some(packet_api::Station::from(id(call))),
                advertise,
            },
        )),
        backlog: None,
    }
}

fn advertised(alias: &str, quality: u32) -> packet_api::Advertisement {
    packet_api::Advertisement {
        alias: Some(packet_api::Alias {
            alias: alias.into(),
        }),
        quality,
    }
}

fn rose_listen() -> ListenRequest {
    ListenRequest {
        listen: Some(packet_api::listen_request::Listen::Rose(
            packet_api::RoseListen { address: None },
        )),
        backlog: None,
    }
}

fn ax25_listen(call: &str) -> ListenRequest {
    ListenRequest {
        listen: Some(packet_api::listen_request::Listen::Ax25(
            packet_api::Ax25Listen {
                station: Some(packet_api::Station {
                    callsign: call.into(),
                    ssid: 0,
                }),
                ports: vec![],
            },
        )),
        backlog: None,
    }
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

/// Read the caller's first text off an accepted circuit.
async fn read_hello(circuit: &mut tonic::Streaming<packet_api::FromEngine>) {
    let hello = arriving(circuit, "the caller's text should arrive", "data").await;
    assert_eq!(
        hello.message,
        Some(packet_api::from_engine::Message::Data(b"hello".to_vec()))
    );
}

fn sabm() -> Bytes {
    protocol::ax25::Frame::command_u(id("NJ7P"), id("N7LEM"), UnnumberedKind::Sabm, Poll::Poll)
        .encode()
}

async fn listening(
    client: &mut PacketClient<tonic::transport::Channel>,
    request: ListenRequest,
) -> u64 {
    client.listen(request).await.unwrap().into_inner().listener
}

async fn accepting(
    client: &mut PacketClient<tonic::transport::Channel>,
    listener: u64,
    capacity: usize,
    expect: &str,
) -> (
    tokio::sync::mpsc::Sender<Inbound>,
    tonic::Streaming<packet_api::FromEngine>,
) {
    let (to_engine, from_client) = tokio::sync::mpsc::channel(capacity);
    to_engine.send(take(listener)).await.unwrap();
    let circuit = tokio::time::timeout(
        Duration::from_secs(5),
        client.accept(tokio_stream::wrappers::ReceiverStream::new(from_client)),
    )
    .await
    .expect(expect)
    .unwrap()
    .into_inner();
    (to_engine, circuit)
}

async fn established(
    circuit: &mut tonic::Streaming<packet_api::FromEngine>,
) -> packet_api::Established {
    let first = arriving(circuit, "Established should arrive", "Established").await;
    let Some(packet_api::from_engine::Message::Established(established)) = first.message else {
        panic!("expected Established, got {:?}", first.message);
    };
    established
}

fn unnumbered(kind: UnnumberedKind) -> impl Fn(&protocol::ax25::Frame) -> bool {
    move |f| matches!(f.control(), ControlField::U { kind: sent, .. } if sent == kind)
}

fn information(f: &protocol::ax25::Frame) -> bool {
    matches!(f.control(), ControlField::I { .. })
}

async fn dialing(
    client: &mut PacketClient<tonic::transport::Channel>,
    endpoint: packet_api::endpoint::Endpoint,
    capacity: usize,
) -> (
    tokio::sync::mpsc::Sender<packet_api::Outbound>,
    tonic::Streaming<packet_api::FromEngine>,
) {
    let (to_engine, from_client) = tokio::sync::mpsc::channel(capacity);
    to_engine
        .send(packet_api::Outbound {
            message: Some(packet_api::outbound::Message::Endpoint(
                packet_api::Endpoint {
                    endpoint: Some(endpoint),
                },
            )),
        })
        .await
        .unwrap();
    let circuit = client
        .dial(tokio_stream::wrappers::ReceiverStream::new(from_client))
        .await
        .unwrap()
        .into_inner();
    (to_engine, circuit)
}

fn netrom_endpoint(dst: &str, user: &str) -> packet_api::endpoint::Endpoint {
    packet_api::endpoint::Endpoint::Netrom(packet_api::NetromEndpoint {
        dst: Some(packet_api::Station::from(id(dst))),
        user: Some(packet_api::Station::from(id(user))),
    })
}

fn traced() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
}

async fn taking(
    client: &mut PacketClient<tonic::transport::Channel>,
    listener: u64,
) -> (
    tokio::sync::mpsc::Sender<Inbound>,
    tonic::Streaming<packet_api::FromEngine>,
) {
    let (to_engine, from_client) = tokio::sync::mpsc::channel(4);
    to_engine.send(take(listener)).await.unwrap();
    let taken = client
        .accept(tokio_stream::wrappers::ReceiverStream::new(from_client))
        .await
        .unwrap()
        .into_inner();
    (to_engine, taken)
}

async fn established_on(
    circuit: &mut tonic::Streaming<packet_api::FromEngine>,
    arrives: &str,
    side: &str,
) -> packet_api::Established {
    let first = arriving_within(circuit, Duration::from_secs(20), arrives, "Established").await;
    let Some(packet_api::from_engine::Message::Established(e)) = first.message else {
        panic!("expected Established on {side}, got {:?}", first.message);
    };
    e
}

async fn data_both_ways(
    to_b: &tokio::sync::mpsc::Sender<packet_api::Outbound>,
    taken: &mut tonic::Streaming<packet_api::FromEngine>,
    to_a: &tokio::sync::mpsc::Sender<Inbound>,
    placed: &mut tonic::Streaming<packet_api::FromEngine>,
) {
    to_b.send(packet_api::Outbound {
        message: Some(packet_api::outbound::Message::Data(
            b"hello from B\r".to_vec(),
        )),
    })
    .await
    .unwrap();
    let within = Duration::from_secs(20);
    let heard = arriving_within(taken, within, "data should arrive on A", "Data").await;
    assert_eq!(
        heard.message,
        Some(packet_api::from_engine::Message::Data(
            b"hello from B\r".to_vec()
        ))
    );
    to_a.send(data_in(b"hi from A\r".to_vec())).await.unwrap();
    let heard = arriving_within(placed, within, "data should arrive on B", "Data").await;
    assert_eq!(
        heard.message,
        Some(packet_api::from_engine::Message::Data(
            b"hi from A\r".to_vec()
        ))
    );
}

async fn learned(
    client: &mut PacketClient<tonic::transport::Channel>,
    what: &str,
    wanted: impl Fn(&packet_api::Destination) -> bool,
) -> packet_api::Destination {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let routes = client.routes(RoutesRequest {}).await.unwrap().into_inner();
        if let Some(d) = routes.destinations.iter().find(|d| wanted(d)) {
            return d.clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "B never learned {what}: {routes:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn take(listener: u64) -> Inbound {
    Inbound {
        message: Some(packet_api::inbound::Message::Take(packet_api::Take {
            listener,
            paclen: None,
            report_outstanding: false,
        })),
    }
}

fn data_in(data: Vec<u8>) -> Inbound {
    Inbound {
        message: Some(packet_api::inbound::Message::Data(data)),
    }
}

async fn arriving<T>(stream: &mut tonic::Streaming<T>, arrives: &str, what: &str) -> T {
    arriving_within(stream, Duration::from_secs(5), arrives, what).await
}

async fn arriving_within<T>(
    stream: &mut tonic::Streaming<T>,
    within: Duration,
    arrives: &str,
    what: &str,
) -> T {
    tokio::time::timeout(within, stream.message())
        .await
        .expect(arrives)
        .unwrap()
        .expect(what)
}

/// Wait for a frame of the given control shape, discarding others.
fn wait_for(
    wire: &crossbeam_channel::Receiver<Bytes>,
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

#[tokio::test(flavor = "multi_thread")]
async fn a_listener_is_registered_and_can_be_closed() {
    let engine = engine().await;
    let mut client = client(&engine).await;

    let reply = client
        .listen(ax25_listen("NJ7P"))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(engine.switch.listeners().len(), 1);

    let status = client.status(StatusRequest {}).await.unwrap().into_inner();
    assert_eq!(status.listeners.len(), 1);
    assert_eq!(status.listeners[0].listener, reply.listener);

    client
        .hangup(CloseRequest {
            listener: reply.listener,
        })
        .await
        .unwrap();
    assert_eq!(engine.switch.listeners().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_to_a_registered_callsign_is_accepted_and_moves_data() {
    let engine = engine().await;
    let mut client = client(&engine).await;

    let listener = listening(&mut client, ax25_listen("NJ7P")).await;

    // A station calls us.  Accept does not return until there is a
    // call to return, so the call has to be placed first; it waits
    // in the listener's backlog until someone takes it.
    engine.switch.route_frame(VHF, &sabm());

    let ua = wait_for(&engine.wire, unnumbered(UnnumberedKind::Ua));
    assert_eq!(ua.dst_id(), &id("N7LEM"), "the UA answers the caller");
    engine
        .switch
        .route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod8));

    let (to_engine, mut circuit) = accepting(&mut client, listener, 4, WAITING_CALL).await;

    // The accept yields the circuit and who is on it.
    let established = established(&mut circuit).await;
    assert_eq!(
        established.remote,
        Some(wire_address(Address::Station(id("N7LEM")))),
        "the caller"
    );
    assert_eq!(
        established.local,
        Some(wire_address(Address::Station(id("NJ7P")))),
        "what they called"
    );
    assert_eq!(established.port.as_deref(), Some("vhf"));
    assert_eq!(
        established.user, None,
        "an AX.25 link's remote is the operator"
    );

    // The application answers, and it reaches the wire.
    to_engine.send(data_in(b"HELLO OM".to_vec())).await.unwrap();
    let i = wait_for(&engine.wire, information);
    assert_eq!(i.info().as_ref(), b"HELLO OM");

    // The caller's first text is what made the session, and is
    // read first; then the caller answers, and it reaches the
    // application.
    read_hello(&mut circuit).await;
    engine
        .switch
        .route_frame(VHF, &caller_i_frame(1, Pid::NoLayer3, b"HI THERE"));

    let next = arriving(&mut circuit, "the data should arrive", "data").await;
    assert_eq!(
        next.message,
        Some(packet_api::from_engine::Message::Data(b"HI THERE".to_vec()))
    );
}

/// A circuit accepted from N7LEM, with both of the client's ends:
/// the `Inbound` sender it writes to and the stream it reads from.
async fn accepted_circuit(
    engine: &Engine,
    client: &mut PacketClient<tonic::transport::Channel>,
) -> (
    tokio::sync::mpsc::Sender<Inbound>,
    tonic::Streaming<packet_api::FromEngine>,
) {
    let listener = listening(client, ax25_listen("NJ7P")).await;
    engine.switch.route_frame(VHF, &sabm());
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Ua));
    engine
        .switch
        .route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod8));

    let (to_engine, mut circuit) = accepting(client, listener, 1, WAITING_CALL).await;
    established(&mut circuit).await;
    read_hello(&mut circuit).await;
    (to_engine, circuit)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_the_peer_starts_over_is_a_reset_on_the_circuit() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let (_to_engine, mut circuit) = accepted_circuit(&engine, &mut client).await;

    // The caller sends SABM again: the link starts over and stays
    // up, and the circuit says so.
    engine.switch.route_frame(VHF, &sabm());
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Ua));
    let reset = arriving(&mut circuit, "the reset should arrive", "reset").await;
    assert_eq!(
        reset.message,
        Some(packet_api::from_engine::Message::Reset(packet_api::Reset {
            reason: packet_api::ResetReason::Remote as i32,
            detail: String::new(),
        }))
    );

    // The new link's first frame is sequence zero again, and it
    // reaches the client on the same circuit.
    engine
        .switch
        .route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod8));
    read_hello(&mut circuit).await;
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

#[tokio::test(flavor = "multi_thread")]
async fn what_the_link_cannot_read_is_a_loss_on_the_circuit() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let (_to_engine, mut circuit) = accepted_circuit(&engine, &mut client).await;

    // A continuation segment with no first: the unit is lost, the
    // link stays up, and the circuit says so.
    engine.switch.route_frame(
        VHF,
        &caller_i_frame(1, Pid::SegmentationFragment, &[0x00, b'z']),
    );
    let lost = arriving(&mut circuit, "the loss should arrive", "loss").await;
    assert_eq!(
        lost.message,
        Some(packet_api::from_engine::Message::Loss(packet_api::Loss {
            reason: packet_api::LossReason::Reassembly as i32,
            detail: String::new(),
        }))
    );

    engine
        .switch
        .route_frame(VHF, &caller_i_frame(2, Pid::NoLayer3, b"hello"));
    read_hello(&mut circuit).await;
}

/// The caller's RR on the mod-8 link, acknowledging up to `nr`.
fn caller_rr(nr: u8) -> Bytes {
    protocol::ax25::Frame::response_s(
        id("NJ7P"),
        id("N7LEM"),
        SupervisoryKind::Rr,
        Seq::new(nr, Modulus::Mod8).unwrap(),
        Final::NotFinal,
    )
    .encode()
}

/// Every frame the engine sends for `during`, in order.
fn sent_during(wire: &crossbeam_channel::Receiver<Bytes>, during: Duration) -> Vec<ControlField> {
    let deadline = std::time::Instant::now() + during;
    let mut sent = Vec::new();
    while let Ok(raw) = wire.recv_deadline(deadline) {
        let frame = protocol::ax25::Frame::parse(&raw).expect("valid AX.25");
        sent.push(frame.control());
    }
    sent
}

/// A client that hangs up and at once lets go of its circuit, as urf
/// does, keeps its goodbye: what it wrote reaches the peer before the
/// DISC (ukza-831.99).
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_lets_go_of_its_circuit_after_hanging_up_keeps_its_goodbye() {
    let engine = engine().await;
    let (h2, _driver, circuit, mut stream) = raw_circuit_owing_73(&engine).await;
    stream
        .send_data(
            grpc_frame(&Inbound {
                message: Some(packet_api::inbound::Message::Disconnect(
                    packet_api::Disconnect {},
                )),
            }),
            true,
        )
        .unwrap();
    // What the engine answers next, it answers having read the
    // Disconnect; then the client lets go, and h2 resets the circuit.
    let (_h2, _status): (_, StatusReply) =
        raw_unary(h2, &engine, "Status", &StatusRequest {}).await;
    drop((circuit, stream));
    let mut watcher = client(&engine).await;
    status_when(&mut watcher, |status| status.circuits.is_empty()).await;
    goodbye_waits_for_the_peer(&engine);
}

/// The goodbye on a circuit owing "73": nothing goes out while the
/// peer has not acknowledged it, though the peer speaks and wakes the
/// link, and the DISC follows its acknowledgment.
fn goodbye_waits_for_the_peer(engine: &Engine) {
    engine.switch.route_frame(VHF, &caller_rr(0));
    assert_eq!(
        sent_during(&engine.wire, Duration::from_millis(300)),
        vec![]
    );
    engine.switch.route_frame(VHF, &caller_rr(1));
    assert_eq!(
        sent_during(&engine.wire, Duration::from_millis(300)),
        vec![ControlField::U {
            kind: UnnumberedKind::Disc,
            poll_final: PollFinal::Poll(Poll::Poll),
        }]
    );
}

/// A client that ends its request stream without a Disconnect, and
/// reads on, has hung up as surely as one that sends it: its goodbye
/// waits for the peer too.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_ends_its_request_stream_after_writing_keeps_its_goodbye() {
    let engine = engine().await;
    let (h2, _driver, _circuit, mut stream) = raw_circuit_owing_73(&engine).await;
    stream.send_data(Bytes::new(), true).unwrap();
    let (_h2, _status): (_, StatusReply) =
        raw_unary(h2, &engine, "Status", &StatusRequest {}).await;
    goodbye_waits_for_the_peer(&engine);
}

/// `message` as gRPC frames it: not compressed, its length, then it.
fn grpc_frame(message: &impl prost::Message) -> Bytes {
    let body = message.encode_to_vec();
    let mut framed = vec![0];
    framed.extend_from_slice(&u32::try_from(body.len()).unwrap().to_be_bytes());
    framed.extend(body);
    Bytes::from(framed)
}

/// A connection to `engine` that is plain HTTP/2, so that a test can
/// reset a stream or break the connection as no gRPC client would,
/// with the task that drives it.
async fn raw_connection(
    engine: &Engine,
) -> (
    h2::client::SendRequest<Bytes>,
    tokio::task::JoinHandle<Result<(), h2::Error>>,
) {
    let tcp = tokio::net::TcpStream::connect(engine.address.trim_start_matches("http://"))
        .await
        .unwrap();
    let (h2, connection) = h2::client::handshake(tcp).await.unwrap();
    (h2, tokio::spawn(connection))
}

/// A unary call to `rpc` over a raw connection, and its answer.  The
/// engine has read everything sent on the connection before it.
async fn raw_unary<M: prost::Message + Default>(
    h2: h2::client::SendRequest<Bytes>,
    engine: &Engine,
    rpc: &str,
    request: &impl prost::Message,
) -> (h2::client::SendRequest<Bytes>, M) {
    let mut h2 = h2.ready().await.unwrap();
    let call = tonic::codegen::http::Request::builder()
        .method("POST")
        .uri(method(engine, rpc))
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .body(())
        .unwrap();
    let (answer, mut body) = h2.send_request(call, false).unwrap();
    body.send_data(grpc_frame(request), true).unwrap();
    let mut reply = answer.await.unwrap().into_body();
    let mut read = Vec::new();
    while let Some(chunk) = reply.data().await {
        let chunk = chunk.unwrap();
        let _ = reply.flow_control().release_capacity(chunk.len());
        read.extend_from_slice(&chunk);
    }
    (h2, M::decode(&read[5..]).unwrap())
}

/// A circuit accepted from N7LEM over a raw connection, on which the
/// client has written "73", which the peer has not acknowledged: the
/// connection, the task that drives it, the stream the engine answers
/// on, which the caller keeps so that h2 has no reason to give the
/// circuit up, and the stream the client writes on.
async fn raw_circuit_owing_73(
    engine: &Engine,
) -> (
    h2::client::SendRequest<Bytes>,
    tokio::task::JoinHandle<Result<(), h2::Error>>,
    h2::RecvStream,
    h2::SendStream<Bytes>,
) {
    let (h2, driver) = raw_connection(engine).await;
    let (h2, reply): (_, packet_api::ListenReply) =
        raw_unary(h2, engine, "Listen", &ax25_listen("NJ7P")).await;
    let listener = reply.listener;

    engine.switch.route_frame(VHF, &sabm());
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Ua));
    engine
        .switch
        .route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod8));
    let (h2, response, mut stream) = raw_stream(h2, engine).await;
    let inbound = |message| {
        grpc_frame(&Inbound {
            message: Some(message),
        })
    };
    stream
        .send_data(
            inbound(packet_api::inbound::Message::Take(packet_api::Take {
                listener,
                paclen: None,
                report_outstanding: false,
            })),
            false,
        )
        .unwrap();
    // The engine answers once the call is taken, and only then takes
    // data.
    let circuit = response.await.unwrap().into_body();
    stream
        .send_data(
            inbound(packet_api::inbound::Message::Data(b"73".to_vec())),
            false,
        )
        .unwrap();
    let i = wait_for(&engine.wire, information);
    assert_eq!(i.info().as_ref(), b"73");
    (h2, driver, circuit, stream)
}

/// Wait for the engine's DISC, whatever comes before it.
fn wait_for_disc(wire: &crossbeam_channel::Receiver<Bytes>) {
    wait_for(wire, |f| {
        matches!(
            f.control(),
            ControlField::U {
                kind: UnnumberedKind::Disc,
                ..
            }
        )
    });
}

/// A client that resets its circuit without a Disconnect is read as
/// one that ended its request stream, since hyper reads a reset as
/// the end of the body: its goodbye waits for the peer as any goodbye
/// does, bounded by T1 and N2, and the circuit leaves the table.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_resets_its_circuit_is_read_as_one_that_hung_up() {
    let engine = engine().await;
    let (_h2, _driver, _circuit, mut stream) = raw_circuit_owing_73(&engine).await;
    stream.send_reset(h2::Reason::CANCEL);
    let mut watcher = client(&engine).await;
    status_when(&mut watcher, |status| status.circuits.is_empty()).await;
    goodbye_waits_for_the_peer(&engine);
}

/// A client whose connection breaks has gone without a word: the link
/// comes down at once, owed or not, and the circuit's pump goes with
/// it, since it is the pump's letting go that the link hears.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_whose_connection_breaks_takes_its_links_down_at_once() {
    let engine = engine().await;
    let (h2, driver, circuit, stream) = raw_circuit_owing_73(&engine).await;
    driver.abort();
    drop((h2, circuit, stream));
    wait_for_disc(&engine.wire);
    let mut watcher = client(&engine).await;
    status_when(&mut watcher, |status| status.circuits.is_empty()).await;
}

/// The pump reads a client's requests only as the link takes them.
///
/// With the link taking nothing, it reads enough to fill the
/// session's channel and one more, which it waits to hand over; for
/// each request the link takes, it reads exactly one more.
#[tokio::test(flavor = "multi_thread")]
async fn the_pump_reads_one_request_past_a_full_link() {
    use std::sync::atomic::AtomicUsize;

    let (link, session) = session::attach();
    let (_reader, writer) = session.split();
    let read = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&read);
    let requests = tokio_stream::iter((0u8..).map(move |n| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(FromClient::Data(Bytes::from(vec![n])))
    }));
    let _pump = pump_into_link(requests, writer);

    let full = async |read: &AtomicUsize, count: usize| {
        tokio::time::timeout(Duration::from_secs(5), async {
            while read.load(Ordering::SeqCst) < count || !link.requests().is_full() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the pump should fill the channel");
        read.load(Ordering::SeqCst)
    };
    assert_eq!(
        full(&read, session::DOWN_CAPACITY + 1).await,
        session::DOWN_CAPACITY + 1
    );

    assert_eq!(
        link.requests().recv_timeout(Duration::from_secs(5)),
        Ok(session::Request::Data {
            pid: Pid::NoLayer3,
            data: Bytes::from_static(&[0]),
            paclen: None,
        })
    );
    assert_eq!(
        full(&read, session::DOWN_CAPACITY + 2).await,
        session::DOWN_CAPACITY + 2
    );
}

/// A client that writes faster than the link can send is made to
/// wait, and everything it wrote is sent once the peer acknowledges.
///
/// The client writes `FLOOD` messages of a kilobyte each.  That is
/// more than everything between it and the link can hold together,
/// counted in messages (`HELD`):
///
/// - the channel the test writes into: 1;
/// - h2's send buffer on the client, which hyper hands one chunk
///   from tonic's encoder whenever the stream has a byte of window
///   left: at most 32, since tonic closes a chunk at 32 KiB;
/// - the stream window the engine offers, [`WINDOW`]: 16;
/// - the window the engine gives back for what it reads: the
///   [`ON_THE_WAY`] messages it holds toward the link, and the rest
///   of the data frame the last of them came in, at most 16 KiB.
///
/// So the client cannot have finished writing when the link has sent
/// its window and stopped, however its tasks and the engine's are
/// scheduled.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_outruns_the_link_is_stopped_within_the_window() {
    const HELD: usize = 1 + 32 + WINDOW as usize / 1024 + ON_THE_WAY + 16;
    const FLOOD: u8 = 128;
    const _: () = assert!(HELD < FLOOD as usize);

    let engine = engine().await;
    let mut client = client(&engine).await;
    let (to_engine, mut circuit) = accepted_circuit(&engine, &mut client).await;
    let written: Vec<u8> = (0..FLOOD)
        .flat_map(|n| [n; 1024])
        .chain(*b"the last word")
        .collect();

    let flood = tokio::spawn(async move {
        for n in 0..FLOOD {
            to_engine
                .send(data_in(vec![n; 1024]))
                .await
                .expect("the circuit is still open");
        }
        to_engine
    });

    // The peer never acknowledges, so the link sends its window of
    // four frames and stops.
    let mut sent = window_sent(&engine);
    assert!(!flood.is_finished(), "the client was never stopped");

    // It is backpressure, not a hang: the client writes again once
    // the peer acknowledges, and every byte it wrote is sent.
    let peer = acknowledging_peer(
        &engine,
        Seq::new(4, Modulus::Mod8).unwrap(),
        written.len() - sent.len(),
    );
    let to_engine = tokio::time::timeout(Duration::from_secs(5), flood)
        .await
        .expect("the client resumed")
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        to_engine.send(data_in(b"the last word".to_vec())),
    )
    .await
    .expect("the client resumed")
    .expect("the circuit is still open");
    sent.extend(peer.join().unwrap());
    assert_eq!(sent, written);

    // The peer hangs up, and the client hears that the circuit is
    // closed.
    peer_hangs_up(&engine, &mut circuit).await;
}

async fn peer_hangs_up(engine: &Engine, circuit: &mut tonic::Streaming<packet_api::FromEngine>) {
    let disc =
        protocol::ax25::Frame::command_u(id("NJ7P"), id("N7LEM"), UnnumberedKind::Disc, Poll::Poll);
    engine.switch.route_frame(VHF, &disc.encode());
    let closed = match tokio::time::timeout(Duration::from_secs(5), circuit.message())
        .await
        .expect("Close should arrive")
        .unwrap()
    {
        Some(packet_api::FromEngine {
            message: Some(packet_api::from_engine::Message::Close(closed)),
        }) => closed,
        Some(other) => panic!("expected Close, got {:?}", other.message),
        None => panic!("the stream ended without Close"),
    };
    assert_eq!(closed.reason, packet_api::CloseReason::Normal as i32);
}

/// A peer that takes the I-frames it hears in sequence from `next`,
/// acknowledging each, until it has taken `want` bytes: what it
/// took, in order.  It acknowledges everything before `next` first.
fn window_sent(engine: &Engine) -> Vec<u8> {
    let mut sent = Vec::new();
    for n in 0..4 {
        let ns = Seq::new(n, Modulus::Mod8).unwrap();
        let frame = wait_for(
            &engine.wire,
            |f| matches!(f.control(), ControlField::I { ns: got, .. } if got == ns),
        );
        sent.extend_from_slice(frame.info());
    }
    sent
}

fn acknowledging_peer(
    engine: &Engine,
    mut next: Seq,
    want: usize,
) -> std::thread::JoinHandle<Vec<u8>> {
    let wire = engine.wire.clone();
    let switch = engine.switch.clone();
    std::thread::spawn(move || {
        let acknowledge = |nr| {
            let rr = protocol::ax25::Frame::response_s(
                id("NJ7P"),
                id("N7LEM"),
                SupervisoryKind::Rr,
                nr,
                Final::NotFinal,
            );
            switch.route_frame(VHF, &rr.encode());
        };
        acknowledge(next);
        let mut taken = Vec::with_capacity(want);
        while taken.len() < want {
            let raw = wire
                .recv_timeout(Duration::from_secs(5))
                .expect("the link stopped sending");
            let frame = protocol::ax25::Frame::parse(&raw).expect("valid AX.25");
            if let ControlField::I { ns, .. } = frame.control() {
                if ns == next {
                    taken.extend_from_slice(frame.info());
                    next = next.next();
                }
                acknowledge(next);
            }
        }
        taken
    })
}

/// An Accept stream on the engine's connection, as h2 sees it.
///
/// The response future is returned with the stream: the caller
/// keeps it, so that h2 has no reason to give the stream up.
/// The path a raw HTTP/2 request takes to `rpc` on `engine`.
fn method(engine: &Engine, rpc: &str) -> String {
    format!(
        "{}/{}/{rpc}",
        engine.address,
        packet_api::packet_server::SERVICE_NAME
    )
}

async fn raw_stream(
    h2: h2::client::SendRequest<Bytes>,
    engine: &Engine,
) -> (
    h2::client::SendRequest<Bytes>,
    h2::client::ResponseFuture,
    h2::SendStream<Bytes>,
) {
    let mut h2 = h2.ready().await.unwrap();
    let request = tonic::codegen::http::Request::builder()
        .method("POST")
        .uri(method(engine, "Accept"))
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .body(())
        .unwrap();
    let (response, stream) = h2.send_request(request, false).unwrap();
    (h2, response, stream)
}

#[tokio::test(flavor = "multi_thread")]
async fn each_circuit_is_offered_a_window_of_the_engines_size() {
    let engine = engine().await;
    let tcp = tokio::net::TcpStream::connect(engine.address.trim_start_matches("http://"))
        .await
        .unwrap();
    let (h2, connection) = h2::client::handshake(tcp).await.unwrap();
    tokio::spawn(connection);
    let mut h2 = h2.ready().await.unwrap();

    // The server's settings arrive before it answers anything, so
    // once one request has been answered they are in force.
    let ports = tonic::codegen::http::Request::builder()
        .method("POST")
        .uri(method(&engine, "Ports"))
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .body(())
        .unwrap();
    let (response, mut body) = h2.send_request(ports, false).unwrap();
    body.send_data(Bytes::from_static(&[0, 0, 0, 0, 0]), true)
        .unwrap();
    let answered = tokio::time::timeout(Duration::from_secs(5), response)
        .await
        .expect("the engine should answer")
        .unwrap();
    assert_eq!(answered.status(), 200);
    assert_eq!(
        answered.headers().get("grpc-status"),
        None,
        "a call answered with a status at once is an error"
    );

    // Two circuits, each with a window of its own: the window is
    // per stream, and the connection holds more than one of them.
    let (h2, _first_answer, mut first) = raw_stream(h2, &engine).await;
    let (_h2, _second_answer, mut second) = raw_stream(h2, &engine).await;
    for stream in [&mut first, &mut second] {
        stream.reserve_capacity(1 << 20);
        tokio::time::timeout(
            Duration::from_secs(5),
            std::future::poll_fn(|cx| stream.poll_capacity(cx)),
        )
        .await
        .expect("capacity should be assigned")
        .expect("the stream is open")
        .unwrap_or_else(|e| panic!("the stream is open: {e:?}"));
        assert_eq!(stream.capacity(), WINDOW as usize);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_v22_caller_is_answered_and_its_frames_reach_the_application() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let listener = listening(&mut client, ax25_listen("NJ7P")).await;

    // The caller asks for v2.2, which this engine speaks.
    let sabme = protocol::ax25::Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        UnnumberedKind::Sabme,
        Poll::Poll,
    );
    engine.switch.route_frame(VHF, &sabme.encode());
    let answer = wait_for(&engine.wire, |f| {
        matches!(f.control(), ControlField::U { .. })
    });
    assert_eq!(
        answer.control(),
        ControlField::U {
            kind: UnnumberedKind::Ua,
            poll_final: urf_protocol::ax25::PollFinal::Final(urf_protocol::ax25::Final::Final),
        },
        "a SABME is answered UA, not refused"
    );

    // The caller's first I-frame has a two-byte control field.  It
    // must be read as such: the link knows its modulus.  It is
    // also what makes the session, so it comes before the accept.
    let i = protocol::ax25::Frame::command_i(
        id("NJ7P"),
        id("N7LEM"),
        Seq::zero(Modulus::Mod128),
        Seq::zero(Modulus::Mod128),
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::from_static(b"HI THERE"),
    );
    engine.switch.route_frame(VHF, &i.encode());

    let (_to_engine, mut circuit) = accepting(&mut client, listener, 4, WAITING_CALL).await;
    established(&mut circuit).await;

    let next = arriving(&mut circuit, "the data should arrive", "data").await;
    assert_eq!(
        next.message,
        Some(packet_api::from_engine::Message::Data(b"HI THERE".to_vec()))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_goes_away_takes_its_listeners_with_it() {
    let engine = engine().await;
    let mut leaving = client(&engine).await;
    let mut staying = client(&engine).await;

    leaving.listen(ax25_listen("NJ7P")).await.unwrap();
    let status = staying.status(StatusRequest {}).await.unwrap().into_inner();
    assert_eq!(
        status.listeners.len(),
        1,
        "the listener is there while its client is"
    );
    assert_eq!(engine.switch.listeners().len(), 1);

    // The connection to the client that listened is lost.  Nobody
    // is left to accept on its listener, so a caller must not be
    // answered on its behalf: the listener goes, from both tables.
    drop(leaving);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let status = staying.status(StatusRequest {}).await.unwrap().into_inner();
        if status.listeners.is_empty() && engine.switch.listeners().len() == 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the listener outlived its connection: {} in the engine, {} in the switch",
            status.listeners.len(),
            engine.switch.listeners().len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listener_is_its_own_connections_and_no_other() {
    let engine = engine().await;
    let mut owner = client(&engine).await;
    let mut other = client(&engine).await;

    let listener = listening(&mut owner, ax25_listen("NJ7P")).await;

    // Another connection cannot close it or accept on it: to that
    // connection there is no such listener.
    let closed = other
        .hangup(CloseRequest { listener })
        .await
        .expect_err("another connection's listener is not ours to close");
    assert_eq!(closed.code(), tonic::Code::NotFound);

    let (to_engine, from_client) = tokio::sync::mpsc::channel(1);
    to_engine.send(take(listener)).await.unwrap();
    let mut accepted = other
        .accept(tokio_stream::wrappers::ReceiverStream::new(from_client))
        .await
        .unwrap()
        .into_inner();
    let first = arriving(
        &mut accepted,
        "another connection's listener is not ours to accept on",
        "Failed",
    )
    .await;
    let Some(packet_api::from_engine::Message::Failed(failed)) = first.message else {
        panic!("expected Failed, got {:?}", first.message);
    };
    assert_eq!(failed.reason, FailureReason::NoSuchListener as i32);

    // Its owner still has it.
    owner
        .hangup(CloseRequest { listener })
        .await
        .expect("the owner closes its own listener");
}

async fn connect_ax25(
    client: &mut PacketClient<tonic::transport::Channel>,
    dst: &str,
    src: &str,
    port: Option<String>,
) -> (
    tokio::sync::mpsc::Sender<packet_api::Outbound>,
    tonic::Streaming<packet_api::FromEngine>,
) {
    let (to_engine, from_client) = tokio::sync::mpsc::channel(1);
    to_engine
        .send(packet_api::Outbound {
            message: Some(packet_api::outbound::Message::Endpoint(
                packet_api::Endpoint {
                    endpoint: Some(packet_api::endpoint::Endpoint::Ax25(
                        packet_api::Ax25Endpoint {
                            dst: Some(packet_api::Station::from(id(dst))),
                            src: Some(packet_api::Station::from(id(src))),
                            via: vec![],
                            port,
                            paclen: None,
                            report_outstanding: false,
                        },
                    )),
                },
            )),
        })
        .await
        .unwrap();
    let circuit = tokio::time::timeout(
        Duration::from_secs(5),
        client.dial(tokio_stream::wrappers::ReceiverStream::new(from_client)),
    )
    .await
    .expect("connect should answer")
    .unwrap()
    .into_inner();
    (to_engine, circuit)
}

fn information_sent(wire: &crossbeam_channel::Receiver<Bytes>, count: usize) -> Vec<Vec<u8>> {
    (0..count)
        .map(|_| wait_for(wire, information).info().to_vec())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_accepted_circuit_has_its_i_frames_cut_to_the_paclen_its_take_names() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let listener = listening(&mut client, ax25_listen("NJ7P")).await;
    engine.switch.route_frame(VHF, &sabm());
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Ua));
    engine
        .switch
        .route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod8));

    let (to_engine, from_client) = tokio::sync::mpsc::channel(4);
    to_engine
        .send(Inbound {
            message: Some(packet_api::inbound::Message::Take(packet_api::Take {
                listener,
                paclen: Some(4),
                report_outstanding: false,
            })),
        })
        .await
        .unwrap();
    let mut circuit = client
        .accept(tokio_stream::wrappers::ReceiverStream::new(from_client))
        .await
        .unwrap()
        .into_inner();
    established(&mut circuit).await;
    read_hello(&mut circuit).await;

    to_engine
        .send(data_in(b"0123456789".to_vec()))
        .await
        .unwrap();
    assert_eq!(
        information_sent(&engine.wire, 3),
        [b"0123".to_vec(), b"4567".to_vec(), b"89".to_vec()]
    );
}

async fn accepting_with(
    client: &mut PacketClient<tonic::transport::Channel>,
    take: packet_api::Take,
) -> (
    tokio::sync::mpsc::Sender<Inbound>,
    tonic::Streaming<packet_api::FromEngine>,
) {
    let (to_engine, from_client) = tokio::sync::mpsc::channel(4);
    to_engine
        .send(Inbound {
            message: Some(packet_api::inbound::Message::Take(take)),
        })
        .await
        .unwrap();
    let circuit = client
        .accept(tokio_stream::wrappers::ReceiverStream::new(from_client))
        .await
        .unwrap()
        .into_inner();
    (to_engine, circuit)
}

fn mod128_information(wire: &crossbeam_channel::Receiver<Bytes>) -> (Option<Pid>, Vec<u8>) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "the I frame never came"
        );
        let Ok(raw) = wire.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        let frame =
            protocol::ax25::Frame::parse_with_modulus(&raw, Modulus::Mod128).expect("valid AX.25");
        if information(&frame) {
            return (frame.pid(), frame.info().to_vec());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_v22_link_cut_to_a_paclen_sends_plain_pieces_rather_than_segments() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let listener = listening(&mut client, ax25_listen("NJ7P")).await;
    let sabme = protocol::ax25::Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        UnnumberedKind::Sabme,
        Poll::Poll,
    );
    engine.switch.route_frame(VHF, &sabme.encode());
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Ua));
    engine
        .switch
        .route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod128));

    let (to_engine, mut circuit) = accepting_with(
        &mut client,
        packet_api::Take {
            listener,
            paclen: Some(4),
            report_outstanding: false,
        },
    )
    .await;
    established(&mut circuit).await;
    read_hello(&mut circuit).await;

    to_engine
        .send(data_in(b"0123456789".to_vec()))
        .await
        .unwrap();
    let sent: Vec<_> = (0..3).map(|_| mod128_information(&engine.wire)).collect();
    assert_eq!(
        sent,
        [
            (Some(Pid::NoLayer3), b"0123".to_vec()),
            (Some(Pid::NoLayer3), b"4567".to_vec()),
            (Some(Pid::NoLayer3), b"89".to_vec()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_placed_call_has_its_i_frames_cut_to_the_paclen_its_endpoint_names() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let peer = {
        let wire = engine.wire.clone();
        let switch = engine.switch.clone();
        std::thread::spawn(move || {
            wait_for(&wire, unnumbered(UnnumberedKind::Sabm));
            switch.route_frame(
                VHF,
                &protocol::ax25::Frame::response_u(
                    id("NJ7P"),
                    id("N7LEM"),
                    UnnumberedKind::Ua,
                    urf_protocol::ax25::Final::Final,
                )
                .encode(),
            );
        })
    };
    let (to_engine, mut circuit) = dialing(
        &mut client,
        packet_api::endpoint::Endpoint::Ax25(packet_api::Ax25Endpoint {
            dst: Some(packet_api::Station::from(id("N7LEM"))),
            src: Some(packet_api::Station::from(id("NJ7P"))),
            via: vec![],
            port: Some("vhf".to_owned()),
            paclen: Some(3),
            report_outstanding: false,
        }),
        4,
    )
    .await;
    peer.join().unwrap();
    established(&mut circuit).await;

    to_engine
        .send(packet_api::Outbound {
            message: Some(packet_api::outbound::Message::Data(b"abcdefg".to_vec())),
        })
        .await
        .unwrap();
    assert_eq!(
        information_sent(&engine.wire, 3),
        [b"abc".to_vec(), b"def".to_vec(), b"g".to_vec()]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paclen_is_1_to_65535_and_only_for_an_ax25_link() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let listener = listening(&mut client, ax25_listen("NJ7P")).await;
    for paclen in [0, 65_536] {
        let (to_engine, from_client) = tokio::sync::mpsc::channel(1);
        to_engine
            .send(Inbound {
                message: Some(packet_api::inbound::Message::Take(packet_api::Take {
                    listener,
                    paclen: Some(paclen),
                    report_outstanding: false,
                })),
            })
            .await
            .unwrap();
        let status = client
            .accept(tokio_stream::wrappers::ReceiverStream::new(from_client))
            .await
            .unwrap_err();
        assert_eq!(status.code(), tonic::Code::InvalidArgument);
        assert_eq!(
            status.message(),
            format!("paclen {paclen} is not a packet length: 1 to 65535")
        );
    }

    let netrom = netrom_engine("NJ7P").await;
    let mut node = self::client(&netrom).await;
    let listener = listening(&mut node, netrom_listen("NJ7P", vec![])).await;
    let (to_engine, from_client) = tokio::sync::mpsc::channel(1);
    to_engine
        .send(Inbound {
            message: Some(packet_api::inbound::Message::Take(packet_api::Take {
                listener,
                paclen: Some(128),
                report_outstanding: false,
            })),
        })
        .await
        .unwrap();
    let mut circuit = node
        .accept(tokio_stream::wrappers::ReceiverStream::new(from_client))
        .await
        .unwrap()
        .into_inner();
    let first = arriving(&mut circuit, "Failed should arrive at once", "Failed").await;
    let Some(packet_api::from_engine::Message::Failed(failed)) = first.message else {
        panic!("expected Failed, got {:?}", first.message);
    };
    assert_eq!(failed.reason, FailureReason::NotSupported as i32);
    assert_eq!(failed.detail, "a paclen cuts the I frames of an AX.25 link");
}

async fn outstanding_until(
    circuit: &mut tonic::Streaming<packet_api::FromEngine>,
    wanted: packet_api::Outstanding,
) {
    loop {
        let next = arriving(circuit, "the counts should arrive", "a message").await;
        if next.message == Some(packet_api::from_engine::Message::Outstanding(wanted)) {
            return;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_circuit_that_asks_is_told_its_unsent_and_unacknowledged_frames_and_its_tries() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let listener = listening(&mut client, ax25_listen("NJ7P")).await;
    engine.switch.route_frame(VHF, &sabm());
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Ua));
    engine
        .switch
        .route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod8));
    let (to_engine, from_client) = tokio::sync::mpsc::channel(4);
    to_engine
        .send(Inbound {
            message: Some(packet_api::inbound::Message::Take(packet_api::Take {
                listener,
                paclen: None,
                report_outstanding: true,
            })),
        })
        .await
        .unwrap();
    let mut circuit = client
        .accept(tokio_stream::wrappers::ReceiverStream::new(from_client))
        .await
        .unwrap()
        .into_inner();
    established(&mut circuit).await;

    to_engine.send(data_in(b"73".to_vec())).await.unwrap();
    wait_for(&engine.wire, information);
    outstanding_until(
        &mut circuit,
        packet_api::Outstanding {
            unsent: 0,
            unacked: 1,
            tries: 0,
        },
    )
    .await;

    engine.switch.route_frame(
        VHF,
        &protocol::ax25::Frame::response_s(
            id("NJ7P"),
            id("N7LEM"),
            SupervisoryKind::Rr,
            Seq::new(1, Modulus::Mod8).unwrap(),
            Final::NotFinal,
        )
        .encode(),
    );
    outstanding_until(
        &mut circuit,
        packet_api::Outstanding {
            unsent: 0,
            unacked: 0,
            tries: 0,
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_circuit_that_does_not_ask_is_told_no_counts() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let (to_engine, mut circuit) = accepted_circuit(&engine, &mut client).await;

    to_engine.send(data_in(b"73".to_vec())).await.unwrap();
    wait_for(&engine.wire, information);
    let back = protocol::ax25::Frame::command_i(
        id("NJ7P"),
        id("N7LEM"),
        Seq::new(1, Modulus::Mod8).unwrap(),
        Seq::new(1, Modulus::Mod8).unwrap(),
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::from_static(b"back"),
    );
    engine.switch.route_frame(VHF, &back.encode());
    let next = arriving(&mut circuit, "the data should arrive", "data").await;
    assert_eq!(
        next.message,
        Some(packet_api::from_engine::Message::Data(b"back".to_vec()))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_take_asking_for_counts_on_a_listener_not_for_ax25_is_refused() {
    let netrom = netrom_engine("NJ7P").await;
    let mut node = client(&netrom).await;
    let listener = listening(&mut node, netrom_listen("NJ7P", vec![])).await;
    let (to_engine, from_client) = tokio::sync::mpsc::channel(1);
    to_engine
        .send(Inbound {
            message: Some(packet_api::inbound::Message::Take(packet_api::Take {
                listener,
                paclen: None,
                report_outstanding: true,
            })),
        })
        .await
        .unwrap();
    let mut circuit = node
        .accept(tokio_stream::wrappers::ReceiverStream::new(from_client))
        .await
        .unwrap()
        .into_inner();
    let first = arriving(&mut circuit, "Failed should arrive at once", "Failed").await;
    let Some(packet_api::from_engine::Message::Failed(failed)) = first.message else {
        panic!("expected Failed, got {:?}", first.message);
    };
    assert_eq!(failed.reason, FailureReason::NotSupported as i32);
    assert_eq!(
        failed.detail,
        "the frames outstanding are counted on an AX.25 link"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_to_an_alias_is_answered_as_and_reported_under_the_alias() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let listener = listening(&mut client, ax25_listen("RELAY")).await;

    // N7LEM calls RELAY, an alias of the port whose callsign is NJ7P.
    let sabm = protocol::ax25::Frame::command_u(
        id("RELAY"),
        id("N7LEM"),
        UnnumberedKind::Sabm,
        Poll::Poll,
    );
    engine.switch.route_frame(VHF, &sabm.encode());
    let ua = wait_for(&engine.wire, unnumbered(UnnumberedKind::Ua));
    assert_eq!(ua.src_id(), &id("RELAY"), "the UA is RELAY's");
    engine
        .switch
        .route_frame(VHF, &first_text("RELAY", "N7LEM", Modulus::Mod8));

    let (_to_engine, mut circuit) = accepting(&mut client, listener, 1, WAITING_CALL).await;
    let established = established(&mut circuit).await;
    assert_eq!(
        established.local,
        Some(wire_address(Address::Station(id("RELAY"))))
    );
    assert_eq!(
        established.remote,
        Some(wire_address(Address::Station(id("N7LEM"))))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_naming_no_port_from_an_address_no_port_answers_to_fails_at_once() {
    let engine = engine().await;
    let mut client = client(&engine).await;

    // K7ABC is nobody's address here, and no port is named, so
    // nothing says which port the call would go out on.
    let (_to_engine, mut circuit) = connect_ax25(&mut client, "W1AW", "K7ABC", None).await;
    let first = arriving(&mut circuit, "Failed should arrive at once", "Failed").await;
    let Some(packet_api::from_engine::Message::Failed(failed)) = first.message else {
        panic!("expected Failed, got {:?}", first.message);
    };
    assert_eq!(failed.reason, FailureReason::NoSuchPort as i32);
    assert_eq!(failed.detail, "no port answers to K7ABC");
    assert!(
        engine.wire.try_recv().is_err(),
        "nothing goes out for a call that cannot be placed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_on_a_port_that_is_not_there_fails_at_once() {
    let engine = engine().await;
    let mut client = client(&engine).await;

    let (_to_engine, mut circuit) =
        connect_ax25(&mut client, "W1AW", "K7ABC", Some("uhf".to_owned())).await;
    let first = arriving(&mut circuit, "Failed should arrive at once", "Failed").await;
    let Some(packet_api::from_engine::Message::Failed(failed)) = first.message else {
        panic!("expected Failed, got {:?}", first.message);
    };
    assert_eq!(failed.reason, FailureReason::NoSuchPort as i32);
    assert_eq!(failed.detail, "no port named \"uhf\"");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listen_on_a_port_this_engine_does_not_offer_is_refused() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    for (bad, message) in [
        ("", "there is no port named \"\"; the ports are vhf, LOCAL"),
        (
            "uhf",
            "there is no port named \"uhf\"; the ports are vhf, LOCAL",
        ),
    ] {
        let mut request = ax25_listen("NJ7P");
        if let Some(packet_api::listen_request::Listen::Ax25(ref mut ax25)) = request.listen {
            ax25.ports = vec![bad.to_owned()];
        }
        let status = client.listen(request).await.unwrap_err();
        assert_eq!(status.code(), tonic::Code::InvalidArgument);
        assert_eq!(status.message(), message);
    }
    let status = client.status(StatusRequest {}).await.unwrap().into_inner();
    assert!(status.listeners.is_empty(), "nothing was registered");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_on_a_port_this_engine_does_not_offer_is_refused() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let (_to_engine, mut circuit) = dialing(
        &mut client,
        packet_api::endpoint::Endpoint::Ax25(packet_api::Ax25Endpoint {
            dst: Some(packet_api::Station::from(id("W1AW"))),
            src: Some(packet_api::Station::from(id("NJ7P"))),
            via: vec![],
            port: Some(String::new()),
            paclen: None,
            report_outstanding: false,
        }),
        1,
    )
    .await;
    let first = circuit.message().await.unwrap().expect("Failed");
    let Some(packet_api::from_engine::Message::Failed(failed)) = first.message else {
        panic!("expected Failed, got {:?}", first.message);
    };
    assert_eq!(failed.reason, FailureReason::NoSuchPort as i32);
    assert_eq!(failed.detail, "no port named \"\"");
    assert!(engine.wire.try_recv().is_err(), "nothing goes out");
}

#[test]
fn shutting_down_with_a_stalled_circuit_does_not_wait_for_the_link() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (engine, to_engine, circuit) = runtime.block_on(async {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let (to_engine, circuit) = accepted_circuit(&engine, &mut client).await;
        (engine, to_engine, circuit)
    });

    // The peer never acknowledges, and the client writes until
    // the engine stops it: a pump's writer is now blocked on the
    // link's full request channel, on a blocking thread.
    runtime.block_on(async {
        let chunk = vec![0x42; 1024];
        while tokio::time::timeout(
            Duration::from_millis(250),
            to_engine.send(data_in(chunk.clone())),
        )
        .await
        .is_ok()
        {}
    });

    // Shutdown as main does it: the links come down first, so
    // their attachments drop and every blocked writer returns.
    // The runtime then has nothing to wait for.
    engine.switch.shutdown();
    let started = std::time::Instant::now();
    runtime.shutdown_timeout(Duration::from_secs(10));
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the runtime waited {:?} on a writer the link should have released",
        started.elapsed()
    );
    drop((to_engine, circuit, engine));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_hears_that_the_engine_is_shutting_down() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let (_to_engine, mut circuit) = accepted_circuit(&engine, &mut client).await;

    engine.switch.shutdown();
    let last = arriving(
        &mut circuit,
        "Close should arrive",
        "Close, not the end of the stream",
    )
    .await;
    let Some(packet_api::from_engine::Message::Close(close)) = last.message else {
        panic!("expected Close, got {:?}", last.message);
    };
    assert_eq!(close.reason, packet_api::CloseReason::EngineShutdown as i32);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_netrom_listener_is_reported_with_its_protocol_and_no_port() {
    let engine = netrom_engine("NJ7P").await;
    let mut client = client(&engine).await;
    let listener = listening(&mut client, netrom_listen("NJ7P", vec![])).await;
    let status = client.status(StatusRequest {}).await.unwrap().into_inner();
    assert_eq!(status.listeners.len(), 1);
    let l = &status.listeners[0];
    assert_eq!(l.listener, listener);
    assert_eq!(l.protocol, packet_api::Protocol::Netrom as i32);
    assert_eq!(l.address, Some(wire_address(Address::Station(id("NJ7P")))));
    assert_eq!(
        l.ports,
        Vec::<String>::new(),
        "a circuit above the links has no port"
    );
}

#[test]
fn serving_the_session_interface_says_the_address_it_bound() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
    let (wire_tx, _wire) = crossbeam_channel::unbounded();
    let mut ports = Map::new();
    ports.insert(VHF, test_mac(wire_tx));
    let switch = switch::Handle::new(Arc::new(ports), id("NJ7P"), mgmt_tx);
    let mgmt = switch.clone();
    std::thread::spawn(move || switch::run_management(&mgmt_rx, mgmt));
    let (_reporter, health) = tonic_health::server::health_reporter();

    let asked = urf::listen::Listen::Tcp("127.0.0.1:0".parse().unwrap());
    let bound = serve(runtime.handle(), &asked, switch, None, None, health).unwrap();

    let urf::listen::Listen::Tcp(address) = bound else {
        panic!("a TCP listen binds a TCP address, not {bound}");
    };
    assert_eq!(address.ip(), std::net::Ipv4Addr::LOCALHOST);
    assert_ne!(
        address.port(),
        0,
        "port 0 asks the kernel for one; what it gave is what a client must reach"
    );
    let answer = runtime.block_on(async {
        let channel = tonic::transport::Endpoint::from_shared(format!("http://{address}"))
            .expect("an address")
            .connect()
            .await
            .expect("the reported address takes a connection");
        let mut health = tonic_health::pb::health_client::HealthClient::new(channel);
        health
            .check(tonic_health::pb::HealthCheckRequest {
                service: String::new(),
            })
            .await
            .expect("the server there answers")
            .into_inner()
    });
    assert_eq!(
        answer.status(),
        tonic_health::pb::health_check_response::ServingStatus::Serving,
        "the address it reported is the one it is serving on"
    );
}

#[tokio::test]
async fn a_telnet_or_ssh_listen_is_refused_as_sessionds_to_serve() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let address = || {
        Some(packet_api::Socket {
            address: "127.0.0.1:8010".into(),
        })
    };
    for listen in [
        packet_api::listen_request::Listen::Telnet(packet_api::TelnetListen {
            address: address(),
            tls: None,
            srp: false,
            service: "telnet".to_owned(),
        }),
        packet_api::listen_request::Listen::Ssh(packet_api::SshListen {
            address: address(),
            host_key: String::new(),
            service: "ssh".to_owned(),
        }),
    ] {
        let refused = client
            .listen(ListenRequest {
                listen: Some(listen),
                backlog: None,
            })
            .await
            .expect_err("packetd speaks no terminal protocol");
        assert_eq!(refused.code(), tonic::Code::Unimplemented);
        assert_eq!(
            refused.message(),
            "packetd speaks the radio protocols; telnet and SSH are sessiond's to serve"
        );
    }
    let status = client.status(StatusRequest {}).await.unwrap().into_inner();
    assert!(status.listeners.is_empty());
}

#[tokio::test]
async fn a_listen_for_a_protocol_the_engine_does_not_run_is_refused() {
    // A listen says what the client serves, and it is answered
    // against what this engine runs: nothing above the link layer
    // can be in service on a station ID for a protocol the node
    // does not do, so the client is told at once rather than left
    // waiting for calls that cannot arrive.
    let engine = engine().await;
    let mut client = client(&engine).await;
    let refused = client
        .listen(netrom_listen("NJ7P", vec![]))
        .await
        .expect_err("no router, so no NET/ROM");
    assert_eq!(refused.code(), tonic::Code::Unimplemented);
    assert!(refused.message().contains("NET/ROM"), "{refused:?}");

    // The same answer whether or not the listen advertises: the
    // advertisement is read first, and used to have its own word
    // for a node with no NET/ROM (ukza-1nl.5).
    let refused = client
        .listen(netrom_listen("NJ7P", vec![advertised("NODEA", 200)]))
        .await
        .expect_err("no router, so no NET/ROM, advertised or not");
    assert_eq!(refused.code(), tonic::Code::Unimplemented, "{refused:?}");

    let refused = client
        .listen(rose_listen())
        .await
        .expect_err("no ROSE either");
    assert_eq!(refused.code(), tonic::Code::Unimplemented);
    assert!(refused.message().contains("ROSE"), "{refused:?}");

    // And nothing was registered on the way to being refused.
    let status = client.status(StatusRequest {}).await.unwrap().into_inner();
    assert!(status.listeners.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listen_takes_a_connection_the_backlog_had_no_room_for() {
    // A link is admitted because a text service answers the
    // address, and offered to it -- but a service whose backlog is
    // full cannot take it, and the link waits with nobody.  The
    // next listen is what says who takes it, so serving a listen
    // asks what is already connected, not only what arrives next.
    let engine = engine().await;
    let mut client = client(&engine).await;
    let _full = client
        .listen(ListenRequest {
            backlog: Some(1),
            ..ax25_listen("NJ7P")
        })
        .await
        .unwrap()
        .into_inner()
        .listener;

    // Two callers: the first fills that backlog, the second finds
    // no room and stays up unserved.
    engine.switch.route_frame(VHF, &sabm());
    wait_for(&engine.wire, |f| {
        unnumbered(UnnumberedKind::Ua)(f) && f.dst_id() == &id("N7LEM")
    });
    engine.switch.route_frame(
        VHF,
        &protocol::ax25::Frame::command_u(
            id("NJ7P"),
            id("VK2DOT"),
            UnnumberedKind::Sabm,
            Poll::Poll,
        )
        .encode(),
    );
    wait_for(&engine.wire, |f| {
        unnumbered(UnnumberedKind::Ua)(f) && f.dst_id() == &id("VK2DOT")
    });

    // A second service registers, and the link that had nobody is
    // offered to it.
    let listener = listening(&mut client, ax25_listen("NJ7P")).await;
    let (_to_engine, mut circuit) = accepting(
        &mut client,
        listener,
        4,
        "the waiting link is offered to the new listener",
    )
    .await;
    let established = established(&mut circuit).await;
    assert_eq!(
        established.remote,
        Some(wire_address(Address::Station(id("VK2DOT")))),
        "the caller nobody had room for"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rose_wildcard_listener_registers_and_arngll_has_no_connected_mode() {
    let engine = rose_engine("NJ7P", "2043651001", std::vec![]).await;
    let mut client = client(&engine).await;
    client.listen(rose_listen()).await.unwrap();
    let status = client.status(StatusRequest {}).await.unwrap().into_inner();
    assert_eq!(status.listeners.len(), 1);
    assert_eq!(
        status.listeners[0].protocol,
        packet_api::Protocol::Rose as i32
    );
    assert_eq!(
        status.listeners[0].address, None,
        "a wildcard names no address"
    );
}

async fn netrom_taken(
    on_a: &mut PacketClient<tonic::transport::Channel>,
    listener: u64,
) -> (
    tokio::sync::mpsc::Sender<Inbound>,
    tonic::Streaming<packet_api::FromEngine>,
) {
    let (to_a, mut taken) = taking(on_a, listener).await;
    let e = established_on(&mut taken, "the circuit should be taken", "A").await;
    assert_eq!(e.protocol, packet_api::Protocol::Netrom as i32);
    assert_eq!(
        e.port.as_deref(),
        Some("vhf"),
        "the port the circuit's frames arrived on"
    );
    assert_eq!(e.remote, Some(wire_address(Address::Station(id("VK2DOT")))));
    assert_eq!(e.local, Some(wire_address(Address::Station(id("N7LEM")))));
    assert_eq!(
        e.user,
        Some(packet_api::Station::from(id("VK2DOT-5"))),
        "the operator behind the circuit, from the connect request"
    );
    (to_a, taken)
}

async fn learns_nodea(on_b: &mut PacketClient<tonic::transport::Channel>) {
    let learned = learned(on_b, "N7LEM", |d| {
        d.station == Some(packet_api::Station::from(id("N7LEM")))
    })
    .await;
    assert_eq!(
        learned.neighbor,
        Some(packet_api::Station::from(id("N7LEM")))
    );
    assert_eq!(learned.port, "vhf");
    assert_eq!(learned.alias.map(|a| a.alias), Some("NODEA".into()));
    // (200 * 255 + 128) / 256 = 199: A's own entry for N7LEM is
    // not in its broadcast; B's route is the neighbor's own.
    assert_eq!(learned.quality, 200);
}

async fn hangs_up(
    to_b: &tokio::sync::mpsc::Sender<packet_api::Outbound>,
    taken: &mut tonic::Streaming<packet_api::FromEngine>,
) {
    to_b.send(packet_api::Outbound {
        message: Some(packet_api::outbound::Message::Disconnect(
            packet_api::Disconnect {},
        )),
    })
    .await
    .unwrap();
    let last = arriving_within(
        taken,
        Duration::from_secs(20),
        "A should hear the close",
        "Close",
    )
    .await;
    let Some(packet_api::from_engine::Message::Close(close)) = last.message else {
        panic!("expected Close on A, got {:?}", last.message);
    };
    assert_eq!(close.reason, packet_api::CloseReason::Normal as i32);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_netrom_circuit_between_two_nodes_is_learned_placed_accepted_and_spoken_on() {
    traced();
    let mut a = netrom_engine("N7LEM").await;
    let mut b = netrom_engine("VK2DOT").await;
    wire_together(&mut a, &mut b);
    let mut on_a = client(&a).await;
    let mut on_b = client(&b).await;

    // A serves N7LEM over NET/ROM and advertises it as NODEA.
    let listener = listening(
        &mut on_a,
        netrom_listen("N7LEM", vec![advertised("NODEA", 255)]),
    )
    .await;

    // B learns of N7LEM from A's NODES, within a few intervals.
    learns_nodea(&mut on_b).await;

    // B calls N7LEM over NET/ROM for VK2DOT-5.
    let (to_b, mut placed) = dialing(&mut on_b, netrom_endpoint("N7LEM", "VK2DOT-5"), 4).await;

    // A takes it.
    let (to_a, mut taken) = netrom_taken(&mut on_a, listener).await;

    let e = established_on(&mut placed, "the circuit should come up", "B").await;
    assert_eq!(e.protocol, packet_api::Protocol::Netrom as i32);
    assert_eq!(
        e.port, None,
        "a circuit this node placed rides whatever link its next hop is on"
    );
    assert_eq!(e.remote, Some(wire_address(Address::Station(id("N7LEM")))));
    assert_eq!(
        e.local,
        Some(wire_address(Address::Station(id("VK2DOT-5"))))
    );

    // Data both ways.
    data_both_ways(&to_b, &mut taken, &to_a, &mut placed).await;

    // Both show the circuit: A took it on the port its frames
    // arrived on, B placed it and rides whatever its next hop is on.
    let status = on_a.status(StatusRequest {}).await.unwrap().into_inner();
    assert_eq!(status.circuits.len(), 1);
    assert_eq!(
        status.circuits[0].protocol,
        packet_api::Protocol::Netrom as i32
    );
    assert_eq!(status.circuits[0].port.as_deref(), Some("vhf"));
    assert!(status.circuits[0].inbound);

    // B hangs up; A hears the close.
    hangs_up(&to_b, &mut taken).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_nodes_configured_as_each_others_inp3_neighbor_measure_their_interlink() {
    traced();
    let inp3 = crate::config::Inp3Config {
        rtt_interval: Duration::from_secs(2),
        rtt_timeout: Duration::from_secs(2),
        rtt_retries: 1,
        negative_delay: Duration::from_secs(2),
        ..crate::config::Inp3Config::default()
    };
    let route = |to: &str| crate::config::StaticRoute {
        neighbor: id(to),
        port: VHF,
        quality: Quality::new(200).unwrap(),
        inp3: true,
    };
    // Both place a link to the other at once: the calls collide.
    let mut a = netrom_engine_with("N7LEM", vec![route("VK2DOT")], Some(inp3.clone())).await;
    let mut b = netrom_engine_with("VK2DOT", vec![route("N7LEM")], Some(inp3)).await;
    wire_together(&mut a, &mut b);
    let mut on_a = client(&a).await;

    // A's table gains an INP3 route to VK2DOT: one hop, reported at
    // 254 less the hop, and the NET/ROM one of the configured route.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let routes = on_a.routes(RoutesRequest {}).await.unwrap().into_inner();
        let to_b: Vec<u32> = routes
            .destinations
            .iter()
            .filter(|d| d.station == Some(packet_api::Station::from(id("VK2DOT"))))
            .map(|d| d.quality)
            .collect();
        if to_b.contains(&253) {
            assert!(to_b.contains(&200), "the configured NET/ROM route stands");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "A never measured its interlink to B: {routes:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// A's first SABME goes on air before B is listening: B's own
/// SABME is answered, A retries into B's connected link, and the
/// reset must still bring both up, as on the ether at start.
#[tokio::test(flavor = "multi_thread")]
async fn two_inp3_neighbors_come_up_when_the_first_sabme_is_lost() {
    traced();
    let inp3 = crate::config::Inp3Config {
        rtt_interval: Duration::from_secs(2),
        rtt_timeout: Duration::from_secs(2),
        rtt_retries: 1,
        negative_delay: Duration::from_secs(2),
        ..crate::config::Inp3Config::default()
    };
    let route = |to: &str| crate::config::StaticRoute {
        neighbor: id(to),
        port: VHF,
        quality: Quality::new(200).unwrap(),
        inp3: true,
    };
    let mut a = netrom_engine_with("N7LEM", vec![route("VK2DOT")], Some(inp3.clone())).await;
    let mut b = netrom_engine_with("VK2DOT", vec![route("N7LEM")], Some(inp3)).await;
    wire_together_losing(&mut a, &mut b, |nth, _| nth == 0);
    let mut on_a = client(&a).await;
    let mut on_b = client(&b).await;

    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let a_sees = on_a.routes(RoutesRequest {}).await.unwrap().into_inner();
        let b_sees = on_b.routes(RoutesRequest {}).await.unwrap().into_inner();
        let measured = |routes: &RoutesReply, who: &str| {
            routes
                .destinations
                .iter()
                .any(|d| d.station == Some(packet_api::Station::from(id(who))) && d.quality == 253)
        };
        if measured(&a_sees, "VK2DOT") && measured(&b_sees, "N7LEM") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the interlink never came up both ways: A {a_sees:?}\nB {b_sees:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_netrom_call_to_an_alias_reaches_the_application_advertised_under_it() {
    let mut a = netrom_engine("N7LEM").await;
    let mut b = netrom_engine("VK2DOT").await;
    wire_together(&mut a, &mut b);
    let mut on_a = client(&a).await;
    let mut on_b = client(&b).await;

    // A's chat answers on N7LEM-2, advertised as LEMCHT.
    let listener = listening(
        &mut on_a,
        netrom_listen("N7LEM-2", vec![advertised("LEMCHT", 255)]),
    )
    .await;
    learned(&mut on_b, "LEMCHT", |d| {
        d.station == Some(packet_api::Station::from(id("N7LEM-2")))
            && d.alias.as_ref().map(|a| a.alias.as_str()) == Some("LEMCHT")
    })
    .await;

    // B calls the alias; the circuit reaches N7LEM-2.
    let (_to_b, mut placed) = dialing(&mut on_b, netrom_endpoint("LEMCHT", "VK2DOT-5"), 4).await;
    let (_to_a, mut taken) = taking(&mut on_a, listener).await;
    let e = established_on(&mut taken, "the circuit should be taken", "A").await;
    assert_eq!(e.local, Some(wire_address(Address::Station(id("N7LEM-2")))));
    assert_eq!(e.remote, Some(wire_address(Address::Station(id("VK2DOT")))));
    let e = established_on(&mut placed, "the circuit should come up", "B").await;
    assert_eq!(e.remote, Some(wire_address(Address::Station(id("LEMCHT")))));
}

fn inp3_listen(call: &str, advertise: Vec<packet_api::Advertisement>) -> ListenRequest {
    ListenRequest {
        listen: Some(packet_api::listen_request::Listen::Inp3(
            packet_api::Inp3Listen {
                station: Some(packet_api::Station::from(id(call))),
                advertise,
            },
        )),
        backlog: None,
    }
}

fn lemcht(d: &packet_api::Destination) -> bool {
    d.station == Some(packet_api::Station::from(id("N7LEM-2")))
        && d.alias.as_ref().map(|a| a.alias.as_str()) == Some("LEMCHT")
}

/// B calls LEMCHT, and A's `listener` takes the circuit.
async fn lemcht_called(
    on_a: &mut PacketClient<tonic::transport::Channel>,
    on_b: &mut PacketClient<tonic::transport::Channel>,
    listener: u64,
) -> (
    tokio::sync::mpsc::Sender<packet_api::Outbound>,
    tonic::Streaming<packet_api::FromEngine>,
    tokio::sync::mpsc::Sender<Inbound>,
    tonic::Streaming<packet_api::FromEngine>,
) {
    learned(on_b, "LEMCHT", lemcht).await;
    let (to_b, mut placed) = dialing(on_b, netrom_endpoint("LEMCHT", "VK2DOT-5"), 4).await;
    let (to_a, mut taken) = taking(on_a, listener).await;
    let e = established_on(&mut taken, "the circuit should be taken", "A").await;
    assert_eq!(e.local, Some(wire_address(Address::Station(id("N7LEM-2")))));
    established_on(&mut placed, "the circuit should come up", "B").await;
    (to_b, placed, to_a, taken)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_alias_two_listeners_advertise_stays_advertised_when_one_closes() {
    let mut a = netrom_engine("N7LEM").await;
    let mut b = netrom_engine("VK2DOT").await;
    wire_together(&mut a, &mut b);
    let mut on_a = client(&a).await;
    let mut on_b = client(&b).await;

    let netrom = listening(
        &mut on_a,
        netrom_listen("N7LEM-2", vec![advertised("LEMCHT", 255)]),
    )
    .await;
    let inp3 = listening(
        &mut on_a,
        inp3_listen("N7LEM-2", vec![advertised("LEMCHT", 255)]),
    )
    .await;
    on_a.hangup(CloseRequest { listener: inp3 }).await.unwrap();

    lemcht_called(&mut on_a, &mut on_b, netrom).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_gone_does_not_withdraw_what_a_later_connection_advertises() {
    let mut a = netrom_engine("N7LEM").await;
    let mut b = netrom_engine("VK2DOT").await;
    wire_together(&mut a, &mut b);
    let mut on_b = client(&b).await;

    let mut before = client(&a).await;
    listening(
        &mut before,
        netrom_listen("N7LEM-2", vec![advertised("LEMCHT", 255)]),
    )
    .await;
    let mut after = client(&a).await;
    let listener = listening(
        &mut after,
        netrom_listen("N7LEM-2", vec![advertised("LEMCHT", 255)]),
    )
    .await;
    let registered = a.switch.listeners().len();
    drop(before);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while a.switch.listeners().len() != registered - 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "the first connection's listener never closed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    lemcht_called(&mut after, &mut on_b, listener).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_established_netrom_circuit_outlives_its_listener() {
    let mut a = netrom_engine("N7LEM").await;
    let mut b = netrom_engine("VK2DOT").await;
    wire_together(&mut a, &mut b);
    let mut on_a = client(&a).await;
    let mut on_b = client(&b).await;

    let listener = listening(
        &mut on_a,
        netrom_listen("N7LEM-2", vec![advertised("LEMCHT", 255)]),
    )
    .await;
    let (to_b, mut placed, to_a, mut taken) = lemcht_called(&mut on_a, &mut on_b, listener).await;
    on_a.hangup(CloseRequest { listener }).await.unwrap();

    data_both_ways(&to_b, &mut taken, &to_a, &mut placed).await;
}

fn rose_endpoint(dst: &str, user: &str, called: Option<&str>) -> packet_api::endpoint::Endpoint {
    packet_api::endpoint::Endpoint::Rose(packet_api::RoseEndpoint {
        dst: Some(packet_api::X121 {
            address: dst.into(),
        }),
        user: Some(packet_api::Station::from(id(user))),
        called: called.map(|call| packet_api::Station::from(id(call))),
    })
}

fn x121(digits: &str) -> packet_api::Address {
    packet_api::Address {
        address: Some(packet_api::address::Address::X121(packet_api::X121 {
            address: digits.into(),
        })),
    }
}

fn call_request_parties(frame: &protocol::ax25::Frame) -> Option<(station::Id, station::Id)> {
    if frame.pid() != Some(urf_protocol::ax25::Pid::X25Plp) {
        return None;
    }
    let packet = protocol::rose::packet::Packet::parse(frame.info()).ok()?;
    let protocol::rose::packet::PacketBody::CallRequest { facilities, .. } = packet.body else {
        return None;
    };
    let (facilities, _) = protocol::rose::facility::Facilities::parse(&facilities).ok()?;
    Some((facilities.called.call, facilities.calling.call))
}

async fn rose_taken(
    on_a: &mut PacketClient<tonic::transport::Channel>,
    listener: u64,
) -> (
    tokio::sync::mpsc::Sender<Inbound>,
    tonic::Streaming<packet_api::FromEngine>,
) {
    let (to_a, mut taken) = taking(on_a, listener).await;
    let e = established_on(&mut taken, "the call should be taken", "A").await;
    assert_eq!(e.protocol, packet_api::Protocol::Rose as i32);
    assert_eq!(
        e.port.as_deref(),
        Some("vhf"),
        "a ROSE call came over a link on a port, like any other"
    );
    assert_eq!(e.remote, Some(x121("2080000002")));
    assert_eq!(e.local, Some(x121("2080000001")));
    assert_eq!(
        e.user,
        Some(packet_api::Station::from(id("VK2DOT-5"))),
        "the calling operator, from the facilities"
    );
    (to_a, taken)
}

async fn close_heard(taken: &mut tonic::Streaming<packet_api::FromEngine>) {
    let closed = arriving_within(
        taken,
        Duration::from_secs(20),
        "A should hear the close",
        "Close",
    )
    .await;
    assert!(
        matches!(
            closed.message,
            Some(packet_api::from_engine::Message::Close(_))
        ),
        "expected Close on A, got {:?}",
        closed.message
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rose_call_between_two_nodes_is_restarted_placed_taken_and_spoken_on() {
    traced();
    let mut a = rose_engine("N7LEM", "2080000001", vec![("2080000002", "VK2DOT")]).await;
    let mut b = rose_engine("VK2DOT", "2080000002", vec![("2080000001", "N7LEM")]).await;
    // The parties B's CALL REQUEST names, as it goes by on the wire.
    let parties: Arc<std::sync::Mutex<Option<(station::Id, station::Id)>>> = Arc::default();
    wire_together_losing(&mut b, &mut a, {
        let parties = parties.clone();
        move |_, frame| {
            if let Some(named) = call_request_parties(frame) {
                *parties.lock().unwrap() = Some(named);
            }
            false
        }
    });
    let mut on_a = client(&a).await;
    let mut on_b = client(&b).await;

    // A serves its address over ROSE.
    let listener = listening(&mut on_a, rose_listen()).await;

    // B calls N7LEM-9 at A's address for VK2DOT-5.
    let (to_b, mut placed) = dialing(
        &mut on_b,
        rose_endpoint("2080000001", "VK2DOT-5", Some("N7LEM-9")),
        4,
    )
    .await;

    // A takes it.
    let (to_a, mut taken) = rose_taken(&mut on_a, listener).await;
    assert_eq!(
        *parties.lock().unwrap(),
        Some((id("N7LEM-9"), id("VK2DOT-5"))),
        "the CALL REQUEST named the called callsign and the operator"
    );

    let e = established_on(&mut placed, "the call should come up", "B").await;
    assert_eq!(e.protocol, packet_api::Protocol::Rose as i32);
    assert_eq!(e.remote, Some(x121("2080000001")));
    assert_eq!(
        e.local,
        Some(wire_address(Address::Station(id("VK2DOT-5"))))
    );

    // Data both ways.
    data_both_ways(&to_b, &mut taken, &to_a, &mut placed).await;

    // B hangs up: A's call ends.
    drop(to_b);
    close_heard(&mut taken).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rose_call_to_an_address_nobody_routes_fails_as_no_route() {
    let a = rose_engine("N7LEM", "2080000001", vec![]).await;
    let mut on_a = client(&a).await;
    let (_to_a, mut placed) =
        dialing(&mut on_a, rose_endpoint("3020000001", "N7LEM-5", None), 4).await;
    let first = arriving(&mut placed, "an answer", "Failed").await;
    let Some(packet_api::from_engine::Message::Failed(f)) = first.message else {
        panic!("expected Failed, got {:?}", first.message);
    };
    assert_eq!(f.reason, FailureReason::NoRoute as i32);
    assert_eq!(f.detail, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_netrom_call_to_a_node_nobody_has_heard_of_fails_as_no_route() {
    let a = netrom_engine("N7LEM").await;
    let mut on_a = client(&a).await;
    let (_to_a, mut circuit) = dialing(&mut on_a, netrom_endpoint("NOBODY", "N7LEM-1"), 1).await;
    let first = arriving(&mut circuit, "Failed should arrive at once", "Failed").await;
    let Some(packet_api::from_engine::Message::Failed(failed)) = first.message else {
        panic!("expected Failed, got {:?}", first.message);
    };
    assert_eq!(failed.reason, FailureReason::NoRoute as i32);
    assert_eq!(failed.detail, "no route to NOBODY");
    // And the table says so too.
    let routes = on_a.routes(RoutesRequest {}).await.unwrap().into_inner();
    assert!(routes.destinations.is_empty());
}

fn parsed_on_wire(
    wire: &crossbeam_channel::Receiver<Bytes>,
    expect: &str,
) -> protocol::ax25::Frame {
    let raw = wire.recv_timeout(Duration::from_secs(5)).expect(expect);
    protocol::ax25::Frame::parse(&raw).unwrap()
}

async fn refused_send(
    client: &mut PacketClient<tonic::transport::Channel>,
    request: SendMsgRequest,
) -> String {
    let refused = client.send_msg(request).await.unwrap_err();
    assert_eq!(refused.code(), tonic::Code::InvalidArgument);
    refused.message().to_owned()
}

fn ax25_datagram(src: &str, dst: &str, via: &[&str], pid: Option<u32>) -> packet_api::Ax25Datagram {
    packet_api::Ax25Datagram {
        src: Some(packet_api::Station::from(id(src))),
        dst: Some(packet_api::Station::from(id(dst))),
        via: via
            .iter()
            .map(|call| packet_api::Station::from(id(call)))
            .collect(),
        pid,
    }
}

fn ax25_send(port: &str, datagram: packet_api::Ax25Datagram, payload: &[u8]) -> SendMsgRequest {
    SendMsgRequest {
        port: port.to_owned(),
        addressing: Some(packet_api::send_msg_request::Addressing::Ax25(datagram)),
        payload: payload.to_vec(),
        ack: None,
    }
}

async fn monitoring(
    client: &mut PacketClient<tonic::transport::Channel>,
    request: packet_api::MonitorRequest,
) -> tonic::Streaming<packet_api::Event> {
    client.monitor(request).await.unwrap().into_inner()
}

async fn heard_station(watching: &mut tonic::Streaming<packet_api::Event>) -> packet_api::Heard {
    let event = arriving(watching, "the station should be reported heard", "an event").await;
    let Some(packet_api::event::Event::Heard(h)) = event.event else {
        panic!("expected Heard, got {:?}", event.event);
    };
    h
}

async fn monitored_frame(
    watching: &mut tonic::Streaming<packet_api::Event>,
    arrives: &str,
) -> packet_api::MonitoredFrame {
    let event = arriving(watching, arrives, "an event").await;
    let Some(packet_api::event::Event::Frame(f)) = event.event else {
        panic!("expected Frame, got {:?}", event.event);
    };
    f
}

fn ham_address(address: &str) -> packet_api::HamAddress {
    packet_api::HamAddress {
        address: address.into(),
    }
}

async fn sharing_with_n7lem(dir: &std::path::Path) -> (Engine, crate::security::Port) {
    let key = protocol::arngll::security::Key::new(*b"n7lem-nj7p key!!");
    let engine = secured_engine(
        crate::config::ArngllSecurity::keyless(dir.join("nj7p")).sharing("N7LEM", key.clone()),
        crate::config::PortArngll::default(),
    )
    .await;
    let n7lem = crate::security::Port::start(
        crate::config::ArngllSecurity::keyless(dir.join("n7lem")).sharing("NJ7P", key),
    )
    .unwrap();
    (engine, n7lem)
}

async fn hearing(
    client: &mut PacketClient<tonic::transport::Channel>,
    protocols: Vec<i32>,
) -> tonic::Streaming<Message> {
    client
        .recv_msg(RecvMsgRequest {
            protocols,
            ports: vec![],
        })
        .await
        .unwrap()
        .into_inner()
}

async fn next_message(heard: &mut tonic::Streaming<Message>) -> Message {
    arriving(heard, "a datagram should arrive", "a datagram").await
}

/// The engine's status once `ready` says so, asked for every few
/// milliseconds; a status that never satisfies it is the failure.
async fn status_when(
    client: &mut PacketClient<tonic::transport::Channel>,
    ready: impl Fn(&StatusReply) -> bool,
) -> StatusReply {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let status = client.status(StatusRequest {}).await.unwrap().into_inner();
        if ready(&status) {
            return status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the engine never reached the status waited for: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ui_frame_heard_reaches_a_subscriber_whoever_it_is_for() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let mut heard = hearing(&mut client, vec![]).await;

    // APRS: a UI frame for nobody here, by way of a digipeater.
    let ui = protocol::ax25::Frame::ui(
        id("APRS"),
        id("N7LEM"),
        &[id("WIDE1-1")],
        Pid::NoLayer3,
        b"!4710.00N/12200.00W-",
    );
    engine.switch.route_frame(VHF, &ui.encode());
    let message = next_message(&mut heard).await;
    assert_eq!(message.port, "vhf");
    assert_eq!(
        message.addressing,
        Some(packet_api::message::Addressing::Ax25(
            packet_api::Ax25Datagram {
                src: Some(packet_api::Station::from(id("N7LEM"))),
                dst: Some(packet_api::Station::from(id("APRS"))),
                via: vec![packet_api::Station::from(id("WIDE1-1"))],
                pid: Some(0xF0),
            }
        ))
    );
    assert_eq!(message.payload, b"!4710.00N/12200.00W-".to_vec());
    assert!(message.at_unix_ms > 0);

    // A NODES broadcast is a UI frame too, told apart by its PID.
    let nodes =
        protocol::ax25::Frame::ui(id("NODES"), id("N7LEM"), &[], Pid::NetRom, b"\xffMYNODE");
    engine.switch.route_frame(VHF, &nodes.encode());
    let message = next_message(&mut heard).await;
    assert_eq!(
        message.addressing,
        Some(packet_api::message::Addressing::Ax25(
            packet_api::Ax25Datagram {
                src: Some(packet_api::Station::from(id("N7LEM"))),
                dst: Some(packet_api::Station::from(id("NODES"))),
                via: vec![],
                pid: Some(0xCF),
            }
        ))
    );
    assert_eq!(message.payload, b"\xffMYNODE".to_vec());
}

#[tokio::test(flavor = "multi_thread")]
async fn send_msg_transmits_a_ui_frame_from_an_address_the_port_answers_to() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let cq = ax25_send(
        "vhf",
        ax25_datagram("NJ7P", "CQ", &["WIDE1-1"], None),
        b"hello",
    );
    client.send_msg(cq).await.unwrap();
    assert_eq!(
        parsed_on_wire(&engine.wire, "a UI frame on the wire"),
        protocol::ax25::Frame::ui(
            id("CQ"),
            id("NJ7P"),
            &[id("WIDE1-1")],
            Pid::NoLayer3,
            b"hello"
        ),
        "unset is no layer 3"
    );

    // The PID given goes on the frame.
    let nodes = ax25_send(
        "vhf",
        ax25_datagram("NJ7P", "NODES", &[], Some(0xCF)),
        b"\xffMYNODE",
    );
    client.send_msg(nodes).await.unwrap();
    assert_eq!(
        parsed_on_wire(&engine.wire, "a NODES frame on the wire"),
        protocol::ax25::Frame::ui(id("NODES"), id("NJ7P"), &[], Pid::NetRom, b"\xffMYNODE")
    );
    let not_a_byte = ax25_send(
        "vhf",
        ax25_datagram("NJ7P", "CQ", &[], Some(0x100)),
        b"hello",
    );
    assert_eq!(
        refused_send(&mut client, not_a_byte).await,
        "PID 256 is not a byte"
    );

    let as_somebody_else = ax25_send("vhf", ax25_datagram("K7ABC", "CQ", &[], None), b"hello");
    assert_eq!(
        refused_send(&mut client, as_somebody_else).await,
        "K7ABC is not an address of port vhf"
    );
    assert!(
        engine.wire.try_recv().is_err(),
        "nothing goes out as somebody else"
    );

    let no_port = ax25_send("uhf", ax25_datagram("NJ7P", "CQ", &[], None), b"");
    assert_eq!(
        refused_send(&mut client, no_port).await,
        "there is no port named \"uhf\"; the ports are vhf, LOCAL"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_arngll_message_for_this_station_reaches_a_subscriber_and_one_is_sent() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let mut heard = hearing(&mut client, vec![packet_api::Datagram::Arngll as i32]).await;

    // A UI frame is not what this subscriber asked for.
    let ui = protocol::ax25::Frame::ui(id("APRS"), id("N7LEM"), &[], Pid::NoLayer3, b"x");
    engine.switch.route_frame(VHF, &ui.encode());

    let us = HamAddr::try_from_callsign("NJ7P").unwrap();
    let them = HamAddr::try_from_callsign("N7LEM").unwrap();
    let data = protocol::arngll::FrameInfo::data(us, them, None).to_vec(b"ham data");
    engine.switch.route_frame(VHF, &data);
    let message = next_message(&mut heard).await;
    assert_eq!(
        message.addressing,
        Some(packet_api::message::Addressing::Arngll(
            packet_api::ArngllDatagram {
                src: Some(ham_address("N7LEM")),
                dst: Some(ham_address("NJ7P")),
                relay: None,
                direction: packet_api::Direction::Unspecified as i32,
            }
        ))
    );
    assert_eq!(message.payload, b"ham data".to_vec());

    // The reply asks for an acknowledgment, and is sent once the
    // far end gives one.
    let sending = tokio::spawn({
        let mut client = client.clone();
        async move { client.send_msg(arngll_send("N7LEM", b"reply")).await }
    });
    let (sent, _, raw) = arngll_on_wire(&engine.wire);
    let ack = protocol::arngll::relay::generate_ack(&sent, &raw).unwrap();
    engine.switch.route_frame(VHF, &ack.to_vec(&[]));
    let reply = sending.await.unwrap().expect("acknowledged").into_inner();
    assert_eq!(
        reply,
        SendMsgReply {
            acknowledged: true,
            tries: 1
        }
    );
    assert_eq!(
        raw.as_ref(),
        &protocol::arngll::FrameInfo::data(them, us, None)
            .with_ack_requested(true)
            .to_vec(b"reply")[..]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_arngll_message_names_its_relay_and_a_send_may_ask_for_no_acknowledgment() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let mut heard = hearing(&mut client, vec![packet_api::Datagram::Arngll as i32]).await;
    let us = HamAddr::try_from_callsign("NJ7P").unwrap();
    let them = HamAddr::try_from_callsign("N7LEM").unwrap();
    let relay = HamAddr::try_from_callsign("W1AW").unwrap();

    // Heard once the relay has sent it on: the message says so.
    let data = protocol::arngll::FrameInfo::data(
        us,
        them,
        Some((relay, protocol::arngll::Direction::Outbound)),
    )
    .to_vec(b"relayed");
    engine.switch.route_frame(VHF, &data);
    let message = next_message(&mut heard).await;
    assert_eq!(
        message.addressing,
        Some(packet_api::message::Addressing::Arngll(
            packet_api::ArngllDatagram {
                src: Some(ham_address("N7LEM")),
                dst: Some(ham_address("NJ7P")),
                relay: Some(ham_address("W1AW")),
                direction: packet_api::Direction::Outbound as i32,
            }
        ))
    );

    // Sent through the relay asking for no acknowledgment: once,
    // toward the relay, and the reply says nobody answered.
    let mut request = arngll_send("N7LEM", b"through");
    if let Some(packet_api::send_msg_request::Addressing::Arngll(arngll)) = &mut request.addressing
    {
        arngll.relay = Some(ham_address("W1AW"));
    }
    request.ack = Some(false);
    let reply = client.send_msg(request).await.unwrap().into_inner();
    assert_eq!(
        reply,
        SendMsgReply {
            acknowledged: false,
            tries: 1
        }
    );
    let (sent, payload, _) = arngll_on_wire(&engine.wire);
    assert_eq!(
        sent.relay(),
        Some((relay, protocol::arngll::Direction::Inbound))
    );
    assert!(!sent.ack_requested());
    assert_eq!(payload, b"through");
    assert!(engine.wire.try_recv().is_err(), "sent once");
}

/// The next ARNGLL frame on the wire, parsed, with its bytes.
fn arngll_on_wire(
    wire: &crossbeam_channel::Receiver<Bytes>,
) -> (protocol::arngll::FrameInfo, Vec<u8>, Bytes) {
    let raw = wire
        .recv_timeout(Duration::from_secs(5))
        .expect("an ARNGLL frame on the wire");
    let (info, payload) = protocol::arngll::FrameInfo::parse(&raw).expect("ARNGLL");
    (info, payload.to_vec(), raw)
}

fn arngll_send(dst: &str, payload: &[u8]) -> SendMsgRequest {
    SendMsgRequest {
        port: "vhf".to_owned(),
        addressing: Some(packet_api::send_msg_request::Addressing::Arngll(
            packet_api::ArngllDatagram {
                src: Some(ham_address("NJ7P")),
                dst: Some(packet_api::HamAddress {
                    address: dst.into(),
                }),
                relay: None,
                direction: packet_api::Direction::Unspecified as i32,
            },
        )),
        payload: payload.to_vec(),
        ack: None,
    }
}

/// The next acknowledgment timeout an ARNGLL send starts: its length,
/// and the trigger that ends it.
async fn started(timers: &mut Started) -> (Duration, tokio::sync::oneshot::Sender<()>) {
    tokio::time::timeout(Duration::from_secs(5), timers.recv())
        .await
        .expect("a timeout started")
        .expect("the service is running")
}

#[tokio::test(flavor = "multi_thread")]
async fn an_arngll_message_to_a_station_is_sent_again_until_acknowledged() {
    let mut engine = arngll_engine(crate::config::PortArngll::default()).await;
    let mut client = client(&engine).await;
    let them = HamAddr::try_from_callsign("N7LEM").unwrap();

    // Unanswered once, answered on the second try: sent, and
    // both frames on the wire asked for the acknowledgment.
    let sending = tokio::spawn({
        let mut client = client.clone();
        async move { client.send_msg(arngll_send("N7LEM", b"hello")).await }
    });
    let (first, payload, raw) = arngll_on_wire(&engine.wire);
    assert!(first.ack_requested());
    assert_eq!(first.dst(), them);
    assert_eq!(payload, b"hello");
    let (after, expire) = started(&mut engine.timers).await;
    assert_eq!(after, Duration::from_millis(3000));
    expire.send(()).unwrap();
    let (again, _, raw_again) = arngll_on_wire(&engine.wire);
    assert_eq!(raw_again, raw, "the same frame goes again");
    let (after, _pending) = started(&mut engine.timers).await;
    assert_eq!(after, Duration::from_millis(3000));
    let ack = protocol::arngll::relay::generate_ack(&again, &raw).unwrap();
    engine.switch.route_frame(VHF, &ack.to_vec(&[]));
    let reply = sending.await.unwrap().expect("acknowledged").into_inner();
    assert_eq!(
        reply,
        SendMsgReply {
            acknowledged: true,
            tries: 2
        }
    );
    assert!(
        engine.wire.try_recv().is_err(),
        "nothing more after the ack"
    );

    // Never answered: four tries, each awaited 3000 ms, then the send
    // fails as unavailable.
    let sending =
        tokio::spawn(async move { client.send_msg(arngll_send("N7LEM", b"anyone?")).await });
    let (_, _, one) = arngll_on_wire(&engine.wire);
    for _ in 1..4 {
        let (after, expire) = started(&mut engine.timers).await;
        assert_eq!(after, Duration::from_millis(3000));
        expire.send(()).unwrap();
        let (_, _, again) = arngll_on_wire(&engine.wire);
        assert_eq!(again, one);
    }
    let (after, expire) = started(&mut engine.timers).await;
    assert_eq!(after, Duration::from_millis(3000));
    expire.send(()).unwrap();
    let failed = sending.await.unwrap().unwrap_err();
    assert_eq!(failed.code(), tonic::Code::Unavailable);
    assert_eq!(
        failed.message(),
        "no acknowledgment from N7LEM after 4 tries"
    );
    assert!(engine.wire.try_recv().is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secured_port_hears_and_acknowledges_what_opens_once_and_nothing_unsecured() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, n7lem) = sharing_with_n7lem(dir.path()).await;
    let mut client = client(&engine).await;
    let mut heard = hearing(&mut client, vec![packet_api::Datagram::Arngll as i32]).await;
    let us = HamAddr::try_from_callsign("NJ7P").unwrap();
    let them = HamAddr::try_from_callsign("N7LEM").unwrap();
    let to_us = protocol::arngll::FrameInfo::data(us, them, None).with_ack_requested(true);

    let first = n7lem.seal(&to_us, b"first").unwrap();
    engine.switch.route_frame(VHF, &first);
    assert_eq!(next_message(&mut heard).await.payload, b"first".to_vec());
    let (ack, _, _) = arngll_on_wire(&engine.wire);
    assert_eq!(
        (ack.frame_type(), ack.ack_crc()),
        (
            protocol::arngll::FrameType::Ack,
            protocol::arngll::relay::acknowledgment(&first)
        )
    );

    // The same again, one unsecured, and one altered: none is heard
    // or acknowledged.
    engine.switch.route_frame(VHF, &first);
    engine.switch.route_frame(VHF, &to_us.to_vec(b"plain"));
    let mut altered = n7lem.seal(&to_us, b"altered").unwrap();
    let at = altered.len() - 1;
    altered[at] ^= 0x01;
    engine.switch.route_frame(VHF, &altered);

    // The replay asks N7LEM for a beacon, so that a station whose
    // counter went back is found again.  The unsecured and altered
    // frames say nothing, and N7LEM is asked once, not once a frame.
    let (asking, asked, _) = arngll_on_wire(&engine.wire);
    assert_eq!(asking.frame_type(), protocol::arngll::FrameType::MacCommand);
    assert!(matches!(
        protocol::arngll::beacon::MacCommand::parse(&asked),
        Ok(protocol::arngll::beacon::MacCommand::BeaconRequest { nonce: Some(_) })
    ));

    let last = n7lem.seal(&to_us, b"last").unwrap();
    engine.switch.route_frame(VHF, &last);
    assert_eq!(next_message(&mut heard).await.payload, b"last".to_vec());
    let (ack, _, _) = arngll_on_wire(&engine.wire);
    assert_eq!(
        ack.ack_crc(),
        protocol::arngll::relay::acknowledgment(&last)
    );
    assert!(engine.wire.try_recv().is_err());
}

/// Send `request` on an engine with the default policy, name its
/// first try's checksum `in_the_name_of` another, and then of
/// `dst`: only the second acknowledges the send, on its second try.
async fn acknowledged_only_in_the_name_of_its_destination(
    request: SendMsgRequest,
    in_the_name_of: &str,
) {
    let mut engine = arngll_engine(crate::config::PortArngll::default()).await;
    let mut client = client(&engine).await;
    let sending = tokio::spawn(async move { client.send_msg(request).await });
    let (sent, _, raw) = arngll_on_wire(&engine.wire);
    let (_, expire) = started(&mut engine.timers).await;
    let acs = protocol::arngll::relay::acknowledgment(&raw);
    let other = protocol::arngll::relay::Ack {
        acs,
        from: HamAddr::try_from_callsign(in_the_name_of).unwrap(),
    };
    engine.switch.route_frame(VHF, &other.frame().to_vec(&[]));
    expire.send(()).expect("still awaiting an acknowledgment");
    let (_, _, again) = arngll_on_wire(&engine.wire);
    assert_eq!(again, raw, "sent again");
    let (_, _pending) = started(&mut engine.timers).await;
    let from_dst = protocol::arngll::relay::Ack {
        acs,
        from: sent.dst(),
    };
    engine
        .switch
        .route_frame(VHF, &from_dst.frame().to_vec(&[]));
    let reply = sending.await.unwrap().expect("acknowledged").into_inner();
    assert_eq!(
        reply,
        SendMsgReply {
            acknowledged: true,
            tries: 2
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ack_in_another_stations_name_does_not_acknowledge_a_send() {
    acknowledged_only_in_the_name_of_its_destination(arngll_send("N7LEM", b"hello"), "W1AW").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_send_through_a_relay_is_acknowledged_in_its_destinations_name() {
    let mut request = arngll_send("N7LEM", b"through");
    if let Some(packet_api::send_msg_request::Addressing::Arngll(arngll)) = &mut request.addressing
    {
        arngll.relay = Some(ham_address("W1AW"));
    }
    acknowledged_only_in_the_name_of_its_destination(request, "W1AW").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secured_port_seals_each_try_anew_and_sends_nothing_it_has_no_key_for() {
    let dir = tempfile::tempdir().unwrap();
    let (mut engine, n7lem) = sharing_with_n7lem(dir.path()).await;
    let mut client = client(&engine).await;

    let sending = tokio::spawn({
        let mut client = client.clone();
        async move { client.send_msg(arngll_send("N7LEM", b"hello")).await }
    });
    let (first, first_payload, first_raw) = arngll_on_wire(&engine.wire);
    let (_, expire) = started(&mut engine.timers).await;
    expire.send(()).unwrap();
    let (again, again_payload, again_raw) = arngll_on_wire(&engine.wire);
    let (_, _pending) = started(&mut engine.timers).await;
    let sealed =
        |info: &protocol::arngll::FrameInfo| info.security().map(|s| (s.key(), s.counter()));
    assert_eq!(
        (sealed(&first), sealed(&again)),
        (
            Some((protocol::arngll::KeyId::Pair, 0)),
            Some((protocol::arngll::KeyId::Pair, 1))
        )
    );
    assert_eq!(
        n7lem.hear(&first, &first_payload, &first_raw),
        Ok(std::borrow::Cow::Borrowed(&b"hello"[..]))
    );
    assert_eq!(
        n7lem.hear(&again, &again_payload, &again_raw),
        Ok(std::borrow::Cow::Borrowed(&b"hello"[..]))
    );
    let ack = protocol::arngll::relay::generate_ack(&again, &again_raw).unwrap();
    engine.switch.route_frame(VHF, &ack.to_vec(&[]));
    let reply = sending.await.unwrap().expect("acknowledged").into_inner();
    assert_eq!(
        reply,
        SendMsgReply {
            acknowledged: true,
            tries: 2
        }
    );
    assert!(engine.wire.try_recv().is_err());

    let refused = client
        .send_msg(arngll_send("W1AW", b"hello"))
        .await
        .unwrap_err();
    assert_eq!(refused.code(), tonic::Code::FailedPrecondition);
    assert_eq!(
        refused.message(),
        "no key is shared with W1AW, and none is named to send with"
    );
    assert!(engine.wire.try_recv().is_err(), "nothing sent");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secured_frame_through_this_port_is_opened_and_sealed_again_for_the_next_station() {
    let dir = tempfile::tempdir().unwrap();
    let first_hop = protocol::arngll::security::Key::new(*b"n7lem-nj7p key!!");
    let second_hop = protocol::arngll::security::Key::new(*b"nj7p-w1aw key!!!");
    let engine = secured_engine(
        crate::config::ArngllSecurity::keyless(dir.path().join("nj7p"))
            .sharing("N7LEM", first_hop.clone())
            .sharing("W1AW", second_hop.clone()),
        crate::config::PortArngll::default(),
    )
    .await;
    let n7lem = crate::security::Port::start(
        crate::config::ArngllSecurity::keyless(dir.path().join("n7lem")).sharing("NJ7P", first_hop),
    )
    .unwrap();
    let w1aw = crate::security::Port::start(
        crate::config::ArngllSecurity::keyless(dir.path().join("w1aw")).sharing("NJ7P", second_hop),
    )
    .unwrap();
    let us = HamAddr::try_from_callsign("NJ7P").unwrap();
    let them = HamAddr::try_from_callsign("N7LEM").unwrap();
    let far = HamAddr::try_from_callsign("W1AW").unwrap();

    let through = n7lem
        .seal(
            &protocol::arngll::FrameInfo::data(
                far,
                them,
                Some((us, protocol::arngll::Direction::Inbound)),
            ),
            b"through",
        )
        .unwrap();
    engine.switch.route_frame(VHF, &through);
    let (onward, payload, raw) = arngll_on_wire(&engine.wire);
    assert_eq!(
        (
            onward.relay(),
            onward.security().map(|s| (s.key(), s.counter()))
        ),
        (
            Some((us, protocol::arngll::Direction::Outbound)),
            Some((protocol::arngll::KeyId::Pair, 0))
        )
    );
    assert_eq!(
        w1aw.hear(&onward, &payload, &raw),
        Ok(std::borrow::Cow::Borrowed(&b"through"[..]))
    );
    assert!(
        engine.wire.try_recv().is_err(),
        "no acknowledgment was asked for"
    );
}

/// An engine whose one port, NJ7P, is a DAMA slave.
async fn dama_engine() -> Engine {
    engine_with_mac(|tx| Arc::new(bare_mac_of("NJ7P", tx).with_dama_slave())).await
}

/// A master's SABM to us, which is a poll.
fn master_sabm(from: &str) -> Bytes {
    protocol::ax25::Frame::command_u(id("NJ7P"), id(from), UnnumberedKind::Sabm, Poll::Poll)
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
fn on_wire(wire: &crossbeam_channel::Receiver<Bytes>) -> protocol::ax25::Frame {
    let raw = wire
        .recv_timeout(Duration::from_secs(5))
        .expect("a frame on the wire");
    protocol::ax25::Addressed::parse(&raw)
        .expect("an AX.25 frame")
        .into_frame(Modulus::Mod8)
        .expect("mod 8")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dama_slave_port_answers_a_master_only_in_the_turn_it_is_given() {
    let engine = dama_engine().await;
    let mut client = client(&engine).await;
    let _listener = client.listen(ax25_listen("NJ7P")).await.unwrap();
    engine.switch.route_frame(VHF, &master_sabm("N7LEM"));
    assert_eq!(
        on_wire(&engine.wire).control(),
        ControlField::U {
            kind: UnnumberedKind::Ua,
            poll_final: PollFinal::Final(Final::Final),
        },
        "the SABM is a poll, and the UA answers it"
    );

    // Data the master sends without polling: the acknowledgment
    // waits for a turn, however long T2 is.
    engine
        .switch
        .route_frame(VHF, &master_data("N7LEM", 0, b"held"));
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
    let mut client = client(&engine).await;
    let _listener = client.listen(ax25_listen("NJ7P")).await.unwrap();
    for master in ["N7LEM", "VK3XX"] {
        engine.switch.route_frame(VHF, &master_sabm(master));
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
    engine
        .switch
        .route_frame(VHF, &master_data("VK3XX", 0, b"held"));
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
#[tokio::test(flavor = "multi_thread")]
async fn a_watcher_sees_frames_received_and_transmitted_and_stations_heard() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let mut watching = monitoring(
        &mut client,
        packet_api::MonitorRequest {
            heard: true,
            frames: true,
            ports: vec!["vhf".to_owned()],
            protocols: vec![],
            stations: vec![],
        },
    )
    .await;

    // A frame received: the monitor has it as it appeared, and
    // the station that sent it was heard, through a digipeater.
    let heard = protocol::ax25::Frame::ui(
        id("APRS"),
        id("N7LEM"),
        &[id("WIDE1-1")],
        Pid::NoLayer3,
        b"x",
    );
    let mut raw = heard.encode().to_vec();
    raw[20] |= 0x80; // WIDE1-1 has repeated it
    engine.switch.route_frame(VHF, &raw);
    let f = monitored_frame(&mut watching, "the frame should be reported").await;
    assert_eq!(
        f,
        packet_api::MonitoredFrame {
            port: "vhf".to_owned(),
            src: Some(packet_api::Station::from(id("N7LEM"))),
            dst: Some(packet_api::Station::from(id("APRS"))),
            via: vec![packet_api::Station::from(id("WIDE1-1"))],
            frame: raw.to_vec(),
            at_unix_ms: f.at_unix_ms,
            transmitted: false,
            protocol: packet_api::FrameProtocol::Ax25 as i32,
            modulus: packet_api::Modulus::Unspecified as i32,
            control: Some(packet_api::Ax25Control {
                frame: Some(packet_api::ax25_control::Frame::Unnumbered(
                    packet_api::UnnumberedControl {
                        kind: packet_api::UnnumberedKind::Ui as i32,
                        poll_final: packet_api::PollFinal::NoPoll as i32,
                    }
                )),
            }),
            pid: Some(0xF0),
            info: b"x".to_vec(),
            via_repeated: vec![true],
        }
    );
    let h = heard_station(&mut watching).await;
    assert_eq!(h.station, Some(packet_api::Station::from(id("N7LEM"))));
    assert_eq!(h.port, "vhf");
    assert!(h.digipeated, "it reached us through WIDE1-1");

    // A frame transmitted: reported as ours.
    let cq = ax25_send("vhf", ax25_datagram("NJ7P", "CQ", &[], None), b"hello");
    client.send_msg(cq).await.unwrap();
    let f = monitored_frame(&mut watching, "the transmitted frame should be reported").await;
    assert!(f.transmitted);
    assert_eq!(f.src, Some(packet_api::Station::from(id("NJ7P"))));
    assert_eq!(f.dst, Some(packet_api::Station::from(id("CQ"))));
    assert_eq!(
        f.frame,
        protocol::ax25::Frame::ui(id("CQ"), id("NJ7P"), &[], Pid::NoLayer3, b"hello").encode()
    );
}

fn every_frame() -> packet_api::MonitorRequest {
    packet_api::MonitorRequest {
        heard: false,
        frames: true,
        ports: vec![],
        protocols: vec![],
        stations: vec![],
    }
}

fn modulus(f: &packet_api::MonitoredFrame) -> (bool, packet_api::Modulus) {
    (
        f.transmitted,
        packet_api::Modulus::try_from(f.modulus).unwrap(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watcher_is_told_the_modulus_of_the_frames_on_the_engines_links() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let _listener = listening(&mut client, ax25_listen("NJ7P")).await;
    let mut watching = monitoring(&mut client, every_frame()).await;

    let sabme = protocol::ax25::Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        UnnumberedKind::Sabme,
        Poll::Poll,
    );
    engine.switch.route_frame(VHF, &sabme.encode());
    assert_eq!(
        modulus(&monitored_frame(&mut watching, "the SABME should be reported").await),
        (false, packet_api::Modulus::Unspecified)
    );
    assert_eq!(
        modulus(&monitored_frame(&mut watching, "the UA should be reported").await),
        (true, packet_api::Modulus::Mod128)
    );

    let i = protocol::ax25::Frame::command_i(
        id("NJ7P"),
        id("N7LEM"),
        Seq::zero(Modulus::Mod128),
        Seq::zero(Modulus::Mod128),
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::from_static(b"HI THERE"),
    );
    engine.switch.route_frame(VHF, &i.encode());
    let f = monitored_frame(&mut watching, "the I frame should be reported").await;
    assert_eq!(f.frame, i.encode());
    assert_eq!(modulus(&f), (false, packet_api::Modulus::Mod128));

    let ui = protocol::ax25::Frame::ui(id("APRS"), id("W1AW"), &[], Pid::NoLayer3, b"x");
    engine.switch.route_frame(VHF, &ui.encode());
    loop {
        let f = monitored_frame(&mut watching, "the UI frame should be reported").await;
        if f.frame == ui.encode() {
            assert_eq!(modulus(&f), (false, packet_api::Modulus::Unspecified));
            break;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watcher_filtered_to_a_station_sees_only_that_stations_frames() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let mut watching = monitoring(
        &mut client,
        packet_api::MonitorRequest {
            heard: false,
            frames: true,
            ports: vec![],
            protocols: vec![],
            stations: vec![packet_api::Station::from(id("W1AW"))],
        },
    )
    .await;

    let other = protocol::ax25::Frame::ui(id("APRS"), id("N7LEM"), &[], Pid::NoLayer3, b"not");
    engine.switch.route_frame(VHF, &other.encode());
    let wanted = protocol::ax25::Frame::ui(id("W1AW"), id("N7LEM"), &[], Pid::NoLayer3, b"yes");
    engine.switch.route_frame(VHF, &wanted.encode());
    let event = arriving(
        &mut watching,
        "the frame to W1AW should be reported",
        "an event",
    )
    .await;
    let Some(packet_api::event::Event::Frame(f)) = event.event else {
        panic!("expected Frame, got {:?}", event.event);
    };
    assert_eq!(
        f.frame,
        wanted.encode(),
        "the frame for nobody named was not reported"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_circuit_whose_client_went_away_is_no_longer_reported() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let (to_engine, circuit) = accepted_circuit(&engine, &mut client).await;
    let status = client.status(StatusRequest {}).await.unwrap().into_inner();
    assert_eq!(status.circuits.len(), 1, "the circuit is up");

    // The client goes away without a word: both halves of the RPC
    // are dropped.
    drop(to_engine);
    drop(circuit);

    // The engine ends the link, and forgets the circuit.
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Disc));
    let forgotten = async {
        loop {
            let status = client.status(StatusRequest {}).await.unwrap().into_inner();
            if status.circuits.is_empty() {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let status = tokio::time::timeout(Duration::from_secs(5), forgotten)
        .await
        .expect("a circuit whose client is gone should leave Status");
    assert_eq!(status.circuits.len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_accept_that_is_given_up_leaves_the_next_call_for_the_next_accept() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let listener = listening(&mut client, ax25_listen("NJ7P")).await;

    // An Accept waits for a call that does not come, and the client
    // gives up on it.
    let (to_engine, from_client) = tokio::sync::mpsc::channel(1);
    to_engine.send(take(listener)).await.unwrap();
    let given_up = tokio::time::timeout(
        Duration::from_millis(200),
        client.accept(tokio_stream::wrappers::ReceiverStream::new(from_client)),
    )
    .await;
    assert!(given_up.is_err(), "no call has come, so the accept waits");
    drop(to_engine);
    // The give-up reaches the engine as a stream reset, a moment
    // after the client drops it.  A call in that moment is a real
    // race; this spec is about a call that comes after.
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Now a call comes and speaks.  Nobody is accepting, so it
    // waits in the backlog; the accept that was given up must not
    // take it.
    engine.switch.route_frame(VHF, &sabm());
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Ua));
    engine
        .switch
        .route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod8));
    let status = status_when(&mut client, |status| {
        status.listeners.first().is_some_and(|l| l.pending == 1)
    })
    .await;
    assert_eq!(status.listeners.len(), 1);
    assert_eq!(
        status.listeners[0].pending, 1,
        "the call is still waiting to be taken"
    );

    // A fresh Accept takes it.
    let (_to_engine, mut circuit) = accepting(
        &mut client,
        listener,
        1,
        "the fresh accept should return the waiting call",
    )
    .await;
    established(&mut circuit).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn accepting_on_a_listener_that_does_not_exist_fails_as_no_such_listener() {
    let engine = engine().await;
    let mut client = client(&engine).await;

    let (_to_engine, mut circuit) = accepting(
        &mut client,
        999,
        4,
        "an unknown listener must be refused, not waited on",
    )
    .await;
    let first = arriving(&mut circuit, "Failed should arrive at once", "Failed").await;
    let Some(packet_api::from_engine::Message::Failed(failed)) = first.message else {
        panic!("expected Failed, got {:?}", first.message);
    };
    assert_eq!(failed.reason, FailureReason::NoSuchListener as i32);
    assert_eq!(failed.detail, "no such listener: 999");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_on_a_protocol_the_engine_does_not_speak_fails_as_not_supported() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let (_to_engine, mut circuit) = dialing(&mut client, netrom_endpoint("W1AW", "N7LEM"), 1).await;
    let first = arriving(&mut circuit, "Failed should arrive at once", "Failed").await;
    let Some(packet_api::from_engine::Message::Failed(failed)) = first.message else {
        panic!("expected Failed, got {:?}", first.message);
    };
    assert_eq!(failed.reason, FailureReason::NotSupported as i32);
    assert_eq!(failed.detail, "this node does no NET/ROM");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_the_peer_refuses_fails_as_refused() {
    let engine = engine().await;
    let mut client = client(&engine).await;

    // The XID first; the peer says DM, which is a station with no
    // link, so the tentative SABME follows; DM again, and once T1 has
    // run out the SABM; DM a third time, and that is the peer refusing
    // the link.  Connect answers only once the link has, so the peer
    // is a thread.
    let peer = {
        let wire = engine.wire.clone();
        let switch = engine.switch.clone();
        std::thread::spawn(move || {
            for kind in [
                UnnumberedKind::Xid,
                UnnumberedKind::Sabme,
                UnnumberedKind::Sabm,
            ] {
                wait_for(
                    &wire,
                    |f| matches!(f.control(), ControlField::U { kind: k, .. } if k == kind),
                );
                switch.route_frame(
                    VHF,
                    &protocol::ax25::Frame::response_u(
                        id("NJ7P"),
                        id("W1AW"),
                        UnnumberedKind::Dm,
                        urf_protocol::ax25::Final::Final,
                    )
                    .encode(),
                );
            }
        })
    };
    let (_to_engine, mut circuit) = connect_ax25(&mut client, "W1AW", "NJ7P", None).await;
    peer.join().unwrap();
    let first = arriving(
        &mut circuit,
        "Failed should arrive once the peer has refused",
        "Failed",
    )
    .await;
    let Some(packet_api::from_engine::Message::Failed(failed)) = first.message else {
        panic!("expected Failed, got {:?}", first.message);
    };
    assert_eq!(failed.reason, FailureReason::Refused as i32);
    assert_eq!(failed.detail, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_to_a_station_already_linked_with_a_session_fails_as_already_linked() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let (_to_engine, _circuit) = accepted_circuit(&engine, &mut client).await;

    // N7LEM is linked to NJ7P and a session is on the link; a
    // call out to N7LEM as NJ7P would be a second session on it.
    let (_to_peer, mut second) = connect_ax25(&mut client, "N7LEM", "NJ7P", None).await;
    let first = arriving(&mut second, "Failed should arrive at once", "Failed").await;
    let Some(packet_api::from_engine::Message::Failed(failed)) = first.message else {
        panic!("expected Failed, got {:?}", first.message);
    };
    assert_eq!(failed.reason, FailureReason::AlreadyLinked as i32);
    assert_eq!(failed.detail, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_says_disconnect_hears_close() {
    let engine = engine().await;
    let mut client = client(&engine).await;
    let (to_engine, mut circuit) = accepted_circuit(&engine, &mut client).await;

    to_engine
        .send(Inbound {
            message: Some(packet_api::inbound::Message::Disconnect(
                packet_api::Disconnect {},
            )),
        })
        .await
        .unwrap();

    // The link sends DISC, the peer answers UA, and the client is
    // told the circuit closed normally.
    wait_for(&engine.wire, unnumbered(UnnumberedKind::Disc));
    engine.switch.route_frame(
        VHF,
        &protocol::ax25::Frame::response_u(
            id("NJ7P"),
            id("N7LEM"),
            UnnumberedKind::Ua,
            urf_protocol::ax25::Final::Final,
        )
        .encode(),
    );
    let last = arriving(&mut circuit, "Close should arrive", "Close").await;
    let Some(packet_api::from_engine::Message::Close(close)) = last.message else {
        panic!("expected Close, got {:?}", last.message);
    };
    assert_eq!(close.reason, packet_api::CloseReason::Normal as i32);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ports_the_engine_offers_are_reported() {
    let engine = engine().await;
    let mut client = client(&engine).await;

    let ports = client.ports(PortsRequest {}).await.unwrap().into_inner();
    assert_eq!(
        ports.ports,
        [
            packet_api::Port {
                name: "vhf".into(),
                station: Some(packet_api::Station::from(id("NJ7P"))),
                modem: "tw".into(),
                channel: "2m".into(),
            },
            // The loopback is a port a caller reaches the station
            // over, so it is one the engine offers.  No modem and
            // no channel: nothing is transmitted on it.
            packet_api::Port {
                name: "LOCAL".into(),
                station: Some(packet_api::Station::from(id("NJ7P"))),
                modem: String::new(),
                channel: String::new(),
            }
        ]
    );
}
