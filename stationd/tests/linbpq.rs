// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::{Duration, Instant};

use testkit::linbpq::{Node, bpq_config, linbpq_bin};
use testkit::packetd::{Address, Bins, Packetd, Station};
use testkit::{ChildGuard, Telnet, free_ports, spawn, wait_for_port, write_file};

mod support;

const WITHIN: Duration = Duration::from_secs(30);
const LINKED_WITHIN: Duration = Duration::from_secs(240);

const BPQ_BBS: &str = "APPLICATION 1,BBS,,W9BPQ-1,BPQBBS,255";
const BPQ_CHAT: &str = "APPLICATION 2,CHAT,,W9BPQ-4,BPQCHT,255";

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

const CHAT: &str = r#"    chat {
        welcome "Welcome to chat!"
        address ax25 "N7LEM-2"
        address netrom "LEMCHT" quality=255
        link {
            remote "W9BPQ-4"
            alias "BPQCHT"
        }
    }
"#;

const FORWARD_TO_BPQ: &str = r#"        forward_remote {
            id "W9BPQ"
            at_calls {
                - "W9BPQ"
            }
            send_new #true
            fwd_interval 10
            ax25 port="udp"
            connect_script {
                - "C W9BPQ-1"
            }
        }
"#;

fn station_config(data: &Path, sessions: &str, telnet: u16, bbs: &str, services: &str) -> String {
    format!(
        r#"{}tnc {{
    address {sessions}
}}
services {{
    telnet {{
        address tcp "127.0.0.1" {telnet}
    }}
    node {{
        address netrom "LEMNOD" quality=200
    }}
    bbs {{
        address ax25 "N7LEM-1"
{bbs}    }}
{services}}}
"#,
        support::station(data)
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

fn bpq_mail_config() -> String {
    let stats = ",".repeat(25);
    format!(
        r#"main :
{{
  Streams = 10;
  BBSApplNum = 1;
  BBSName = "W9BPQ";
  SYSOPCall = "W9BPQ";
  Log_BBS = 1;
  WelcomeMsg = "Hello $I.\r\n";
  NewUserWelcomeMsg = "Hello $I.\r\n";
  Prompt = "de W9BPQ>\r\n";
  NewUserPrompt = "de W9BPQ>\r\n";
  ExpertPrompt = "de W9BPQ>\r\n";
  MaxTXSize = 99999;
  MaxRXSize = 99999;
}};
BBSForwarding :
{{
  N7LEM :
  {{
    TOCalls = "";
    ConnectScript = "C 1 N7LEM-1";
    ATCalls = "N7LEM";
    HRoutes = "";
    HRoutesP = "";
    FWDTimes = "";
    Enabled = 1;
    RequestReverse = 0;
    AllowBlocked = 1;
    AllowCompressed = 1;
    UseB1Protocol = 0;
    UseB2Protocol = 0;
    SendCTRLZ = 0;
    FWDPersonalsOnly = 0;
    FWDNewImmediately = 1;
    FwdInterval = 10;
    RevFWDInterval = 0;
    MaxFBBBlock = 10000;
    ConTimeout = 120;
    BBSHA = "";
  }};
}};
BBSUsers :
{{
  W9BPQ = "^^^^^^^0^16^0^1^0^0^0^{stats}^{stats}";
  N7LEM = "^^^^^^^0^16^0^2^0^0^0^{stats}^{stats}";
  VK3XX = "Vic^^W9BPQ^^^^^0^0^0^0^0^0^0^{stats}^{stats}";
}};
"#
    )
}

struct Setup<'a> {
    applications: &'a [&'a str],
    bpq_files: Vec<(&'a str, String)>,
    bbs: &'a str,
    services: &'a str,
}

fn plain() -> Setup<'static> {
    Setup { applications: &[], bpq_files: Vec::new(), bbs: "", services: "" }
}

struct Network {
    dir: tempfile::TempDir,
    linbpq_telnet: u16,
    ours_telnet: u16,
    children: Vec<ChildGuard>,
}

