// SPDX-License-Identifier: ISC

//! What the integration tests share: processes on the ether, ports,
//! logs, and a client of the session interface.

#![allow(dead_code, unused_imports)]

use std::path::PathBuf;
use std::time::Duration;

use packet_api::v1;
use packet_api::v1::packet_client::PacketClient;
use packet_api::v1::station_client::StationClient;
use protocol::ax25::{CommandResponse, Frame};
use tokio_stream::StreamExt;
use urf_protocol::ax25::{ControlField, Modulus, UnnumberedKind};

pub use urf::dial;

pub use testkit::packetd::{Address, Ether, Packetd, Station};
pub use testkit::{
    ChildGuard, LogDir, SerialLine, Telnet, free_ports, log_dir, log_says, plain, socket_at, spawn,
    tail, tried, tried_async, until, until_async, wait_for_port, wait_for_socket, write_file,
};

pub struct Client {
    pub packet: PacketClient<tonic::transport::Channel>,
    pub station: StationClient<tonic::transport::Channel>,
}

/// A client of the session interface at `sessions`.
pub async fn client_at(sessions: &str) -> Client {
    let channel = dial::dial(sessions).await.unwrap();
    let mut packet = PacketClient::new(channel.clone());
    packet.register(v1::RegisterRequest { resume: None }).await.expect("registered");
    Client { packet, station: StationClient::new(channel) }
}

/// The frames one station saw, in the order they went by.
pub async fn watch(sessions: &str) -> tokio::sync::mpsc::Receiver<v1::Observed> {
    let mut client = client_at(sessions).await;
    let mut events = client
        .packet
        .monitor(v1::MonitorRequest { heard: false, frames: true, ports: vec![], filter: None })
        .await
        .expect("the monitor should take a subscription")
        .into_inner();
    let (tx, rx) = tokio::sync::mpsc::channel(256);
    tokio::spawn(async move {
        let _client = client;
        while let Ok(Some(event)) = events.message().await {
            if let Some(v1::monitor_event::Event::Observed(observed)) = event.event
                && tx.send(*observed).await.is_err()
            {
                return;
            }
        }
    });
    rx
}

/// Every frame the monitor reported, parsed at `modulus`.
pub fn parsed(seen: &[v1::Observed], modulus: Modulus) -> std::vec::Vec<Frame> {
    seen.iter().filter_map(|f| Frame::parse_with_modulus(&f.raw, modulus).ok()).collect()
}

/// The unnumbered frames in order, as the monitor saw them, each with
/// whether it was a command.
pub fn unnumbered(seen: &[v1::Observed]) -> std::vec::Vec<(UnnumberedKind, bool)> {
    parsed(seen, Modulus::Mod8)
        .iter()
        .filter_map(|f| match f.control() {
            ControlField::U { kind, .. } => {
                Some((kind, f.command_response() == CommandResponse::Command))
            }
            _ => None,
        })
        .collect()
}

/// The binaries cargo built for these tests: `packetd`, `ether` and
/// `call`, beside each other.
pub fn bins() -> testkit::packetd::Bins {
    let packetd = std::path::Path::new(env!("CARGO_BIN_EXE_packetd"));
    testkit::packetd::Bins::at(packetd.parent().expect("a directory").to_path_buf())
}

/// The station `call` names, as the session interface carries it.
pub fn station(call: &str) -> v1::ax25::Address {
    v1::ax25::Address::from(urf::types::station::Id::try_from(call).unwrap())
}

pub fn ax25_listen(call: &str) -> v1::listen_request::Protocol {
    v1::listen_request::Protocol::Ax25(v1::ax25::Listen {
        address: Some(station(call)),
        ports: vec![],
        options: None,
    })
}

pub fn rose_listen() -> v1::listen_request::Protocol {
    v1::listen_request::Protocol::Rose(v1::rose::Listen {
        address: None,
        callsign: None,
        options: None,
    })
}

/// A listener the node at `sessions` has taken, its first circuit
/// not yet accepted.  It is registered before the caller starts, so
/// the call cannot beat it and be refused.
pub struct Listening {
    client: Client,
    calls: tonic::Streaming<v1::CallsEvent>,
}

/// The circuit a listener took: what the engine said establishing
/// it, its messages, and the way to send on it.
pub struct Taken {
    pub established: v1::Established,
    pub circuit: tonic::Streaming<v1::CircuitEvent>,
    pub to_engine: tokio::sync::mpsc::Sender<v1::AttachUp>,
    client: Client,
}

