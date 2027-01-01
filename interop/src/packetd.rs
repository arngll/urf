// SPDX-License-Identifier: ISC

//! What the integration tests share: processes on the ether, ports,
//! logs, and a client of the session interface.

use std::time::Duration;

use urf::monitor::wire::{Event, Observed, Watch, Watched};
use urf::monitor::{self, Frame};
use urf::netrom::Alias;
use urf::netrom::routing::Quality;
use urf::packet::calls::{self, Ax25, Bind, Rose};
use urf::packet::wire::Settings;
use urf::packet::{Arrival, Calls, Circuit, Closed, Endpoint, Handle, Received};
use urf::rose::wire as x25;
use urf::{ax25, flexnet, netrom, port, rose, station};
use urf_protocol::ax25::{ControlField, PollFinal, UnnumberedKind};

pub mod digipeat;

pub use urf::dial;

pub use testkit::ipmodemd;
pub use testkit::linbpq::{Node, bpq_config, linbpq_bin};
pub use testkit::packetd::{Address, Ether, Inp3, Netrom, Packetd, Station};
pub use testkit::{
    ChildGuard, LogDir, SerialLine, Telnet, free_ports, log_dir, log_says, plain, socket_at, spawn,
    tail, tried, tried_async, until, until_async, wait_for_port, wait_for_socket, write_file,
};

pub const LONG_TIMERS: &str = "t1 \"60s\"\nt2 \"30s\"";
pub const TIMERS_FOR_TWO_XID_WAITS: &str = "t1 \"30s\"\nt2 \"20s\"";

/// A client of the session interface at `client_socket`.
pub async fn client_at(client_socket: &str) -> Handle {
    let channel = dial::dial(&client_socket.parse().unwrap()).await.unwrap();
    Handle::register(channel).await.expect("registered")
}

/// The frames one station saw, in the order they went by.
pub async fn watch(client_socket: &str) -> tokio::sync::mpsc::Receiver<Observed> {
    let client = client_at(client_socket).await;
    let every_frame = Watch {
        watched: Watched::Frames,
        ports: vec![],
        directions: vec![],
        ax25: None,
        arngll: None,
    };
    let mut events =
        client.monitor(every_frame).await.expect("the monitor should take a subscription");
    let (tx, rx) = tokio::sync::mpsc::channel(256);
    tokio::spawn(async move {
        let _client = client;
        while let Some(event) = events.next().await {
            if let Event::Observed(seen) = event
                && tx.send(*seen).await.is_err()
            {
                break;
            }
        }
    });
    rx
}

/// Every AX.25 frame the monitor reported.
pub fn ax25_frames(seen: &[Observed]) -> std::vec::Vec<Frame> {
    seen.iter()
        .filter_map(|seen| match &seen.frame {
            monitor::wire::Frame::Ax25(seen) => Some(seen.frame.clone()),
            monitor::wire::Frame::Arngll(_) | monitor::wire::Frame::Undecodable => None,
        })
        .collect()
}

/// Every frame the monitor reports until it has been quiet for two
/// seconds.
pub fn drain(
    runtime: &tokio::runtime::Runtime,
    frames: &mut tokio::sync::mpsc::Receiver<Observed>,
) -> std::vec::Vec<Frame> {
    let mut seen = std::vec::Vec::new();
    runtime.block_on(async {
        while let Ok(Some(frame)) =
            tokio::time::timeout(Duration::from_secs(2), frames.recv()).await
        {
            seen.push(frame);
        }
    });
    ax25_frames(&seen)
}

/// The unnumbered frames in order, as the monitor saw them, each with
/// whether it was a command.
pub fn unnumbered(seen: &[Observed]) -> std::vec::Vec<(UnnumberedKind, bool)> {
    ax25_frames(seen)
        .iter()
        .filter_map(|f| match f.control {
            ControlField::U { kind, poll_final } => {
                Some((kind, matches!(poll_final, PollFinal::Poll(_))))
            }
            _ => None,
        })
        .collect()
}

pub async fn soon<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), what).await.expect("in time")
}

/// The binaries cargo built for these tests: `packetd`, `ether` and
/// `call`, beside each other.
pub fn bins() -> testkit::packetd::Bins {
    testkit::packetd::Bins::from_env()
}

