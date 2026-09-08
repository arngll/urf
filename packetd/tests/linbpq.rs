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
fn ukza_config(callsign: &str, alias: &str, netrom: bool) -> String {
    let netrom = if netrom {
        r#"
netrom {
    quality 200
    broadcast-interval 1
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
}
"#
    } else {
        ""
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
/// listens on, which is how LinBPQ answers it.
fn bpq_config(
    nodecall: &str,
    alias: &str,
    ukza_call: &str,
    udp: u16,
    ukza_udp: u16,
    telnet: u16,
) -> String {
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
 CONFIG
  UDP {udp}
  MAP {ukza_call} 127.0.0.1 UDP {ukza_udp}
ENDPORT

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

fn pair(bin: &Path, ukza_call: &str, ukza_alias: &str, nodecall: &str, netrom: bool) -> Pair {
    let dir = log_dir();
    let [bpq_udp, ukza_udp, telnet, modem, sessions] = free_ports::<5>();
    let mut children = Vec::new();

    let cfg = bpq_config(nodecall, "BPQNOD", ukza_call, bpq_udp, ukza_udp, telnet);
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
    let pair = pair(&bin, "N7LEM", "NODEA", "G8BPQ-1", false);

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
    let pair = pair(&bin, "N7LEM", "NODEA", "G8BPQ-2", false);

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