pub fn data_of(event: &v1::CircuitEvent) -> Option<&[u8]> {
    match &event.event {
        Some(v1::circuit_event::Event::Data(data)) => Some(data),
        _ => None,
    }
}

pub fn is_closed(event: &v1::CircuitEvent) -> bool {
    matches!(event.event, Some(v1::circuit_event::Event::Closed(_)))
}

/// Listen as `protocol` says on the node at `sessions`, with the
/// engine's default backlog.
pub async fn listening(sessions: &str, protocol: v1::listen_request::Protocol) -> Listening {
    listening_backlog(sessions, protocol, None).await
}

/// Listen as `protocol` says on the node at `sessions`.
pub async fn listening_backlog(
    sessions: &str,
    protocol: v1::listen_request::Protocol,
    backlog: Option<u32>,
) -> Listening {
    let mut client = client_at(sessions).await;
    let listener = client
        .packet
        .listen(v1::ListenRequest {
            r#type: v1::SocketType::Stream.into(),
            protocol: Some(protocol),
            backlog,
            hold: Some(prost_types::Duration { seconds: 300, nanos: 0 }),
        })
        .await
        .unwrap()
        .into_inner()
        .listener;
    let calls = client.packet.calls(v1::CallsRequest { listener }).await.unwrap().into_inner();
    Listening { client, calls }
}

/// The session daemon's node as the engine sees it: a NET/ROM listener
/// at the node's own callsign, advertising no alias.  A node nothing
/// answers at announces nothing (ukza-4y8), so a station that is to be
/// heard in NODES holds one of these for as long as it is.
pub async fn node_answering(sessions: &str, call: &str) -> Listening {
    listening(
        sessions,
        v1::listen_request::Protocol::Netrom(v1::netrom::Listen {
            address: Some(station(call)),
            advertise: vec![],
            options: None,
        }),
    )
    .await
}

/// A NET/ROM listener for `call`, advertised as `alias`.
pub fn netrom_listen(call: &str, alias: &str) -> v1::listen_request::Protocol {
    v1::listen_request::Protocol::Netrom(v1::netrom::Listen {
        address: Some(station(call)),
        advertise: vec![v1::netrom::Advertisement {
            alias: Some(v1::netrom::Alias { alias: alias.into() }),
            quality: 255,
        }],
        options: None,
    })
}

pub async fn attached(
    client: &mut Client,
    circuit: v1::Circuit,
) -> (tokio::sync::mpsc::Sender<v1::AttachUp>, tonic::Streaming<v1::CircuitEvent>) {
    let (to_engine, from_us) = tokio::sync::mpsc::channel(4);
    to_engine
        .send(v1::AttachUp {
            message: Some(v1::attach_up::Message::Attach(v1::Attach {
                circuit: Some(circuit),
                read: 0,
            })),
        })
        .await
        .unwrap();
    let mut events = client
        .packet
        .attach(tokio_stream::wrappers::ReceiverStream::new(from_us))
        .await
        .unwrap()
        .into_inner();
    let first = events.message().await.unwrap().expect("Attached");
    assert!(
        matches!(first.event, Some(v1::circuit_event::Event::Attached(_))),
        "expected Attached, got {:?}",
        first.event
    );
    (to_engine, events)
}

pub async fn connected(
    sessions: &str,
    protocol: v1::connect_request::Protocol,
) -> (tonic::Streaming<v1::CircuitEvent>, tokio::sync::mpsc::Sender<v1::AttachUp>, Client) {
    let mut client = client_at(sessions).await;
    let circuit = client
        .packet
        .connect(v1::ConnectRequest {
            r#type: v1::SocketType::Stream.into(),
            protocol: Some(protocol),
        })
        .await
        .unwrap()
        .into_inner()
        .circuit
        .unwrap();
    let (to_engine, mut events) = attached(&mut client, circuit).await;
    let first = events.message().await.unwrap().expect("Established or ConnectFailed");
    assert!(
        matches!(first.event, Some(v1::circuit_event::Event::Established(_))),
        "expected Established, got {:?}",
        first.event
    );
    (events, to_engine, client)
}

