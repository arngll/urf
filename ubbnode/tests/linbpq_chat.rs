// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod support;

use testkit::packetd::{Address, Bins, Packetd, Station};
use testkit::{ChildGuard, Telnet, free_ports, spawn, wait_for_port, wait_for_socket, write_file};

const LINKED_WITHIN: Duration = Duration::from_secs(240);
const SHOWN_WITHIN: Duration = Duration::from_secs(30);

fn linbpq_bin() -> PathBuf {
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

fn bpq_config(packetd_udp: u16, udp: u16, telnet: u16) -> String {
    format!(
        r#"LOCATOR=IO91
NODECALL=W9BPQ
NODEALIAS=BPQNOD
OBSINIT=5
OBSMIN=4
NODESINTERVAL=1
L3TIMETOLIVE=25
L4RETRIES=3
L4TIMEOUT=60
PACLEN=236
T3=180
IDLETIME=900
BBS=1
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

APPLICATION 2,CHAT,,W9BPQ-4,BPQCHT,255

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
  BROADCAST NODES
  MAP N7LEM 127.0.0.1 UDP {packetd_udp} B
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
  USER=test,test,VK3XX,,SYSOP
ENDPORT
"#
    )
}

fn bpq_chat_config(other_chat_nodes: &str) -> String {
    format!(
        r#"Chat :
{{
  ApplNum = 2;
  MaxStreams = 11;
  OtherChatNodes = "{other_chat_nodes}";
  ChatWelcomeMsg = "LinBPQ chat under test";
}};
"#
    )
}

const PACKETD_NETROM: &str = r#"
netrom {
    quality 200
    broadcast-interval 5
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 30
    window-size 4
}
"#;

fn ubbnode_config(data_dir: &Path, sessions: u16, daemon: &Path, telnet: u16) -> String {
    format!(
        r#"
station {{
    id "N7LEM"
    storage "{}"
    password_hash {{
        memory_kib 8
        passes 1
        lanes 1
    }}
}}
daemon {{
    address unix "{}"
}}
tnc {{
    address url "http://127.0.0.1:{sessions}"
}}
services {{
    telnet {{
        address tcp "127.0.0.1" {telnet}
    }}
    chat {{
        welcome "Welcome to chat!"
        address ax25 "N7LEM-2"
        address netrom "LEMCHT" quality=255
        link {{
            remote "W9BPQ-4"
            alias "BPQCHT"
        }}
    }}
}}
"#,
        data_dir.display(),
        daemon.display()
    )
}

struct Network {
    _dir: tempfile::TempDir,
    linbpq_telnet: u16,
    ubbnode_telnet: u16,
    children: Vec<ChildGuard>,
}

impl Network {
    fn start(other_chat_nodes: &str) -> Self {
        let bins = Bins::from_env();
        let linbpq = linbpq_bin();
        let dir = support::scratch_dir();
        let [bpq_udp, packetd_udp, linbpq_telnet, modem, ubbnode_telnet] = free_ports::<5>();
        let mut children = Vec::new();

        let bpq = dir.path().join("linbpq");
        std::fs::create_dir_all(&bpq).unwrap();
        write_file(&bpq, "bpq32.cfg", &bpq_config(packetd_udp, bpq_udp, linbpq_telnet));
        write_file(&bpq, "chatconfig.cfg", &bpq_chat_config(other_chat_nodes));
        children.push(spawn(
            Path::new("/bin/sh"),
            &[
                "-c",
                r#"cd "$0" && exec "$1" -c "$0" -l "$0" -d "$0" chat"#,
                bpq.to_str().unwrap(),
                linbpq.join("linbpq").to_str().unwrap(),
            ],
            &bpq.join("linbpq.log"),
        ));
        wait_for_port("linbpq", linbpq_telnet, Duration::from_secs(20));

        children.push(spawn(
            &bins.bin("axinetd"),
            &[
                "--listen",
                &format!("127.0.0.1:{modem}"),
                "--bind",
                &format!("127.0.0.1:{packetd_udp}"),
                "--peer",
                &format!("2m=127.0.0.1:{bpq_udp}"),
            ],
            &dir.path().join("axinetd.log"),
        ));
        wait_for_port("axinetd", modem, Duration::from_secs(10));

        let modem = Address::Tcp(std::net::SocketAddr::from(([127, 0, 0, 1], modem)));
        let station = Station::new("N7LEM", &modem)
            .port("udp", "2m")
            .block(PACKETD_NETROM)
            .netrom_route(r#"route "W9BPQ" port="udp" quality=200"#);
        let packetd = Packetd::start(&bins, dir.path(), "packetd", &station);
        let Address::Tcp(sessions) = packetd.sessions else {
            panic!("packetd serves sessions at a socket, not a port");
        };
        children.push(packetd.child);

        let data_dir = dir.path().join("data");
        let daemon = dir.path().join("stationd.sock");
        let stationd_config = write_file(
            dir.path(),
            "stationd.kdl",
            &format!(
                "station {{\n    id \"N7LEM\"\n    storage \"{}\"\n}}\nsessions {{\n    address unix \"{}\"\n}}\n",
                data_dir.display(),
                daemon.display()
            ),
        );
        children.push(spawn(
            support::stationd(),
            &[stationd_config.to_str().unwrap()],
            &dir.path().join("stationd.log"),
        ));
        wait_for_socket("stationd", &daemon, Duration::from_secs(10));

        let config = write_file(
            dir.path(),
            "ubbnode.kdl",
            &ubbnode_config(&data_dir, sessions.port(), &daemon, ubbnode_telnet),
        );
        children.push(support::spawn_ubbnode(&config));
        wait_for_port("ubbnode", ubbnode_telnet, Duration::from_secs(20));

        Self { _dir: dir, linbpq_telnet, ubbnode_telnet, children }
    }

    fn logs(&self) -> String {
        self.children
            .iter()
            .map(|child| format!("\n{}:\n{}\n", child.name(), child.tail()))
            .collect()
    }

    fn ours(&self, callsign: &str) -> Telnet {
        let mut telnet = Telnet::connect(self.ubbnode_telnet, Duration::from_secs(10));
        telnet.expect("user: ", Duration::from_secs(10));
        telnet.say(callsign);
        telnet.expect("N7LEM > ", Duration::from_secs(10));
        telnet.say("CHAT");
        telnet.expect("Type /H for help", Duration::from_secs(10));
        telnet
    }

    fn theirs(&self) -> Telnet {
        let mut telnet = Telnet::connect(self.linbpq_telnet, Duration::from_secs(10));
        telnet.expect("user:", Duration::from_secs(10));
        telnet.say("test");
        telnet.expect("password:", Duration::from_secs(10));
        telnet.say("test");
        telnet.expect("Telnet Server", Duration::from_secs(10));
        telnet.say("CHAT");
        telnet.expect("Please enter your Name", Duration::from_secs(10));
        telnet.say("Vic");
        telnet.expect("LinBPQ chat under test", Duration::from_secs(10));
        telnet
    }

    fn until_listed(&self, telnet: &mut Telnet, line: &str) {
        let deadline = Instant::now() + LINKED_WITHIN;
        loop {
            telnet.say("/U");
            match telnet.try_expect(line, Duration::from_secs(5)) {
                Ok(_) => return,
                Err(why) if Instant::now() >= deadline => panic!("{why}\n{}", self.logs()),
                Err(_) => {}
            }
        }
    }
}

fn each_lists_the_others_user_and_shows_what_it_says(network: &Network) {
    let mut ours = network.ours("K1ABC");
    let mut theirs = network.theirs();

    network.until_listed(&mut ours, "\n  VK3XX @ W9BPQ-4\r\n");
    network.until_listed(&mut theirs, "\nK1ABC  at LEMCHT    K1ABC,  [General] Idle for");

    ours.say("Hello from urf");
    theirs.expect("K1ABC  : Hello from urf\r", SHOWN_WITHIN);

    theirs.say("Hello from LinBPQ");
    ours.expect("\nVK3XX: Hello from LinBPQ\r\n", SHOWN_WITHIN);
}

#[test]
#[ignore = "stands LinBPQ and a live packetd up: tools/interop.sh"]
fn linbpqs_chat_calls_ours_and_each_lists_the_others_user_and_shows_what_it_says() {
    each_lists_the_others_user_and_shows_what_it_says(&Network::start("LEMCHT:N7LEM-2"));
}

#[test]
#[ignore = "stands LinBPQ and a live packetd up: tools/interop.sh"]
fn ours_calls_linbpqs_chat_and_each_lists_the_others_user_and_shows_what_it_says() {
    each_lists_the_others_user_and_shows_what_it_says(&Network::start(
        "LEMCHT:N7LEM-2|C NOWHERE\\r\\n",
    ));
}
