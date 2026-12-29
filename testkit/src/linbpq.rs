// SPDX-License-Identifier: ISC

//! Starts LinBPQ for the live tests, and drives it over telnet.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::Telnet;
use crate::process::{ChildGuard, env_path, spawn, write_file};
use crate::wait::wait_for_port;

/// The directory that holds the built LinBPQ, from `LINBPQ_BIN`.
pub fn linbpq_bin() -> PathBuf {
    let dir = env_path("LINBPQ_BIN");
    assert!(
        dir.join("linbpq").is_file(),
        "LINBPQ_BIN={} holds no built linbpq; run tools/interop.sh",
        dir.display()
    );
    dir
}

/// Start the LinBPQ in `bin` with `dir` as its working directory,
/// `config` as its configuration and `args` after its own arguments,
/// logging to `log`, and wait until its telnet port answers.
pub fn start(
    bin: &Path,
    dir: &Path,
    config: &str,
    telnet: u16,
    log: &Path,
    args: &[&str],
) -> ChildGuard {
    write_file(dir, "bpq32.cfg", config);
    let script = format!(r#"cd "$0" && exec "$1" -c "$0" -l "$0" -d "$0" {}"#, args.join(" "));
    let linbpq = bin.join("linbpq");
    let child =
        spawn(Path::new("/bin/sh"), &["-c", &script, path_str(dir), path_str(&linbpq)], log);
    wait_for_port("linbpq", telnet, Duration::from_secs(20));
    child
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("a test path is UTF-8")
}

#[derive(Clone, Copy, Default)]
pub struct Config<'a> {
    pub nodecall: &'a str,
    pub alias: &'a str,
    pub peers: &'a [(&'a str, u16)],
    pub udp: u16,
    pub telnet: u16,
    pub digipeat: bool,
    pub globals: &'a [&'a str],
    pub axip_port: &'a [&'a str],
}

/// A LinBPQ configuration with one AXIP port to packetd and a telnet port
/// for driving it.
///
/// LinBPQ refuses to start if any of the globals here is missing.  The
/// AXIP port maps packetd's callsign to the UDP address where its
/// `ipmodemd` listens, so that LinBPQ can reply to it.  LinBPQ sends its
/// NODES broadcasts there because of the `B` on that entry and the
/// `BROADCAST NODES` line: a broadcast has no station to resolve to an
/// address, so AXIP has to be told where to send one.
pub fn bpq_config(config: &Config) -> String {
    let Config { nodecall, alias, peers, udp, telnet, digipeat, globals, axip_port } = config;
    let digiflag = u8::from(*digipeat);
    let globals: String = globals.iter().map(|line| format!("{line}\n")).collect();
    let axip_port: String = axip_port.iter().map(|line| format!(" {line}\n")).collect();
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

{globals}PORT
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
{axip_port} CONFIG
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

/// An operator's session on LinBPQ's node, over its telnet port.  It logs
/// in and then sends commands at the node prompt, which is how a call is
/// placed from LinBPQ's side.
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
        // LinBPQ sends the node prompt with the answer to the first
        // command, so the login is complete once the server identifies
        // itself.
        telnet.expect("Telnet Server", Duration::from_secs(10));
        Self { telnet, port }
    }

    /// Send a line to the node, as an operator would type it.
    ///
    /// LinBPQ may have dropped the session: it closes the operator's
    /// socket when a session it was serving ends, and it sometimes ends
    /// one of its own accord.  An operator who found the connection
    /// closed would log in again and repeat the line, so this does the
    /// same.  It also prints a message, so that a person reading a later
    /// failure knows about the reconnection.
    pub fn say(&mut self, line: &str) {
        if self.telnet.try_say(line).is_err() {
            eprintln!("LinBPQ dropped the operator's session; logging in again");
            *self = Self::login(self.port);
            self.telnet.say(line);
        }
    }

    pub fn ask(&mut self, command: &str) -> Vec<String> {
        const TO_ANSWER: Duration = Duration::from_secs(10);
        self.say(command);
        self.say("VERSION");
        let heard = self.expect("} Version ", TO_ANSWER);
        let (_, reply) = heard.split_once("} ").expect("LinBPQ starts a reply with its name");
        let mut lines: Vec<String> =
            reply.split(['\r', '\n']).filter(|line| !line.is_empty()).map(str::to_owned).collect();
        lines.pop();
        lines
    }

    /// Read until `needle` arrives, or panic with the conversation so
    /// far.
    pub fn expect(&mut self, needle: &str, within: Duration) -> String {
        self.telnet.expect(needle, within)
    }

    /// Like [`expect`](Self::expect), but returns the failure as an
    /// error.
    pub fn try_expect(&mut self, needle: &str, within: Duration) -> Result<String, String> {
        self.telnet.try_expect(needle, within)
    }
}