impl Listening {
    /// Take the first circuit, once the engine establishes it.
    pub async fn accept(mut self) -> Taken {
        let held = loop {
            let event = self.calls.message().await.unwrap().expect("a call held");
            if let Some(v1::calls_event::Event::Held(held)) = event.event {
                break held;
            }
        };
        let circuit = held.circuit.expect("a circuit");
        let established = self
            .client
            .packet
            .accept(v1::AcceptRequest { circuit: Some(circuit.clone()), options: None })
            .await
            .unwrap()
            .into_inner()
            .established
            .expect("Established");
        let (to_engine, circuit) = attached(&mut self.client, circuit).await;
        Taken { established, circuit, to_engine, client: self.client }
    }

    pub async fn answer_all(mut self) {
        let mut answered = Vec::new();
        while let Ok(Some(event)) = self.calls.message().await {
            let Some(v1::calls_event::Event::Held(held)) = event.event else { continue };
            let circuit = held.circuit.expect("a circuit");
            self.client
                .packet
                .accept(v1::AcceptRequest { circuit: Some(circuit.clone()), options: None })
                .await
                .unwrap();
            answered.push(attached(&mut self.client, circuit).await);
        }
    }
}

impl Taken {
    pub async fn connect(
        &mut self,
        protocol: v1::connect_request::Protocol,
    ) -> (tokio::sync::mpsc::Sender<v1::AttachUp>, tonic::Streaming<v1::CircuitEvent>) {
        let circuit = self
            .client
            .packet
            .connect(v1::ConnectRequest {
                r#type: v1::SocketType::Stream.into(),
                protocol: Some(protocol),
            })
            .await
            .unwrap()
            .into_inner()
            .circuit
            .unwrap();
        attached(&mut self.client, circuit).await
    }

    /// A line of text down the circuit.
    pub async fn say(&mut self, text: &str) {
        self.to_engine
            .send(v1::AttachUp {
                message: Some(v1::attach_up::Message::Data(format!("{text}\r").into_bytes())),
            })
            .await
            .unwrap();
    }

    pub async fn hang_up(&mut self) {
        self.to_engine
            .send(v1::AttachUp {
                message: Some(v1::attach_up::Message::Disconnect(v1::Disconnect {})),
            })
            .await
            .unwrap();
    }

    pub async fn read_to_end(&mut self) -> Vec<u8> {
        let mut heard = Vec::new();
        while let Some(Ok(event)) = self.circuit.next().await {
            if let Some(data) = data_of(&event) {
                heard.extend(data);
            }
            if is_closed(&event) {
                break;
            }
        }
        heard
    }

    pub fn remote(&self) -> Option<v1::ax25::Address> {
        match &self.established.protocol {
            Some(v1::established::Protocol::Ax25(ax25)) => ax25.remote.clone(),
            Some(v1::established::Protocol::Netrom(netrom)) => {
                netrom.remote.as_ref().and_then(|r| r.node.clone())
            }
            Some(v1::established::Protocol::Rose(rose)) => {
                rose.remote.as_ref().and_then(|r| r.callsign.clone())
            }
            None => None,
        }
    }

    pub fn user(&self) -> Option<v1::ax25::Address> {
        match &self.established.protocol {
            Some(v1::established::Protocol::Netrom(netrom)) => {
                netrom.remote.as_ref().and_then(|r| r.user.clone())
            }
            Some(v1::established::Protocol::Rose(rose)) => {
                rose.remote.as_ref().and_then(|r| r.callsign.clone())
            }
            _ => None,
        }
    }
}

/// Answer the first circuit `listening` takes with `greeting` and end
/// the request stream at once, as a service that says its piece and
/// hangs up.  The engine owes the greeting to the far end before it
/// takes the link down (ukza-7fy.10, ukza-7fy.11).
pub async fn say_and_hang_up(listening: Listening, greeting: &str) {
    let mut taken = listening.accept().await;
    taken.say(greeting).await;
    taken.hang_up().await;
    // Read until the engine closes the circuit, so the RPC is not
    // reset before it can.
    taken.read_to_end().await;
}

/// Answer the first circuit `listening` takes with `greeting` and then
/// hold it open until the far end hangs up, saying whether it did.
///
/// The other way round from [`say_and_hang_up`]: this is the listener a
/// test wants when the question is what the peer's disconnect does.
/// True if the circuit ended because the peer closed it, false if the
/// stream ran out any other way.
pub async fn greet_and_wait(listening: Listening, greeting: &str) -> bool {
    let mut taken = listening.accept().await;
    taken.say(greeting).await;
    while let Some(Ok(event)) = taken.circuit.next().await {
        if is_closed(&event) {
            return true;
        }
    }
    false
}

