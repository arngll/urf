// SPDX-License-Identifier: ISC

//! LinBPQ, as the live tests stand it up and drive it.

use std::path::PathBuf;
use std::time::Duration;

use crate::Telnet;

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
    applications: &[&str],
) -> String {
    let digiflag = u8::from(digipeat);
    let applications: String = applications.iter().map(|line| format!("{line}\n")).collect();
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

{applications}PORT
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