pub async fn flexnet_destinations<const N: usize>(
    client: &Handle,
    within: Duration,
) -> [flexnet::wire::Destination; N] {
    let found = until_async(
        within,
        |routes| format!("{N} FlexNet destinations were not learned: {routes:?}"),
        async || {
            let routes = client.routes().await.unwrap();
            if routes.flexnet.len() < N { Err(routes) } else { Ok(routes.flexnet) }
        },
    )
    .await;
    match <[_; N]>::try_from(found) {
        Ok(found) => found,
        Err(found) => panic!("{N} FlexNet destinations: {found:?}"),
    }
}

/// The station `call` names.
pub fn station(call: &str) -> station::Id {
    call.parse().unwrap()
}

pub fn port_named(name: &str) -> port::Name {
    name.parse().unwrap()
}

pub fn x121(address: &str) -> rose::Address {
    address.parse().unwrap()
}

fn bind<P: Calls>(name: P::Name) -> Bind<P> {
    Bind { name, backlog: None, answer_time: Some(Duration::from_secs(300)) }
}

pub fn ax25_listen(call: &str) -> Bind<Ax25> {
    bind(ax25::wire::Name::new(station(call).into(), vec![]))
}

pub fn rose_listen(call: &str, address: &str) -> Bind<Rose> {
    bind(x25::Name::new(x25::Station { address: x121(address), ax25: station(call) }))
}

/// A NET/ROM listener for `call`, advertised as `alias`.
pub fn netrom_listen(call: &str, alias: &str) -> Bind<calls::Netrom> {
    let alias = Alias::new(alias).unwrap();
    let advertise =
        vec![netrom::wire::Advertisement { alias, quality: Quality::new(255).unwrap() }];
    bind(netrom::wire::Name::Station { id: station(call), advertise })
}

pub fn ax25_dial(dst: &str, src: &str, port: &str) -> (ax25::wire::Name, ax25::wire::Dial) {
    let from = ax25::wire::Name::new(station(src).into(), vec![port_named(port)]);
    let dial = ax25::wire::Dial {
        destination: station(dst),
        ssid: None,
        via: ax25::wire::Path::DIRECT,
        port: Some(port_named(port)),
        mode: None,
        options: Settings::default(),
        behalf: None,
    };
    (from, dial)
}

pub fn ax25_test(dst: &str, src: &str, port: &str, info: &'static [u8]) -> ax25::wire::Test {
    ax25::wire::Test {
        port: port_named(port),
        source: station(src),
        destination: station(dst),
        via: ax25::wire::Path::DIRECT,
        info: bytes::Bytes::from_static(info),
        mode: None,
    }
}

pub fn ax25_query(dst: &str, src: &str, port: &str) -> ax25::wire::Query {
    ax25::wire::Query {
        port: port_named(port),
        source: station(src),
        destination: station(dst),
        via: ax25::wire::Path::DIRECT,
        mode: None,
    }
}

pub fn ax25_ui(dst: &str, src: &str, port: &str, info: &'static [u8]) -> ax25::wire::Send {
    ax25::wire::Send {
        port: port_named(port),
        source: station(src),
        destination: station(dst),
        via: ax25::wire::Path::DIRECT,
        pid: ax25::wire::ClientPid::TEXT,
        info: bytes::Bytes::from_static(info),
        mode: None,
    }
}

pub fn netrom_dial(node: &str, user: &str) -> (netrom::wire::Name, netrom::wire::Dial) {
    let dial = netrom::wire::Dial {
        destination: netrom::wire::Called::Node(station(node)),
        user: station(user),
        through: None,
        options: Settings::default(),
    };
    (netrom::wire::Name::CallsOnly, dial)
}

/// What a circuit of each protocol says of who is at its far end.
pub trait Spoken: Calls {
    fn remote(established: &Self::Established) -> station::Id;
    fn user(established: &Self::Established) -> Option<station::Id>;
    fn port(established: &Self::Established) -> &port::Name;
}

impl Spoken for Ax25 {
    fn remote(established: &ax25::wire::Established) -> station::Id {
        established.remote
    }
    fn user(_: &ax25::wire::Established) -> Option<station::Id> {
        None
    }
    fn port(established: &ax25::wire::Established) -> &port::Name {
        &established.link.port
    }
}