/// Wait for the caller to say something, answer with `greeting`, and
/// end the request stream at once.
///
/// A listener may greet a caller the moment the connection arrives
/// (ukza-7fy.14), but a test about what happens to the greeting wants
/// the caller established first, or a lossy channel will still be
/// retrying its SABM when the link comes down.
pub async fn hear_then_say_and_hang_up(listening: Listening, greeting: &str) {
    let mut taken = listening.accept().await;
    while let Some(Ok(event)) = taken.circuit.next().await {
        if data_of(&event).is_some() {
            break;
        }
    }
    taken.say(greeting).await;
    taken.hang_up().await;
    taken.read_to_end().await;
}

pub fn ended_normally(output: &str) -> bool {
    output.contains("the call ended: Disconnected") || output.contains("the call ended: Shutdown")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Ax25,
    Netrom,
    Rose,
}

fn protocol_of(established: &v1::Established) -> Option<Protocol> {
    match established.protocol {
        Some(v1::established::Protocol::Ax25(_)) => Some(Protocol::Ax25),
        Some(v1::established::Protocol::Netrom(_)) => Some(Protocol::Netrom),
        Some(v1::established::Protocol::Rose(_)) => Some(Protocol::Rose),
        None => None,
    }
}

/// Answer the first NET/ROM circuit `listening` takes with `greeting`,
/// hear `hears` from the caller, and stay until it hangs up.
pub async fn serve_netrom(listening: Listening, greeting: &str, hears: &str, user: &str) {
    serve_circuit(listening, greeting, hears, Protocol::Netrom, None, Some(station(user))).await;
}

/// Answer the first circuit `listening` takes, which must be over
/// `protocol` on `port` (none for a circuit this node placed), with
/// `greeting`, and stay until the caller hangs up.
///
/// `hears` is what the caller sends, which is the other half of the
/// exchange and the caller's own `--send`: a listener told only what
/// to say would fail on a caller that says something else without
/// naming the text as the reason (ukza-cv4).
pub async fn serve_circuit(
    listening: Listening,
    greeting: &str,
    hears: &str,
    protocol: Protocol,
    port: Option<&str>,
    user: Option<v1::ax25::Address>,
) {
    let mut taken = listening.accept().await;
    assert_eq!(protocol_of(&taken.established), Some(protocol));
    if let Some(v1::established::Protocol::Ax25(ax25)) = &taken.established.protocol {
        assert_eq!(Some(ax25.port.as_str()), port);
    }
    assert_eq!(taken.user(), user, "the operator behind the circuit");
    taken.say(greeting).await;
    // Stay until the caller hangs up, as a session daemon would: a
    // session that ends brings its circuit down, greeting or not.
    let heard = taken.read_to_end().await;
    let heard = String::from_utf8_lossy(&heard).into_owned();
    assert!(
        heard.contains(hears),
        "the caller's text did not arrive: wanted {hears:?}, heard {heard:?}"
    );
}

// ---------------------------------------------------------------------------
// LinBPQ
// ---------------------------------------------------------------------------

/// Where a built LinBPQ lives.
///
/// The tests that need one are `#[ignore]`d, so reaching here means
/// somebody asked for them to run: a missing or unbuilt LINBPQ_BIN is
/// then a failure to report rather than a reason to do nothing
/// quietly.  A test that decides for itself not to run still reports
/// that it passed, which is how the whole suite went unrun and a
/// broken test in it unnoticed (usrv-861).
pub fn linbpq_bin() -> PathBuf {
    let dir =
        PathBuf::from(std::env::var_os("LINBPQ_BIN").unwrap_or_else(|| {
            panic!("LINBPQ_BIN is not set; run these through tools/interop.sh")
        }));
    assert!(
        dir.join("linbpq").is_file(),
        "LINBPQ_BIN={} holds no built linbpq; run tools/interop.sh",
        dir.display()
    );
    dir
}