impl Network {
    fn start(setup: &Setup<'_>) -> Self {
        let bins = Bins::from_env();
        let linbpq = linbpq_bin();
        let dir = tempfile::tempdir().unwrap();
        let [bpq_udp, packetd_udp, linbpq_telnet, modem, ours_telnet] = free_ports::<5>();
        let mut children = Vec::new();

        let bpq = dir.path().join("linbpq");
        std::fs::create_dir_all(&bpq).unwrap();
        let config = bpq_config(
            "W9BPQ",
            "BPQNOD",
            &[("N7LEM", packetd_udp), ("VK3XX", packetd_udp)],
            bpq_udp,
            linbpq_telnet,
            false,
            setup.applications,
        );
        write_file(&bpq, "bpq32.cfg", &config);
        for (name, contents) in &setup.bpq_files {
            write_file(&bpq, name, contents);
        }
        children.push(spawn(
            Path::new("/bin/sh"),
            &[
                "-c",
                r#"cd "$0" && exec "$1" -c "$0" -l "$0" -d "$0" mail chat"#,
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
        let sessions = packetd.sessions.kdl();
        children.push(packetd.child);

        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let config = station_config(&data, &sessions, ours_telnet, setup.bbs, setup.services);
        children.push(support::stationd_up(dir.path(), &config, support::DEBUG));
        wait_for_port("stationd", ours_telnet, Duration::from_secs(20));

        Self { dir, linbpq_telnet, ours_telnet, children }
    }

    fn logs(&self) -> String {
        let mut logs: String = self
            .children
            .iter()
            .map(|child| format!("\n{}:\n{}\n", child.name(), child.tail()))
            .collect();
        if let Ok(ubbnode) = std::fs::read_to_string(self.dir.path().join("data/ubbnode.log")) {
            logs.push_str(&format!("\nubbnode:\n{ubbnode}"));
        }
        logs
    }

    fn operator(&self) -> Node {
        Node::login(self.linbpq_telnet)
    }

    fn ours(&self, callsign: &str) -> Telnet {
        let mut telnet = Telnet::connect(self.ours_telnet, Duration::from_secs(10));
        telnet.expect("user: ", Duration::from_secs(10));
        telnet.say(callsign);
        telnet.expect("N7LEM > ", Duration::from_secs(10));
        telnet
    }

    fn until_linbpq_knows(&self, nodes: &[&str]) {
        let deadline = Instant::now() + LINKED_WITHIN;
        let mut operator = self.operator();
        loop {
            operator.say("NODES");
            let heard = operator.try_expect("}", WITHIN).unwrap_or_default();
            let heard = heard + &operator.try_expect("\r", WITHIN).unwrap_or_default();
            if nodes.iter().all(|node| heard.contains(node)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "LinBPQ never knew {nodes:?}: {heard}\n{}",
                self.logs()
            );
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    fn call_in(&self, call: &str, answer: &str) -> String {
        let mut operator = self.operator();
        operator.say(&format!("C 1 {call}"));
        let heard = operator
            .try_expect(answer, WITHIN)
            .unwrap_or_else(|why| panic!("{why}\n{}", self.logs()));
        operator.say("B");
        let _ = operator.try_expect(UNSAID, WITHIN);
        heard
    }

    fn until_listed_on<F: FnMut() -> String>(&self, mut listing: F, subject: &str) -> String {
        let deadline = Instant::now() + LINKED_WITHIN;
        loop {
            let listed = listing();
            if listed.contains(subject) {
                return listed;
            }
            assert!(Instant::now() < deadline, "{subject:?} never came: {listed}\n{}", self.logs());
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

const UNSAID: &str = "\u{0}never";

fn undated(read: &str) -> Vec<&str> {
    read.lines()
        .filter(|line| !line.starts_with("Date/Time: ") && !line.starts_with("R:"))
        .collect()
}

#[test]
#[ignore = "stands LinBPQ up: tools/interop.sh"]
fn linbpq_calls_our_node_bbs_and_chat_and_each_answers_in_a_process_of_its_own() {
    let network = Network::start(&Setup { services: CHAT, ..plain() });
    network.until_linbpq_knows(&["LEMNOD:N7LEM ", "LEMCHT:N7LEM-2"]);
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        [
            network.call_in("N7LEM", "N7LEM > "),
            network.call_in("N7LEM-1", "BBS>"),
            network.call_in("N7LEM-2", "Welcome to chat!"),
        ],
        [
            "\r\n\r\nBPQNOD:W9BPQ} Connected to LEMNOD:N7LEM\r\nN7LEM > ".to_owned(),
            format!(
                "\r\n\r\nBPQNOD:W9BPQ}} Connected to N7LEM-1\r\n[ubb-{version}-FHB$]\r\nWelcome to the BBS, VK3XX.\r\n0 messages, 0 new for you.\r\nVK3XX BBS>"
            ),
            "\r\n\r\nBPQNOD:W9BPQ} Connected to LEMCHT:N7LEM-2\r\nWelcome to chat!".to_owned(),
        ],
        "{}",
        network.logs()
    );
}

#[test]
#[ignore = "stands LinBPQ up: tools/interop.sh"]
fn a_message_posted_on_each_bbs_reaches_the_other() {
    let network = Network::start(&Setup {
        applications: &[BPQ_BBS],
        bpq_files: vec![("linmail.cfg", bpq_mail_config())],
        bbs: FORWARD_TO_BPQ,
        ..plain()
    });

    let mut ours = network.ours("K1ABC");
    ours.say("BBS");
    ours.expect("K1ABC BBS>", WITHIN);
    ours.say("SP VK3XX @ W9BPQ");
    ours.expect("Subject:", WITHIN);
    ours.say("Hello from urf");
    ours.expect("/EX", WITHIN);
    ours.say("Posted on N7LEM.");
    ours.say("/EX");
    ours.expect("Message 1 saved.\r\nK1ABC BBS>", WITHIN);

    let mut theirs = network.operator();
    theirs.say("BBS");
    theirs
        .try_expect("de W9BPQ>", WITHIN)
        .unwrap_or_else(|why| panic!("{why}\n{}", network.logs()));
    let listed = network.until_listed_on(
        || {
            theirs.say("L");
            theirs.expect("de W9BPQ>", WITHIN)
        },
        "Hello from urf",
    );
    assert!(
        listed
            .lines()
            .any(|line| line.ends_with(" PN      51 VK3XX  @W9BPQ  K1ABC  Hello from urf")),
        "{listed}"
    );
    theirs.say("R 1");
    let read = theirs.expect("de W9BPQ>", WITHIN);
    assert_eq!(
        undated(&read),
        [
            "",
            "From: K1ABC",
            "To: VK3XX",
            "Type/Status: PN",
            "Bid: 1_N7LEM",
            "Title: Hello from urf",
            "",
            "",
            "Posted on N7LEM.",
            "",
            "[End of Message #1 from K1ABC]",
            "de W9BPQ>",
        ],
        "{read:?}"
    );

    theirs.say("SP K1ABC @ N7LEM");
    theirs.expect("Enter Title (only):", WITHIN);
    theirs.say("Hello from LinBPQ");
    theirs.expect("Enter Message Text (end with /ex or ctrl/z)", WITHIN);
    theirs.say("Posted on W9BPQ.");
    theirs.say("/EX");
    theirs.expect("Message: 2 Bid:  2_W9BPQ Size: 18\r\nde W9BPQ>", WITHIN);

    let listed = network.until_listed_on(
        || {
            ours.say("L");
            ours.expect("K1ABC BBS>", WITHIN)
        },
        "Hello from LinBPQ",
    );
    assert_eq!(
        listed,
        " L\r\n   ID Typ Stat From       To         Subject\r\n    2 P   N    VK3XX      K1ABC      Hello from LinBPQ\r\nK1ABC BBS>"
    );
    ours.say("R 2");
    let read = ours.expect("K1ABC BBS>", WITHIN);
    assert_eq!(
        undated(&read),
        [
            " R 2",
            "Message #2 P N",
            "From: VK3XX",
            "To: K1ABC @ N7LEM",
            "Subject: Hello from LinBPQ",
            "",
            "",
            "Posted on W9BPQ.",
            "",
            "K1ABC BBS>",
        ],
        "{read:?}"
    );
}

#[test]
#[ignore = "stands LinBPQ up: tools/interop.sh"]
fn a_node_connect_from_a_spawned_ubbnode_reaches_linbpq_from_the_callers_flipped_ssid() {
    let network = Network::start(&plain());
    let mut operator = network.operator();
    operator.say("C 1 N7LEM");
    operator
        .try_expect("N7LEM > ", WITHIN)
        .unwrap_or_else(|why| panic!("{why}\n{}", network.logs()));
    operator.say("C 1 W9BPQ");
    let connected = operator
        .try_expect("Connected\r\n", WITHIN)
        .unwrap_or_else(|why| panic!("{why}\n{}", network.logs()));
    assert_eq!(connected, "Connecting to W9BPQ on port udp...\r\nConnected\r\n");
    operator.say("USERS");
    let users = operator
        .try_expect("Uplink 1(VK3XX-14)", WITHIN)
        .unwrap_or_else(|why| panic!("{why}\n{}", network.logs()));
    assert_eq!(
        users.trim_start_matches('\n'),
        "BPQNOD:W9BPQ} G8BPQ Network System 6.0.25.39 for Linux (998)\r\nTNC Uplink Port 2/1(VK3XX-1)       <--> Downlink 1(VK3XX-1 N7LEM)\r\nUplink 1(VK3XX-14)"
    );
}

fn chat_network(other_chat_nodes: &str) -> Network {
    Network::start(&Setup {
        applications: &[BPQ_CHAT],
        bpq_files: vec![("chatconfig.cfg", bpq_chat_config(other_chat_nodes))],
        services: CHAT,
        ..plain()
    })
}

impl Network {
    fn our_chat(&self, callsign: &str) -> Telnet {
        let mut telnet = self.ours(callsign);
        telnet.say("CHAT");
        telnet.expect("Type /H for help", WITHIN);
        telnet
    }

    fn their_chat(&self) -> Telnet {
        let mut telnet = Telnet::connect(self.linbpq_telnet, Duration::from_secs(10));
        telnet.expect("user:", Duration::from_secs(10));
        telnet.say("test");
        telnet.expect("password:", Duration::from_secs(10));
        telnet.say("test");
        telnet.expect("Telnet Server", Duration::from_secs(10));
        telnet.say("CHAT");
        telnet.expect("Please enter your Name", WITHIN);
        telnet.say("Vic");
        telnet.expect("LinBPQ chat under test", WITHIN);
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

fn each_chat_lists_the_others_user_and_shows_what_it_says(network: &Network) {
    let mut ours = network.our_chat("K1ABC");
    let mut theirs = network.their_chat();

    network.until_listed(&mut ours, "\n  VK3XX @ W9BPQ-4\r\n");
    network.until_listed(&mut theirs, "\nK1ABC  at LEMCHT    K1ABC,  [General] Idle for");

    ours.say("Hello from urf");
    theirs.expect("K1ABC  : Hello from urf\r", WITHIN);

    theirs.say("Hello from LinBPQ");
    ours.expect("\nVK3XX: Hello from LinBPQ\r\n", WITHIN);
}

#[test]
#[ignore = "stands LinBPQ up: tools/interop.sh"]
fn linbpqs_chat_calls_ours_and_each_lists_the_others_user_and_shows_what_it_says() {
    each_chat_lists_the_others_user_and_shows_what_it_says(&chat_network("LEMCHT:N7LEM-2"));
}

#[test]
#[ignore = "stands LinBPQ up: tools/interop.sh"]
fn ours_calls_linbpqs_chat_and_each_lists_the_others_user_and_shows_what_it_says() {
    each_chat_lists_the_others_user_and_shows_what_it_says(&chat_network(
        "LEMCHT:N7LEM-2|C NOWHERE\\r\\n",
    ));
}