impl Spoken for calls::Netrom {
    fn remote(established: &netrom::wire::Established) -> station::Id {
        established.remote.node
    }
    fn user(established: &netrom::wire::Established) -> Option<station::Id> {
        Some(established.remote.user)
    }
    fn port(established: &netrom::wire::Established) -> &port::Name {
        &established.through.link.port
    }
}

impl Spoken for Rose {
    fn remote(established: &x25::Established) -> station::Id {
        established.remote.ax25.expect("the far end gave its callsign")
    }
    fn user(established: &x25::Established) -> Option<station::Id> {
        established.remote.ax25
    }
    fn port(established: &x25::Established) -> &port::Name {
        &established.through.link.port
    }
}

/// A listener the node at `client_socket` has taken, its first circuit
/// not yet accepted.  It is registered before the caller starts, so
/// the call cannot beat it and be refused.
pub struct Listening<P: Spoken> {
    client: Handle,
    endpoint: Endpoint<P>,
}

/// A circuit, the client it is for, and the listener that took it, if
/// one did.
pub struct Taken<P: Spoken> {
    pub circuit: Circuit<P>,
    pub client: Handle,
    endpoint: Option<Endpoint<P>>,
}

/// Listen as `bind` says on the node at `client_socket`.
pub async fn listening<P: Spoken>(client_socket: &str, bind: Bind<P>) -> Listening<P> {
    let client = client_at(client_socket).await;
    let endpoint = client.bind::<P>(bind).await.unwrap();
    Listening { client, endpoint }
}

/// The session daemon's node as packetd sees it: a NET/ROM listener
/// at the node's own callsign, advertising no alias.  A node nothing
/// answers at announces nothing, so a station that is to be
/// heard in NODES holds one of these for as long as it is.
pub async fn node_answering(client_socket: &str, call: &str) -> Listening<calls::Netrom> {
    let name = netrom::wire::Name::Station { id: station(call), advertise: vec![] };
    listening(client_socket, bind(name)).await
}

/// A circuit placed at `client_socket` as `dial` says, once it is up.
pub async fn connected<P: Spoken>(client_socket: &str, dial: (P::Name, P::Dial)) -> Taken<P> {
    placed(client_at(client_socket).await, dial).await
}

/// A circuit `client` places as `dial` says, once it is up.
pub async fn placed<P: Spoken>(client: Handle, (from, dial): (P::Name, P::Dial)) -> Taken<P> {
    let circuit = client.dial::<P>(from, dial).await.unwrap().connected().await;
    Taken { circuit: circuit.expect("the call connects"), client, endpoint: None }
}

impl<P: Spoken> Listening<P> {
    async fn rung(&mut self, settings: Settings<P::Setting>) -> Option<Circuit<P>> {
        loop {
            if let Arrival::Ring(mut rung) = self.endpoint.next().await? {
                return Some(rung.answer(settings).await.expect("the call is answered"));
            }
        }
    }

    /// Take the first circuit, once packetd establishes it.
    pub async fn accept(mut self) -> Taken<P> {
        let circuit = self.rung(Settings::default()).await.expect("a call");
        Taken { circuit, client: self.client, endpoint: Some(self.endpoint) }
    }

    pub async fn accept_as_a_stream(mut self) -> Taken<P> {
        let circuit = self.rung(Settings::stream()).await.expect("a call");
        Taken { circuit, client: self.client, endpoint: Some(self.endpoint) }
    }

    pub async fn answer_all(mut self) {
        let mut answered = Vec::new();
        while let Some(circuit) = self.rung(Settings::default()).await {
            answered.push(circuit);
        }
    }
}

impl<P: Spoken> Taken<P> {
    pub fn answered(client: Handle, circuit: Circuit<P>) -> Self {
        Self { circuit, client, endpoint: None }
    }

    /// A line of text down the circuit.
    pub async fn say(&self, text: &str) {
        self.write(format!("{text}\r")).await;
    }

    pub async fn write(&self, packet: impl AsRef<[u8]>) {
        self.circuit.send(bytes::Bytes::copy_from_slice(packet.as_ref())).await.unwrap();
    }

    /// The next packet, or none once the circuit has closed.
    pub async fn hear(&mut self) -> Option<bytes::Bytes> {
        loop {
            match self.circuit.recv().await {
                Received::Packet(data) => return Some(data),
                Received::Closed(_) => return None,
                Received::Under(_)
                | Received::Qualified(_)
                | Received::Interrupt(_)
                | Received::Reset(_)
                | Received::Lost(_)
                | Received::Dropped(_)
                | Received::Through(_) => {}
            }
        }
    }

