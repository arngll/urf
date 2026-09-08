// SPDX-License-Identifier: MIT

//! Interop against LinBPQ, the switch these protocols came from.
//!
//! ukza's `axudp` and LinBPQ's BPQAXIP port already agree on a wire
//! form: the frame's bytes and a CRC-16/X.25 trailer, in a UDP
//! datagram.  So the two speak AX.25 to each other over loopback, and
//! what these tests put under test is the protocol rather than the
//! medium.  A call goes each way: ukza calls LinBPQ's node and reads
//! its answer, and LinBPQ calls a listener on ukza and reads its
//! greeting.  LinBPQ is driven from its own telnet node, which is how
//! an operator would drive it.
//!
//! LinBPQ is not in this repository and is not built here.  LINBPQ_BIN
//! names the directory holding a built `linbpq`; without it these
//! tests do nothing, the way usrv's live tests treat UKZA_BIN.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

mod support;
use support::{
    free_ports, listening, log_dir, say_and_hang_up, spawn, station, tail, wait_for_port,
    write_file,
};

/// Where a built LinBPQ lives, if the operator said.
fn linbpq_bin() -> Option<PathBuf> {
    std::env::var_os("LINBPQ_BIN").map(PathBuf::from)
}

/// A ukza station whose radio is UDP.
///
/// `netrom` says whether it broadcasts NODES.  A station LinBPQ has
/// heard in a NODES broadcast is a node to it, and a link from a node
/// is an inter-node link where it expects NET/ROM rather than a user
/// at its node prompt, so the AX.25 tests here are quiet.
fn ukza_config(callsign: &str, alias: &str, netrom: Option<&str>) -> String {
    let netrom = match netrom {
        Some(neighbour) => format!(
            r#"
netrom {{
    quality 200
    broadcast-interval 1
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
    route "{neighbour}" port=1 quality=200
}}
"#
        ),
        None => String::new(),
    };
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
    alias "{alias}"
}}

port "udp" {{
    number 1
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}}
{netrom}"#
    )
}

