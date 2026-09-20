// SPDX-License-Identifier: MIT

//! What the integration tests share: processes on the ether, ports,
//! logs, and a client of the session interface.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use protocol::ax25::{CommandResponse, ControlField, Frame, Modulus, UnnumberedKind};
use tokio_stream::StreamExt;
use usession::sessions_client::SessionsClient;

#[path = "../../src/dial.rs"]
pub mod dial;

/// A spawned child that is killed on drop, so a failing assertion
/// never leaks a live process.
pub struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

/// Where a test's processes log: gone with the test, unless
/// `UKZA_TEST_LOGS` names a directory to keep the logs under, for
/// reading a whole run after a failure the tail did not explain.
pub struct LogDir {
    path: PathBuf,
    removed_with: Option<tempfile::TempDir>,
}

impl std::ops::Deref for LogDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

/// A unix socket path under `dir`, checked against what a socket
/// address can hold.
///
/// `sun_path` is 108 bytes.  A test that binds a socket in its log
/// directory works from a temporary directory and stops working the
/// moment `UKZA_TEST_LOGS` names a deep one: the bind fails, the
/// daemon never answers, and the test times out saying nothing about
/// why.  Said here instead.
pub fn socket_at(dir: &Path, name: &str) -> PathBuf {
    const SUN_PATH: usize = 108;
    let path = dir.join(name);
    assert!(
        path.as_os_str().len() < SUN_PATH,
        "{} is {} bytes and a socket address holds {}; \
         UKZA_TEST_LOGS names somewhere too deep",
        path.display(),
        path.as_os_str().len(),
        SUN_PATH - 1
    );
    path
}

pub fn log_dir() -> LogDir {
    match std::env::var_os("UKZA_TEST_LOGS") {
        Some(under) => {
            let path = tempfile::Builder::new()
                .prefix("ukza-")
                .tempdir_in(under)
                .unwrap()
                .keep();
            eprintln!("logs kept under {}", path.display());
            LogDir {
                path,
                removed_with: None,
            }
        }
        None => {
            let dir = tempfile::tempdir().unwrap();
            LogDir {
                path: dir.path().to_owned(),
                removed_with: Some(dir),
            }
        }
    }
}

/// `N` distinct ports the test's processes may bind.
///
/// Not from the ephemeral range.  A port the kernel gives for
/// `127.0.0.1:0` is free again as soon as this returns, and another
/// test asking at the same moment is readily given the same one,
/// which is an address in use at whichever process binds second --
/// the flake that failed two ether tests in one run and passed on
/// its own.  Each test is its own process under nextest, so the walk
/// starts at the slice this process's id names, a slice wider than
/// any test asks for, since two tests running at once have
/// neighbouring ids and neighbouring walks would collide as readily
/// as the ephemeral range does.  A port something else holds is
/// stepped over, on UDP as well as TCP, a caller wanting either.
///
/// A port is not reserved, only found free a moment before it is
/// named, so two walks that meet on one at the same instant still
/// collide; what makes that rare is the spread.
pub fn free_ports<const N: usize>() -> [u16; N] {
    const FIRST: u32 = 20_000;
    const AFTER: u32 = 60_000;
    const SLICE: u32 = 32;
    const TRIES: usize = 400;
    static NEXT: OnceLock<AtomicU32> = OnceLock::new();
    let next = NEXT.get_or_init(|| {
        let slices = (AFTER - FIRST) / SLICE;
        AtomicU32::new(std::process::id() % slices * SLICE)
    });
    let mut ports = [0u16; N];
    for port in &mut ports {
        let mut tried = 0;
        *port = loop {
            let candidate = (FIRST + next.fetch_add(1, Ordering::Relaxed) % (AFTER - FIRST)) as u16;
            let tcp = TcpListener::bind(("127.0.0.1", candidate));
            let udp = UdpSocket::bind(("127.0.0.1", candidate));
            if tcp.is_ok() && udp.is_ok() {
                break candidate;
            }
            tried += 1;
            assert!(tried < TRIES, "no free port in {TRIES} tries from {FIRST}");
        };
    }
    ports
}