    pub async fn hear_line(&mut self) -> String {
        let mut line = Vec::new();
        while !line.ends_with(b"\r") {
            line.extend(self.hear().await.expect("the circuit stays up"));
        }
        String::from_utf8(line).unwrap()
    }

    /// Hang up, and wait for the circuit to close.
    pub async fn hang_up(self) {
        let Self { circuit, client: _client, endpoint: _endpoint } = self;
        circuit.disconnect(None).await;
    }

    pub async fn read_to_end(&mut self) -> Vec<u8> {
        let mut heard = Vec::new();
        while let Some(data) = self.hear().await {
            heard.extend(data);
        }
        heard
    }

    pub fn remote(&self) -> station::Id {
        P::remote(self.circuit.established())
    }

    pub fn user(&self) -> Option<station::Id> {
        P::user(self.circuit.established())
    }
}

/// Answer the first circuit `listening` takes with `greeting` and hang
/// up at once, as a service that says its piece does.  packetd owes the
/// greeting to the far end before it takes the link down.
pub async fn say_and_hang_up<P: Spoken>(listening: Listening<P>, greeting: &str) {
    let taken = listening.accept().await;
    taken.say(greeting).await;
    taken.hang_up().await;
}

/// Answer the first circuit `listening` takes with `greeting` and then
/// hold it open until the far end hangs up.
///
/// The other way round from [`say_and_hang_up`]: this is the listener a
/// test wants when the question is what the peer's disconnect does.
pub async fn greet_and_wait<P: Spoken>(listening: Listening<P>, greeting: &str) -> Closed<P> {
    let mut taken = listening.accept().await;
    taken.say(greeting).await;
    closed(&mut taken).await
}

/// How the circuit closed, once it has.
pub async fn closed<P: Spoken>(taken: &mut Taken<P>) -> Closed<P> {
    loop {
        if let Received::Closed(closed) = taken.circuit.recv().await {
            return closed;
        }
    }
}

/// Wait for the caller to say something, answer with `greeting`, and
/// hang up at once.
///
/// A listener may greet a caller the moment the connection arrives,
/// but a test about what happens to the greeting wants
/// the caller established first, or a lossy channel will still be
/// retrying its SABM when the link comes down.
pub async fn hear_then_say_and_hang_up<P: Spoken>(listening: Listening<P>, greeting: &str) {
    let mut taken = listening.accept().await;
    taken.hear().await;
    taken.say(greeting).await;
    taken.hang_up().await;
}

pub fn ended_normally(output: &str) -> bool {
    output.contains("the call ended: disconnected") || output.contains("the call ended: shut down")
}

/// Answer the first NET/ROM circuit `listening` takes with `greeting`,
/// hear `hears` from the caller, and stay until it hangs up.
pub async fn serve_netrom(
    listening: Listening<calls::Netrom>,
    greeting: &str,
    hears: &str,
    user: &str,
) {
    serve_circuit(listening, greeting, hears, None, Some(station(user))).await;
}

/// Answer the first circuit `listening` takes, which must be on `port`
/// when one is named, with `greeting`, and stay until the caller hangs
/// up.
///
/// `hears` is what the caller sends, which is the other half of the
/// exchange and the caller's own `--send`: a listener told only what
/// to say would fail on a caller that says something else without
/// naming the text as the reason.
pub async fn serve_circuit<P: Spoken>(
    listening: Listening<P>,
    greeting: &str,
    hears: &str,
    port: Option<&str>,
    user: Option<station::Id>,
) {
    let mut taken = listening.accept().await;
    if let Some(port) = port {
        assert_eq!(P::port(taken.circuit.established()), &port_named(port));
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

/// Wait for the caller's first text, so the circuit is up both ways,
/// then say every line back to back and hang up.  What the caller
/// hears must be these lines, once each and in this order, whatever
/// the channel did to the frames.
pub async fn say_lines_and_hang_up<P: Spoken>(listening: Listening<P>, lines: Vec<String>) {
    let mut taken = listening.accept().await;
    taken.hear().await;
    for line in &lines {
        taken.say(line).await;
    }
    taken.hang_up().await;
}