/// LinBPQ with one AXIP port to ukza and a telnet port to drive it.
///
/// Every global here is one LinBPQ refuses to start without.  The
/// AXIP port maps ukza's callsign to the UDP address its `axudp`
/// listens on, which is how LinBPQ answers it.  `B` on that entry
/// and `BROADCAST NODES` are what send its NODES broadcasts there:
/// a broadcast has no station to resolve to an address, so AXIP
/// needs telling where one goes.
fn bpq_config(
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
struct Node {
    stream: TcpStream,
    seen: String,
}

impl Node {
    /// Log in and wait for the node prompt.
    fn login(telnet: u16) -> Self {
        let stream = TcpStream::connect(("127.0.0.1", telnet)).expect("LinBPQ's telnet port");
        stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut node = Self {
            stream,
            seen: String::new(),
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
    fn say(&mut self, line: &str) {
        self.stream.write_all(line.as_bytes()).unwrap();
        self.stream.write_all(b"\r\n").unwrap();
        self.stream.flush().unwrap();
    }

    /// A command, and what the node said within `window`.
    fn ask(&mut self, line: &str, window: Duration) -> String {
        self.say(line);
        let until = Instant::now() + window;
        while Instant::now() < until {
            let mut buf = [0u8; 4096];
            match self.stream.read(&mut buf) {
                Ok(0) => break,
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
    fn wait_for(&mut self, text: &str, timeout: Duration) -> String {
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

/// Both stations, wired to each other by UDP: LinBPQ, ukza, and the
/// `axudp` that is ukza's radio.
struct Pair {
    dir: support::LogDir,
    sessions: String,
    telnet: u16,
    #[allow(dead_code)]
    children: Vec<support::ChildGuard>,
}

fn pair(
    bin: &Path,
    ukza_call: &str,
    ukza_alias: &str,
    nodecall: &str,
    netrom: Option<&str>,
) -> Pair {
    let dir = log_dir();
    let [bpq_udp, ukza_udp, telnet, modem, sessions] = free_ports::<5>();
    let mut children = Vec::new();

    let cfg = bpq_config(
        nodecall,
        "BPQNOD",
        &[(ukza_call, ukza_udp)],
        bpq_udp,
        telnet,
        false,
    );
    write_file(&dir, "bpq32.cfg", &cfg);
    let at = dir.to_str().unwrap();
    children.push(spawn(
        &bin.join("linbpq"),
        &["-c", at, "-l", at, "-d", at],
        &dir.join("linbpq.log"),
    ));
    wait_for_port("linbpq", telnet, Duration::from_secs(20));

    children.push(spawn(
        Path::new(env!("CARGO_BIN_EXE_axudp")),
        &[
            "--listen",
            &format!("127.0.0.1:{modem}"),
            "--bind",
            &format!("127.0.0.1:{ukza_udp}"),
            "--peer",
            &format!("2m=127.0.0.1:{bpq_udp}"),
        ],
        &dir.join("axudp.log"),
    ));
    wait_for_port("axudp", modem, Duration::from_secs(10));

    let config = write_file(
        &dir,
        "ukza.kdl",
        &ukza_config(ukza_call, ukza_alias, netrom),
    );
    children.push(spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[
            config.to_str().unwrap(),
            "--address",
            &format!("http://127.0.0.1:{modem}"),
            "--sessions",
            &format!("127.0.0.1:{sessions}"),
        ],
        &dir.join("ukza.log"),
    ));
    wait_for_port("ukza", sessions, Duration::from_secs(20));

    Pair {
        dir,
        sessions: format!("http://127.0.0.1:{sessions}"),
        telnet,
        children,
    }
}

#[test]
fn a_call_from_ukza_reaches_linbpqs_node_and_its_answer_comes_back() {
    let Some(bin) = linbpq_bin() else { return };
    let pair = pair(&bin, "N7LEM", "NODEA", "G8BPQ-1", None);

    // ukza calls LinBPQ's node and asks it something only LinBPQ can
    // answer: the ports it was configured with.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "G8BPQ-1",
            "--from",
            "N7LEM",
            "--protocol",
            "ax25",
            "--port",
            "1",
            "--sessions",
            &pair.sessions,
            "--send",
            "PORTS",
            "--seconds",
            "20",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("connected to G8BPQ-1") && stderr.contains("over PROTOCOL_AX25"),
        "no AX.25 link to LinBPQ:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
    assert!(
        stdout.contains("AXIP") && stdout.contains("Telnet"),
        "LinBPQ's node did not answer the command:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
}

/// Ignored: LinBPQ acts on nothing ukza sends on a link LinBPQ
/// opened, once it has answered the UA, and why is ukza-96k.5.  The
/// frames cross with valid CRCs, addresses, command bits and control
/// fields; the same frames are accepted on a link ukza opened.
#[test]
#[ignore = "ukza-96k.5: LinBPQ ignores what ukza sends on a link it opened"]
fn a_call_from_linbpq_reaches_a_listener_on_ukza() {
    let Some(bin) = linbpq_bin() else { return };
    let pair = pair(&bin, "N7LEM", "NODEA", "G8BPQ-2", None);

    // ukza listens for its own callsign, and answers the first caller
    // with a line before hanging up.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &pair.sessions,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "ukza answering LinBPQ"));

    // LinBPQ's operator calls it from the node prompt.
    let mut node = Node::login(pair.telnet);
    node.say("C 1 N7LEM");
    let heard = node.wait_for("Connected to N7LEM", Duration::from_secs(30));
    assert!(
        heard.contains("Connected to N7LEM"),
        "LinBPQ did not report the link:\n{heard}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );

    // The operator types a line, which is what makes ukza offer the
    // session: a link's first text frame is what says someone wants
    // text rather than NET/ROM or ROSE (ukza-7fy.14).  The listener
    // answers it and hangs up, and the answer must reach LinBPQ
    // before the link comes down.
    node.say("hello from LinBPQ");
    let heard = node.wait_for("ukza answering LinBPQ", Duration::from_secs(30));
    assert!(
        heard.contains("ukza answering LinBPQ"),
        "the listener's answer did not reach LinBPQ:\n{heard}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );

    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}

#[test]
fn the_two_learn_each_other_as_nodes_and_a_netrom_circuit_crosses() {
    let Some(bin) = linbpq_bin() else { return };
    let pair = pair(&bin, "N7LEM", "NODEA", "G8BPQ-3", Some("G8BPQ-3"));

    // Each broadcasts NODES on the link between them, and each must
    // read the other's: ukza every second, LinBPQ every minute.
    let mut node = Node::login(pair.telnet);
    let deadline = Instant::now() + Duration::from_secs(180);
    let heard = loop {
        let heard = node.ask("NODES", Duration::from_secs(2));
        if heard.contains("NODEA") || heard.contains("N7LEM") {
            break heard;
        }
        assert!(
            Instant::now() < deadline,
            "LinBPQ never learned ukza's node: {heard}\nlinbpq:\n{}\nukza:\n{}",
            tail(&pair.dir.join("linbpq.log")),
            tail(&pair.dir.join("ukza.log"))
        );
    };
    assert!(
        heard.contains("NODEA"),
        "LinBPQ learned the station but not its alias: {heard}"
    );

    // ukza is given the route to LinBPQ rather than waiting on its
    // NODES broadcasts, which come once a minute at the shortest BPQ
    // allows; that it reads them is worth its own test.  What matters
    // here is that a circuit crosses.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut client = support::client_at(&pair.sessions).await;
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            let routes = client
                .routes(usession::RoutesRequest {})
                .await
                .unwrap()
                .into_inner();
            if routes
                .destinations
                .iter()
                .any(|d| d.station == Some(station("G8BPQ-3")))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "ukza never learned LinBPQ's node: {routes:?}\nlinbpq:\n{}\nukza:\n{}",
                tail(&pair.dir.join("linbpq.log")),
                tail(&pair.dir.join("ukza.log"))
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });

    // A NET/ROM circuit from ukza to LinBPQ's node, which greets it.
    // The command after the greeting goes unanswered, because ukza
    // holds back N(R) for what its session has not read and LinBPQ
    // stops accepting data from a station that appears to have lost
    // its frames (ukza-7fy.16), so what is asserted here is the
    // greeting: the circuit was placed, accepted and spoken on.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "G8BPQ-3",
            "--from",
            "N7LEM",
            "--protocol",
            "netrom",
            "--sessions",
            &pair.sessions,
            "--send",
            "PORTS",
            "--seconds",
            "30",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("connected to G8BPQ-3") && stderr.contains("over PROTOCOL_NETROM"),
        "no NET/ROM circuit to LinBPQ:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
    assert!(
        stdout.contains("LinBPQ node here"),
        "LinBPQ's greeting did not come down the circuit:\nstdout: {stdout}\nstderr: {stderr}\nlinbpq:\n{}\nukza:\n{}",
        tail(&pair.dir.join("linbpq.log")),
        tail(&pair.dir.join("ukza.log"))
    );
}

/// Two ukza either side of LinBPQ, which repeats for them.
///
/// AXIP resolves each destination callsign to its own UDP address, so
/// one port reaches both stations and a frame LinBPQ repeats goes to
/// the station it names.
struct Trio {
    dir: support::LogDir,
    caller: String,
    answerer: String,
    #[allow(dead_code)]
    children: Vec<support::ChildGuard>,
}

fn trio(bin: &Path, digi: &str) -> Trio {
    let dir = log_dir();
    let [
        bpq_udp,
        telnet,
        a_udp,
        a_modem,
        a_sessions,
        b_udp,
        b_modem,
        b_sessions,
    ] = free_ports::<8>();
    let mut children = Vec::new();

    let cfg = bpq_config(
        digi,
        "BPQNOD",
        &[("N7LEM", a_udp), ("VK2DOT", b_udp)],
        bpq_udp,
        telnet,
        true,
    );
    write_file(&dir, "bpq32.cfg", &cfg);
    let at = dir.to_str().unwrap();
    children.push(spawn(
        &bin.join("linbpq"),
        &["-c", at, "-l", at, "-d", at],
        &dir.join("linbpq.log"),
    ));
    wait_for_port("linbpq", telnet, Duration::from_secs(20));

    for (call, udp, modem, sessions, name) in [
        ("N7LEM", a_udp, a_modem, a_sessions, "a"),
        ("VK2DOT", b_udp, b_modem, b_sessions, "b"),
    ] {
        children.push(spawn(
            Path::new(env!("CARGO_BIN_EXE_axudp")),
            &[
                "--listen",
                &format!("127.0.0.1:{modem}"),
                "--bind",
                &format!("127.0.0.1:{udp}"),
                "--peer",
                &format!("2m=127.0.0.1:{bpq_udp}"),
            ],
            &dir.join(format!("axudp-{name}.log")),
        ));
        wait_for_port("axudp", modem, Duration::from_secs(10));
        let config = write_file(
            &dir,
            &format!("{name}.kdl"),
            &ukza_config(call, &format!("NODE{}", name.to_uppercase()), None),
        );
        children.push(spawn(
            Path::new(env!("CARGO_BIN_EXE_ukza")),
            &[
                config.to_str().unwrap(),
                "--address",
                &format!("http://127.0.0.1:{modem}"),
                "--sessions",
                &format!("127.0.0.1:{sessions}"),
            ],
            &dir.join(format!("ukza-{name}.log")),
        ));
        wait_for_port("ukza", sessions, Duration::from_secs(20));
    }

    Trio {
        dir,
        caller: format!("http://127.0.0.1:{a_sessions}"),
        answerer: format!("http://127.0.0.1:{b_sessions}"),
        children,
    }
}

/// Ignored until ukza can place a call through a digipeater: the
/// session interface answers a Connect that names one with
/// Unimplemented (ukza-7fy.17).  LinBPQ is the digipeater here
/// because AXIP resolves each destination callsign to its own peer,
/// so one port reaches both stations; a point-to-point transport
/// cannot give ukza the shared channel its own digipeating needs.
#[test]
#[ignore = "ukza-7fy.17: ukza cannot place a call through a digipeater yet"]
fn a_call_linbpq_digipeats_reaches_the_station_behind_it() {
    let Some(bin) = linbpq_bin() else { return };
    let trio = trio(&bin, "G8BPQ-4");

    // The station behind the digipeater answers whoever calls it.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &trio.answerer,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("VK2DOT")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "VK2DOT behind the digi"));

    // The caller names LinBPQ as the digipeater, and speaks first so
    // that a session is offered on the other side (ukza-7fy.14).
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "VK2DOT",
            "--from",
            "N7LEM",
            "--protocol",
            "ax25",
            "--port",
            "1",
            "--via",
            "G8BPQ-4",
            "--sessions",
            &trio.caller,
            "--send",
            "hello through the digi",
            "--seconds",
            "30",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let logs = || {
        format!(
            "linbpq:\n{}\nA:\n{}\nB:\n{}",
            tail(&trio.dir.join("linbpq.log")),
            tail(&trio.dir.join("ukza-a.log")),
            tail(&trio.dir.join("ukza-b.log"))
        )
    };
    assert!(
        stderr.contains("connected to VK2DOT"),
        "the digipeated call did not come up:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        stdout.contains("VK2DOT behind the digi"),
        "the answer did not come back through the digipeater:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );

    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}