/// The frames one station saw, in the order they went by.
pub async fn watch(sessions: &str) -> tokio::sync::mpsc::Receiver<usession::MonitoredFrame> {
    let mut client = client_at(sessions).await;
    let mut events = client
        .monitor(usession::MonitorRequest {
            heard: false,
            frames: true,
            ports: std::vec![],
            protocols: std::vec![],
            stations: std::vec![],
        })
        .await
        .expect("the monitor should take a subscription")
        .into_inner();
    let (tx, rx) = tokio::sync::mpsc::channel(256);
    tokio::spawn(async move {
        while let Ok(Some(event)) = events.message().await {
            if let Some(usession::event::Event::Frame(frame)) = event.event
                && tx.send(frame).await.is_err()
            {
                return;
            }
        }
    });
    rx
}

/// Every frame the monitor reported, parsed at `modulus`.
pub fn parsed(seen: &[usession::MonitoredFrame], modulus: Modulus) -> std::vec::Vec<Frame> {
    seen.iter()
        .filter_map(|f| Frame::parse_with_modulus(&f.frame, modulus).ok())
        .collect()
}

/// The unnumbered frames in order, as the monitor saw them, each with
/// whether it was a command.
pub fn unnumbered(seen: &[usession::MonitoredFrame]) -> std::vec::Vec<(UnnumberedKind, bool)> {
    parsed(seen, Modulus::Mod8)
        .iter()
        .filter_map(|f| match f.control() {
            ControlField::U { kind, .. } => {
                Some((*kind, f.command_response() == CommandResponse::Command))
            }
            _ => None,
        })
        .collect()
}

/// Wait until something answers on `port`.
pub fn wait_for_port(what: &str, port: u16, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(_) => return,
            Err(e) if Instant::now() >= deadline => {
                panic!("{what} is not listening on port {port} after {timeout:?}: {e}")
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Wait until something answers at the socket `path`.
pub fn wait_for_socket(what: &str, path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(_) => return,
            Err(e) if Instant::now() >= deadline => {
                panic!(
                    "{what} is not listening at {} after {timeout:?}: {e}",
                    path.display()
                )
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

pub fn write_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::File::create(&path)
        .unwrap()
        .write_all(contents.as_bytes())
        .unwrap();
    path
}

/// Spawn a program with what it logs kept in `log`, so a failure can
/// say what the program saw.
pub fn spawn(program: &Path, args: &[&str], log: &Path) -> ChildGuard {
    let out = std::fs::File::create(log).unwrap();
    let err = out.try_clone().unwrap();
    ChildGuard(
        Command::new(program)
            .args(args)
            .env(
                "RUST_LOG",
                std::env::var("UKZA_TEST_LOG").unwrap_or_else(|_| "ukza=debug,ether=debug".into()),
            )
            .stdout(out)
            .stderr(err)
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {}: {e}", program.display())),
    )
}

/// A log's text without the colour codes the daemon writes.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("\x1b[") {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match rest.find('m') {
            Some(end) => rest = &rest[end + 1..],
            None => rest = "",
        }
    }
    out.push_str(rest);
    out
}

/// The last lines of a program's log, for a failure to show.
pub fn tail(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(40);
    lines[from..].join("\n")
}

/// A client of the session interface at `sessions`.  `connect` is
/// an RPC of the service, so the client is built by hand.
pub async fn client_at(sessions: &str) -> SessionsClient<tonic::transport::Channel> {
    SessionsClient::new(dial::dial(sessions).await.unwrap())
}

pub fn station(call: &str) -> usession::Station {
    let id = protocol::station::Id::try_from(call).unwrap();
    usession::Station {
        callsign: id.callsign().to_string(),
        ssid: u32::from(id.ssid().get()),
    }
}

/// A listener the node at `sessions` has taken, its first circuit
/// not yet accepted.  It is registered before the caller starts, so
/// the call cannot beat it and be refused.
pub struct Listening {
    client: SessionsClient<tonic::transport::Channel>,
    to_engine: tokio::sync::mpsc::Sender<usession::Inbound>,
    from_us: tokio::sync::mpsc::Receiver<usession::Inbound>,
}

/// The circuit a listener took: what the engine said establishing
/// it, its messages, and the way to send on it.
pub struct Taken {
    pub established: usession::Established,
    pub circuit: tonic::Streaming<usession::FromEngine>,
    pub to_engine: tokio::sync::mpsc::Sender<usession::Inbound>,
}

/// Listen as `listen` says on the node at `sessions`, with the
/// engine's default backlog.
pub async fn listening(sessions: &str, listen: usession::listen_request::Listen) -> Listening {
    listening_backlog(sessions, listen, None).await
}