/// LinBPQ with one AXIP port to packetd and a telnet port to drive it.
///
/// Every global here is one LinBPQ refuses to start without.  The
/// AXIP port maps packetd's callsign to the UDP address its `axinetd`
/// listens on, which is how LinBPQ answers it.  `B` on that entry
/// and `BROADCAST NODES` are what send its NODES broadcasts there:
/// a broadcast has no station to resolve to an address, so AXIP
/// needs telling where one goes.
pub fn bpq_config(
    nodecall: &str,
    alias: &str,
    peers: &[(&str, u16)],
    udp: u16,
    telnet: u16,
    digipeat: bool,
) -> String {
    let digiflag = u8::from(digipeat);
    let maps: String =
        peers.iter().map(|(call, at)| format!("  MAP {call} 127.0.0.1 UDP {at} B\n")).collect();
    format!(
        r#"; LinBPQ against packetd, over AXIP in UDP.
LOCATOR=IO91
NODECALL={nodecall}
NODEALIAS={alias}
OBSINIT=5
OBSMIN=4
NODESINTERVAL=1
L3TIMETOLIVE=25
L4RETRIES=3
L4TIMEOUT=60
PACLEN=236
T3=180
IDLETIME=900
BBS=0
NODE=1
MAXLINKS=64
MAXNODES=200
MAXROUTES=100
MAXCIRCUITS=64
IDINTERVAL=0
MINQUAL=10
HIDENODES=0
L4DELAY=10
L4WINDOW=4
BTINTERVAL=0
ENABLE_LINKED=0
FULL_CTEXT=0
IDMSG:
LinBPQ under test
***
INFOMSG:
LinBPQ under test
***
CTEXT:
LinBPQ node here
***

PORT
 PORTNUM=1
 ID=AXIP
 TYPE=EXTERNAL
 DLLNAME=BPQAXIP
 QUALITY=192
 MAXFRAME=4
 FRACK=5000
 RESPTIME=1000
 RETRIES=10
 PACLEN=236
 CHANNEL=A
 DIGIFLAG={digiflag}
 CONFIG
  UDP {udp}
  BROADCAST NODES
{maps}ENDPORT

PORT
 PORTNUM=2
 ID=Telnet
 TYPE=EXTERNAL
 DLLNAME=TELNET
 CONFIG
  TCPPORT={telnet}
  FBBPORT=0
  HTTPPORT=0
  LOGGING=1
  DisconnectOnClose=1
  CMS=0
  USER=test,test,VK3XX-1,,SYSOP
ENDPORT
"#
    )
}

/// The operator's session on LinBPQ's node, over its telnet port:
/// the login, then commands at the node prompt, which is how a call
/// is placed from LinBPQ's side.  The conversation is [`Telnet`]'s.
pub struct Node {
    telnet: Telnet,
    /// The port to log in on again if LinBPQ drops the session.
    port: u16,
}

impl Node {
    /// Log in and wait for the node prompt.
    pub fn login(port: u16) -> Self {
        let mut telnet = Telnet::connect(port, Duration::from_secs(10));
        telnet.expect("user:", Duration::from_secs(10));
        telnet.say("test");
        telnet.expect("password:", Duration::from_secs(10));
        telnet.say("test");
        // The node prompt comes with the answer to the first command,
        // so the login is over once the server says who it is.
        telnet.expect("Telnet Server", Duration::from_secs(10));
        Self { telnet, port }
    }

    /// A line to the node, as an operator types it.
    ///
    /// LinBPQ may have dropped the session -- it closes the operator's
    /// socket when a session it was serving ends, and it will end one
    /// of its own accord -- so an operator who finds the line dead logs
    /// in again and says it, which is what one would do.  Reported, so
    /// that a test whose failure follows a reconnection can be read
    /// (ukza-7fy.29).
    pub fn say(&mut self, line: &str) {
        if self.telnet.try_say(line).is_err() {
            eprintln!("LinBPQ dropped the operator's session; logging in again");
            *self = Self::login(self.port);
            self.telnet.say(line);
        }
    }

    /// Read until `needle` arrives, or fail showing what did instead.
    pub fn expect(&mut self, needle: &str, within: Duration) -> String {
        self.telnet.expect(needle, within)
    }

    /// [`expect`](Self::expect), with the failure given back rather
    /// than raised.
    pub fn try_expect(&mut self, needle: &str, within: Duration) -> Result<String, String> {
        self.telnet.try_expect(needle, within)
    }
}

/// Wait for the caller's first text, so the circuit is up both ways,
/// then say every line back to back and hang up.  What the caller
/// hears must be these lines, once each and in this order, whatever
/// the channel did to the frames.
pub async fn say_lines_and_hang_up(listening: Listening, lines: Vec<String>) {
    let mut taken = listening.accept().await;
    while let Some(Ok(event)) = taken.circuit.next().await {
        if data_of(&event).is_some() {
            break;
        }
    }
    for line in &lines {
        taken.say(line).await;
    }
    taken.hang_up().await;
    taken.read_to_end().await;
}