/// Listen as `listen` says on the node at `sessions`.
pub async fn listening_backlog(
    sessions: &str,
    listen: usession::listen_request::Listen,
    backlog: Option<u32>,
) -> Listening {
    let mut client = client_at(sessions).await;
    let listener = client
        .listen(usession::ListenRequest {
            listen: Some(listen),
            backlog,
        })
        .await
        .unwrap()
        .into_inner()
        .listener;
    let (to_engine, from_us) = tokio::sync::mpsc::channel(4);
    to_engine
        .send(usession::Inbound {
            message: Some(usession::inbound::Message::Take(usession::Take {
                listener,
            })),
        })
        .await
        .unwrap();
    Listening {
        client,
        to_engine,
        from_us,
    }
}

/// A NET/ROM listener for `call`, advertised as `alias`.
pub fn netrom_listen(call: &str, alias: &str) -> usession::listen_request::Listen {
    usession::listen_request::Listen::Netrom(usession::NetromListen {
        station: Some(station(call)),
        advertise: vec![usession::Advertisement {
            alias: Some(usession::Alias {
                alias: alias.into(),
            }),
            quality: 255,
        }],
    })
}

impl Listening {
    /// Take the first circuit, once the engine establishes it.
    pub async fn accept(mut self) -> Taken {
        let mut circuit = self
            .client
            .accept(tokio_stream::wrappers::ReceiverStream::new(self.from_us))
            .await
            .unwrap()
            .into_inner();
        let first = circuit.message().await.unwrap().expect("Established");
        let Some(usession::from_engine::Message::Established(established)) = first.message else {
            panic!("expected Established, got {:?}", first.message);
        };
        Taken {
            established,
            circuit,
            to_engine: self.to_engine,
        }
    }
}

impl Taken {
    /// A line of text down the circuit.
    pub async fn say(&mut self, text: &str) {
        self.to_engine
            .send(usession::Inbound {
                message: Some(usession::inbound::Message::Data(
                    format!("{text}\r").into_bytes(),
                )),
            })
            .await
            .unwrap();
    }
}

/// Answer the first circuit `listening` takes with `greeting` and end
/// the request stream at once, as a service that says its piece and
/// hangs up.  The engine owes the greeting to the far end before it
/// takes the link down (ukza-7fy.10, ukza-7fy.11).
pub async fn say_and_hang_up(listening: Listening, greeting: &str) {
    let mut taken = listening.accept().await;
    taken.say(greeting).await;
    drop(taken.to_engine);
    // Read until the engine closes the circuit, so the RPC is not
    // reset before it can.
    while let Some(Ok(_)) = taken.circuit.next().await {}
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
    let mut closed = false;
    while let Some(Ok(msg)) = taken.circuit.next().await {
        if matches!(msg.message, Some(usession::from_engine::Message::Close(_))) {
            closed = true;
            break;
        }
    }
    closed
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
    while let Some(Ok(msg)) = taken.circuit.next().await {
        if matches!(msg.message, Some(usession::from_engine::Message::Data(_))) {
            break;
        }
    }
    taken.say(greeting).await;
    drop(taken.to_engine);
    while let Some(Ok(_)) = taken.circuit.next().await {}
}

/// Answer the first NET/ROM circuit `listening` takes with `greeting`,
/// hear `hears` from the caller, and stay until it hangs up.  `port`
/// is the one the circuit's last hop arrives on, which belongs to the
/// configuration under test rather than to this helper.
pub async fn serve_netrom(
    listening: Listening,
    greeting: &str,
    hears: &str,
    port: &str,
    user: &str,
) {
    serve_circuit(
        listening,
        greeting,
        hears,
        usession::Protocol::Netrom,
        Some(port),
        Some(station(user)),
    )
    .await;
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
    protocol: usession::Protocol,
    port: Option<&str>,
    user: Option<usession::Station>,
) {
    let mut taken = listening.accept().await;
    assert_eq!(taken.established.protocol, protocol as i32);
    assert_eq!(taken.established.port.as_deref(), port);
    assert_eq!(
        taken.established.user, user,
        "the operator behind the circuit"
    );
    taken.say(greeting).await;
    // Stay until the caller hangs up, as a session daemon would: a
    // session that ends brings its circuit down, greeting or not.
    let mut heard = Vec::new();
    while let Some(Ok(msg)) = taken.circuit.next().await {
        if let Some(usession::from_engine::Message::Data(data)) = msg.message {
            heard.extend(data);
        }
    }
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

/// LinBPQ with one AXIP port to ukza and a telnet port to drive it.
///
/// Every global here is one LinBPQ refuses to start without.  The
/// AXIP port maps ukza's callsign to the UDP address its `axudp`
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
    let maps: String = peers
        .iter()
        .map(|(call, at)| format!("  MAP {call} 127.0.0.1 UDP {at} B\n"))
        .collect();
    format!(
        r#"; LinBPQ against ukza, over AXIP in UDP.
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

/// A session on LinBPQ's node, over its telnet port.
///
/// The operator's way in: the login, then commands at the node
/// prompt, which is how a call is placed from LinBPQ's side.
pub struct Node {
    stream: TcpStream,
    seen: String,
    /// The port to log in on again if LinBPQ drops the session.
    telnet: u16,
}

impl Node {
    /// Log in and wait for the node prompt.
    pub fn login(telnet: u16) -> Self {
        let stream = TcpStream::connect(("127.0.0.1", telnet)).expect("LinBPQ's telnet port");
        stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut node = Self {
            stream,
            seen: String::new(),
            telnet,
        };
        node.wait_for("user:", Duration::from_secs(10));
        node.say("test");
        node.wait_for("password:", Duration::from_secs(10));
        node.say("test");
        // The node prompt comes with the answer to the first command,
        // so the login is over once the server says who it is.
        node.wait_for("Telnet Server", Duration::from_secs(10));
        node
    }

    /// A line to the node, as an operator types it.
    ///
    /// LinBPQ may have dropped the session -- it closes the operator's
    /// socket when a session it was serving ends, and it will end one
    /// of its own accord -- so an operator who finds the line dead logs
    /// in again and says it, which is what one would do.  Reported, so
    /// that a test whose failure follows a reconnection can be read.
    pub fn say(&mut self, line: &str) {
        if self.write(line).is_err() {
            eprintln!("LinBPQ dropped the operator's session; logging in again");
            *self = Self::login(self.telnet);
            self.write(line)
                .expect("LinBPQ's telnet after logging in again");
        }
    }

    fn write(&mut self, line: &str) -> std::io::Result<()> {
        self.stream.write_all(line.as_bytes())?;
        self.stream.write_all(b"\r\n")?;
        self.stream.flush()
    }

    /// A command, and what the node said within `window`.
    pub fn ask(&mut self, line: &str, window: Duration) -> String {
        self.say(line);
        let until = Instant::now() + window;
        while Instant::now() < until {
            let mut buf = [0u8; 4096];
            match self.stream.read(&mut buf) {
                // The far end has gone.  Saying so here rather than
                // leaving the next `say` to fail on a broken pipe is
                // the difference between a diagnosable test and a
                // mystifying one (ukza-7fy.29).
                Ok(0) => {
                    eprintln!("LinBPQ closed the operator's session mid-command");
                    break;
                }
                Ok(n) => self.seen.push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(ref e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => panic!("reading LinBPQ: {e}"),
            }
        }
        std::mem::take(&mut self.seen)
    }

    /// Read until `text` arrives, or say what did arrive instead.
    pub fn wait_for(&mut self, text: &str, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        while !self.seen.contains(text) {
            if Instant::now() > deadline {
                panic!("LinBPQ never said {text:?}; it said {:?}", self.seen);
            }
            let mut buf = [0u8; 4096];
            match self.stream.read(&mut buf) {
                Ok(0) => panic!("LinBPQ closed the session; it said {:?}", self.seen),
                Ok(n) => self.seen.push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(ref e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => panic!("reading LinBPQ: {e}"),
            }
        }
        std::mem::take(&mut self.seen)
    }
}

/// Wait for the caller's first text, so the circuit is up both ways,
/// then say every line back to back and hang up.  What the caller
/// hears must be these lines, once each and in this order, whatever
/// the channel did to the frames.
pub async fn say_lines_and_hang_up(listening: Listening, lines: Vec<String>) {
    let mut taken = listening.accept().await;
    while let Some(Ok(msg)) = taken.circuit.next().await {
        if matches!(msg.message, Some(usession::from_engine::Message::Data(_))) {
            break;
        }
    }
    for line in &lines {
        taken.say(line).await;
    }
    drop(taken.to_engine);
    while let Some(Ok(_)) = taken.circuit.next().await {}
}
