// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::{Duration, Instant};

use testkit::ipmodemd;
use testkit::linbpq;
use testkit::linbpq::{Config, Node, bpq_config, linbpq_bin};
use testkit::packetd::{Bins, Netrom, Packetd, Station};
use testkit::{ChildGuard, Telnet, free_ports, write_file};

use interop::stationd as support;
use messagesd_client::message::Requester;
use urf::dial::Address;
use urf_mail::message;
use urf_mail::message::testing::{originator, station};

const WITHIN: Duration = Duration::from_secs(30);
const LINKED_WITHIN: Duration = Duration::from_secs(240);

const BPQ_BBS: &str = "APPLICATION 1,BBS,,W9BPQ-1,BPQBBS,255";
const BPQ_CHAT: &str = "APPLICATION 2,CHAT,,W9BPQ-4,BPQCHT,255";

const BPQ_SYSOP: u32 = 8;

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

const TEXT_TO_BPQ: &str = r#"        forward_remote {
            id "W9BPQ"
            at_calls {
                - "W9BPQ"
            }
            mbl
            fwd_interval 0
            ax25 port="udp"
            connect_script {
                - "C W9BPQ-1"
            }
        }
"#;

const TEXT_FROM_BPQ: &str = r#"        filters {
            rej_to {
                - "SPAM"
            }
        }
"#;

fn station_config(data: &Path, tnc: &str, bbs: &str, services: &str) -> String {
    format!(
        r#"{}{tnc}services {{
    telnet {{
        address tcp "127.0.0.1" 0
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

#[derive(Clone, Copy)]
enum BpqForwards {
    AtOnce,
    WhenVk3xxSaysSo,
}

fn bpq_mail_config(filters: &str, forwards: BpqForwards) -> String {
    let stats = ",".repeat(25);
    let (at_once, interval, vk3xx_flags) = match forwards {
        BpqForwards::AtOnce => (1, 10, 0),
        BpqForwards::WhenVk3xxSaysSo => (0, 3600, BPQ_SYSOP),
    };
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
{filters}}};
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
    FWDNewImmediately = {at_once};
    FwdInterval = {interval};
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
  VK3XX = "Vic^^W9BPQ^^^^^0^{vk3xx_flags}^0^0^0^0^0^{stats}^{stats}";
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
        let [bpq_udp, packetd_udp, linbpq_telnet] = free_ports::<3>();
        let mut children = Vec::new();

        let bpq = dir.path().join("linbpq");
        std::fs::create_dir_all(&bpq).unwrap();
        let config = bpq_config(&Config {
            nodecall: "W9BPQ",
            alias: "BPQNOD",
            peers: &[("N7LEM", packetd_udp), ("VK3XX", packetd_udp)],
            udp: bpq_udp,
            telnet: linbpq_telnet,
            globals: setup.applications,
            ..Config::default()
        });
        for (name, contents) in &setup.bpq_files {
            write_file(&bpq, name, contents);
        }
        children.push(linbpq::start(
            &linbpq,
            &bpq,
            &config,
            linbpq_telnet,
            &bpq.join("linbpq.log"),
            &["mail", "chat"],
        ));

        let (ipmodemd, modem) = ipmodemd::Config::serving()
            .bind(packetd_udp)
            .peer("2m", "W9BPQ", bpq_udp)
            .start(&bins, &dir.path().join("ipmodemd.log"));
        children.push(ipmodemd);

        let station = Station::new("N7LEM", &modem)
            .port("udp", "2m")
            .block(&Netrom::every(5).forgetting_after(30).kdl())
            .netrom_alias("LEMNOD")
            .reserve_netrom("N7LEM-2")
            .netrom_route(r#"route "W9BPQ" port="udp" quality=200"#);
        let packetd = Packetd::configured(&bins, dir.path(), "packetd", &station);
        let tnc = packetd.tnc();
        children.push(packetd.child);

        let data = dir.path().join("data");
        support::add_sysop(&data, "N7LEM", "s3cret");
        let config = station_config(&data, &tnc, setup.bbs, setup.services);
        let mut stationd = support::stationd_up(dir.path(), &config, support::DEBUG);
        let ours_telnet = stationd.bound("telnet", Duration::from_secs(20)).port();
        children.push(stationd);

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

    fn operator_when_linbpq_knows(&self, nodes: &[&str]) -> Node {
        let deadline = Instant::now() + LINKED_WITHIN;
        let mut operator = self.operator();
        loop {
            operator.say("NODES");
            let heard = operator.try_expect("}", WITHIN).unwrap_or_default();
            let heard = heard + &operator.try_expect("\r", WITHIN).unwrap_or_default();
            if nodes.iter().all(|node| heard.contains(node)) {
                return operator;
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

impl Network {
    fn sysop(&self) -> Telnet {
        let mut telnet = support::with_a_password(self.ours_telnet, "N7LEM", "s3cret").unwrap();
        telnet.expect("N7LEM > ", WITHIN);
        telnet
    }

    fn our_messages(&self) -> messagesd_client::message::Handle {
        let socket = self.dir.path().join("sockets/messagesd.sock");
        messagesd_client::Client::at(&Address::Unix(socket)).messages
    }

    fn linbpq_bbs_log(&self) -> String {
        let Ok(logs) = std::fs::read_dir(self.dir.path().join("linbpq/logs")) else {
            return String::new();
        };
        let mut paths: Vec<_> = logs
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().ends_with("_BBS.txt"))
            .collect();
        paths.sort();
        paths.iter().map(|path| std::fs::read_to_string(path).unwrap()).collect()
    }
}

fn post(bbs: &mut Telnet, number: u32, to: &str, subject: &str, text: &str) {
    bbs.say(&format!("SP {to} @ W9BPQ"));
    bbs.expect("Subject:", WITHIN);
    bbs.say(subject);
    bbs.expect("/EX", WITHIN);
    bbs.say(text);
    bbs.say("/EX");
    bbs.expect(&format!("Message /K1ABC/SENT/{number} saved.\r\nK1ABC BBS>"), WITHIN);
}

fn exchanged_after(our_sid: &str, bbs_log: &str) -> Vec<String> {
    bbs_log
        .lines()
        .filter_map(|line| {
            let (flag, rest) = line.get("YYMMDD HH:MM:SS ".len()..)?.split_at_checked(1)?;
            let text = rest.strip_prefix("N7LEM     ")?;
            matches!(flag, "<" | ">").then(|| format!("{flag}{}", without_the_time(text)))
        })
        .skip_while(|line| line.strip_prefix('<') != Some(our_sid))
        .collect()
}

fn without_the_time(line: &str) -> &str {
    match line.split_once(' ') {
        Some((stamp, rest)) if stamp.starts_with("R:") => rest,
        _ => line,
    }
}

const UNSAID: &str = "\u{0}never";

fn undated(read: &str) -> Vec<&str> {
    read.lines()
        .filter(|line| !line.starts_with("Date/Time: ") && !line.starts_with("R:"))
        .collect()
}

#[test]
fn linbpq_calls_our_node_bbs_and_chat_and_each_answers_in_a_process_of_its_own() {
    let network = Network::start(&Setup { services: CHAT, ..plain() });
    network.operator_when_linbpq_knows(&["LEMNOD:N7LEM ", "LEMCHT:N7LEM-2"]);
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
fn a_message_posted_on_each_bbs_reaches_the_other() {
    let network = Network::start(&Setup {
        applications: &[BPQ_BBS],
        bpq_files: vec![("linmail.cfg", bpq_mail_config("", BpqForwards::AtOnce))],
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
    ours.expect("Message /K1ABC/SENT/1 saved.\r\nK1ABC BBS>", WITHIN);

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

    ours.try_expect("*** N7LEM: new message from VK3XX: Hello from LinBPQ\r\n", LINKED_WITHIN)
        .unwrap_or_else(|why| panic!("{why}\n{}", network.logs()));
    ours.say("L");
    let listed = ours.expect("K1ABC BBS>", WITHIN);
    assert_eq!(
        listed,
        "L\r\n   ID Typ Stat From       To         Subject\r\n    1 P   N    VK3XX      K1ABC      Hello from LinBPQ\r\nK1ABC BBS>"
    );
    ours.say("R 1");
    let read = ours.expect("K1ABC BBS>", WITHIN);
    assert_eq!(
        undated(&read),
        [
            " R 1",
            "Message /K1ABC/1 P N",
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
fn as_text_linbpq_takes_two_new_messages_and_refuses_a_known_bid_and_a_filtered_addressee() {
    let network = Network::start(&Setup {
        applications: &[BPQ_BBS],
        bpq_files: vec![(
            "linmail.cfg",
            bpq_mail_config("  RejTo = \"SPAM\";\n", BpqForwards::AtOnce),
        )],
        bbs: TEXT_TO_BPQ,
        ..plain()
    });

    let mut theirs = network.operator();
    theirs.say("BBS");
    theirs
        .try_expect("de W9BPQ>", WITHIN)
        .unwrap_or_else(|why| panic!("{why}\n{}", network.logs()));
    theirs.say("SP VK3XX @ W9BPQ $1_N7LEM");
    theirs.expect("Enter Title (only):", WITHIN);
    theirs.say("Already here");
    theirs.expect("Enter Message Text (end with /ex or ctrl/z)", WITHIN);
    theirs.say("Posted on W9BPQ.");
    theirs.say("/EX");
    theirs.expect("Message: 1 Bid:  1_N7LEM Size: 18\r\nde W9BPQ>", WITHIN);

    let mut ours = network.ours("K1ABC");
    ours.say("BBS");
    ours.expect("K1ABC BBS>", WITHIN);
    post(&mut ours, 1, "VK3XX", "Known BID", "The first text.");
    post(&mut ours, 2, "VK3XX", "New", "The second text.");
    post(&mut ours, 3, "SPAM", "Filtered", "The third text.");
    post(&mut ours, 4, "VK3XX", "New again", "The fourth and last text.");

    let mut sysop = network.sysop();
    sysop.say("BBS");
    sysop.expect("N7LEM BBS>", WITHIN);
    sysop.say("FWD W9BPQ NOW");
    sysop.expect("Forwarding Started\r\n", WITHIN);

    let bbs_log = network.until_listed_on(|| network.linbpq_bbs_log(), "<N7LEM     B\r\n");
    let version = env!("CARGO_PKG_VERSION");
    let exchanged = exchanged_after(&format!("[ubb-{version}-H$]"), &bbs_log);
    assert_eq!(
        exchanged,
        [
            format!("<[ubb-{version}-H$]").as_str(),
            ">>",
            "<SP VK3XX @ W9BPQ < K1ABC $1_N7LEM",
            ">NO - BID",
            ">>",
            "<SP VK3XX @ W9BPQ < K1ABC $2_N7LEM",
            ">OK",
            "<New",
            &format!("<2@N7LEM ubb{version}"),
            "<",
            "<The second text.",
            "</EX",
            ">>",
            "<SP SPAM @ W9BPQ < K1ABC $3_N7LEM",
            ">NO - REJECTED",
            ">>",
            "<SP VK3XX @ W9BPQ < K1ABC $4_N7LEM",
            ">OK",
            "<New again",
            &format!("<4@N7LEM ubb{version}"),
            "<",
            "<The fourth and last text.",
            "</EX",
            ">>",
            "<B",
        ],
        "LinBPQ's log:\n{bbs_log}\n{}",
        network.logs()
    );

    let mut read = |number: u32| {
        theirs.say(&format!("R {number}"));
        theirs
            .try_expect("de W9BPQ>", WITHIN)
            .unwrap_or_else(|why| panic!("{why}\nLinBPQ's log:\n{bbs_log}"))
    };
    assert_eq!(
        undated(&read(1)),
        [
            "",
            "From: VK3XX",
            "To: VK3XX",
            "Type/Status: PN",
            "Bid: 1_N7LEM",
            "Title: Already here",
            "",
            "Posted on W9BPQ.",
            "",
            "",
            "[End of Message #1 from VK3XX]",
            "de W9BPQ>",
        ],
        "LinBPQ's log:\n{bbs_log}"
    );
    assert_eq!(
        undated(&read(2)),
        [
            "",
            "From: K1ABC",
            "To: VK3XX",
            "Type/Status: PN",
            "Bid: 2_N7LEM",
            "Title: New",
            "",
            "",
            "The second text.",
            "",
            "",
            "[End of Message #2 from K1ABC]",
            "de W9BPQ>",
        ],
        "LinBPQ's log:\n{bbs_log}"
    );
    assert_eq!(
        undated(&read(3)),
        [
            "",
            "From: K1ABC",
            "To: VK3XX",
            "Type/Status: PN",
            "Bid: 4_N7LEM",
            "Title: New again",
            "",
            "",
            "The fourth and last text.",
            "",
            "",
            "[End of Message #3 from K1ABC]",
            "de W9BPQ>",
        ],
        "LinBPQ's log:\n{bbs_log}"
    );
    assert_eq!(
        undated(&read(4)),
        ["", "Message 4 not found", "de W9BPQ>"],
        "LinBPQ's log:\n{bbs_log}"
    );

    let mut node = network.sysop();
    let history = network.until_listed_on(
        || {
            node.say("FWDSTAT");
            node.expect("N7LEM > ", WITHIN)
        },
        "Dest: W9BPQ\r\n",
    );
    let partner = history.lines().find(|line| line.starts_with("  W9BPQ "));
    let columns: Vec<&str> = partner.unwrap_or_default().split_whitespace().collect();
    let [partner, _round_trip, delivered, failed, rate, _hops, bytes] = columns[..] else {
        panic!("no line of W9BPQ: {history}\nLinBPQ's log:\n{bbs_log}");
    };
    assert_eq!(
        [partner, delivered, failed, rate, bytes],
        ["W9BPQ", "1", "0", "100%", "111"],
        "{history}\nLinBPQ's log:\n{bbs_log}"
    );

    ours.say("L SENT/1-4");
    let listed = ours.expect("K1ABC BBS>", WITHIN);
    let sent: Vec<&str> = listed.lines().filter(|line| line.contains(" K1ABC ")).collect();
    assert_eq!(
        sent,
        [
            "    1 P   F    K1ABC      VK3XX      Known BID",
            "    2 P   F    K1ABC      VK3XX      New",
            "    3 P   F    K1ABC      SPAM       Filtered",
            "    4 P   F    K1ABC      VK3XX      New again",
        ],
        "{listed}\nLinBPQ's log:\n{bbs_log}"
    );
}

fn post_on_linbpq(bbs: &mut Node, number: u32, to: &str, bid: &str, subject: &str, text: &str) {
    bbs.say(&format!("SP {to} @ N7LEM ${bid}"));
    bbs.expect("Enter Title (only):", WITHIN);
    bbs.say(subject);
    bbs.expect("Enter Message Text (end with /ex or ctrl/z)", WITHIN);
    bbs.say(text);
    bbs.say("/EX");
    let size = text.len() + "\r\n".len();
    bbs.expect(&format!("Message: {number} Bid:  {bid} Size: {size}\r\nde W9BPQ>"), WITHIN);
}

#[test]
fn linbpq_calls_us_and_sends_as_text_two_new_messages_and_not_the_two_we_refuse() {
    let bbs = format!("{TEXT_FROM_BPQ}{TEXT_TO_BPQ}");
    let network = Network::start(&Setup {
        applications: &[BPQ_BBS],
        bpq_files: vec![("linmail.cfg", bpq_mail_config("", BpqForwards::WhenVk3xxSaysSo))],
        bbs: &bbs,
        ..plain()
    });

    let mut ours = network.ours("K1ABC");
    ours.say("BBS");
    ours.expect("K1ABC BBS>", WITHIN);
    post(&mut ours, 1, "VK3XX", "Already here", "Posted on N7LEM.");

    let mut theirs = network.operator();
    theirs.say("BBS");
    theirs
        .try_expect("de W9BPQ>", WITHIN)
        .unwrap_or_else(|why| panic!("{why}\n{}", network.logs()));
    post_on_linbpq(&mut theirs, 1, "K1ABC", "1_W9BPQ", "New", "The first text.");
    post_on_linbpq(&mut theirs, 2, "K1ABC", "1_N7LEM", "Known BID", "The second text.");
    post_on_linbpq(&mut theirs, 3, "SPAM", "3_W9BPQ", "Filtered", "The third text.");
    post_on_linbpq(&mut theirs, 4, "K1ABC", "4_W9BPQ", "New again", "The fourth and last text.");
    theirs.say("FWD N7LEM NOW");
    theirs
        .try_expect("Forwarding Started\r\nde W9BPQ>", WITHIN)
        .unwrap_or_else(|why| panic!("{why}\n{}", network.logs()));

    let bbs_log =
        network.until_listed_on(|| network.linbpq_bbs_log(), "<N7LEM     73 de N7LEM\r\n");
    let logs = format!("LinBPQ's log:\n{bbs_log}\n{}", network.logs());
    let version = env!("CARGO_PKG_VERSION");
    let exchanged = exchanged_after(&format!("[ubb-{version}-H$]"), &bbs_log);
    let their_version = exchanged
        .iter()
        .find_map(|line| line.strip_prefix(">[BPQ-")?.strip_suffix("-IHJM$]"))
        .unwrap_or_else(|| panic!("LinBPQ sent no SID for text: {exchanged:?}\n{logs}"));
    let (their_release, _build) = their_version.rsplit_once('.').unwrap();
    let routed = |number: u32| format!("{number}@W9BPQ. LinBPQ{their_release}");
    assert_eq!(
        exchanged,
        [
            format!("<[ubb-{version}-H$]").as_str(),
            "<Welcome to the BBS, W9BPQ.",
            "<1 message, 0 new for you.",
            "<W9BPQ BBS>",
            &format!(">[BPQ-{their_version}-IHJM$]"),
            "<W9BPQ BBS>",
            ">SP K1ABC @ N7LEM < VK3XX $1_W9BPQ",
            "<OK",
            ">New",
            &format!(">{}", routed(1)),
            ">",
            ">\r/ex",
            "<W9BPQ BBS>",
            ">SP K1ABC @ N7LEM < VK3XX $1_N7LEM",
            "<NO - BID",
            "<W9BPQ BBS>",
            ">SP SPAM @ N7LEM < VK3XX $3_W9BPQ",
            "<NO - REJECTED",
            "<W9BPQ BBS>",
            ">SP K1ABC @ N7LEM < VK3XX $4_W9BPQ",
            "<OK",
            ">New again",
            &format!(">{}", routed(4)),
            ">",
            ">\r/ex",
            "<W9BPQ BBS>",
            ">F>",
            "<73 de N7LEM",
        ],
        "{logs}"
    );

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (stored, next) = runtime.block_on(async {
        let messages = network.our_messages();
        let mut stored = Vec::new();
        for id in [2, 3].map(message::Id) {
            let header = messages.get_header(id, Requester::Station).await.expect(&logs);
            let body = messages.read_body(id, Requester::Station).await.expect(&logs);
            let body = String::from_utf8(body.to_vec()).unwrap();
            stored.push((
                header.from,
                header.dst,
                header.bid.to_string(),
                header.subject,
                without_the_time(&body).to_owned(),
            ));
        }
        (stored, messages.next_id().await.expect(&logs))
    });
    assert_eq!(
        stored,
        [
            (
                originator("VK3XX"),
                station("K1ABC", "N7LEM"),
                "1_W9BPQ".to_owned(),
                "New".into(),
                format!("{}\n\nThe first text.\n", routed(1)),
            ),
            (
                originator("VK3XX"),
                station("K1ABC", "N7LEM"),
                "4_W9BPQ".to_owned(),
                "New again".into(),
                format!("{}\n\nThe fourth and last text.\n", routed(4)),
            ),
        ],
        "{logs}"
    );
    assert_eq!(next, message::Id(4), "{logs}");

    let sent = [
        (1, "K1ABC", "1_W9BPQ", "New", "The first text."),
        (2, "K1ABC", "1_N7LEM", "Known BID", "The second text."),
        (3, "SPAM", "3_W9BPQ", "Filtered", "The third text."),
        (4, "K1ABC", "4_W9BPQ", "New again", "The fourth and last text."),
    ];
    for (number, to, bid, title, text) in sent {
        theirs.say(&format!("R {number}"));
        let read =
            theirs.try_expect("de W9BPQ>", WITHIN).unwrap_or_else(|why| panic!("{why}\n{logs}"));
        assert_eq!(
            undated(&read),
            [
                "",
                "From: VK3XX",
                &format!("To: {to}"),
                "Type/Status: PF",
                &format!("Bid: {bid}"),
                &format!("Title: {title}"),
                "",
                text,
                "",
                "",
                &format!("[End of Message #{number} from VK3XX]"),
                "de W9BPQ>",
            ],
            "{logs}"
        );
    }
}

#[test]
fn a_node_connect_from_a_spawned_ubbnode_reaches_linbpq_from_the_callers_flipped_ssid() {
    let network = Network::start(&plain());
    let mut operator = network.operator_when_linbpq_knows(&["LEMNOD:N7LEM"]);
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
    let (banner, links) = users
        .trim_start_matches('\n')
        .split_once("\r\n")
        .unwrap_or_else(|| panic!("no banner line before the links: {users:?}"));
    assert!(banner.starts_with("BPQNOD:W9BPQ} G8BPQ Network System "), "{banner:?}");
    assert_eq!(
        links,
        "TNC Uplink Port 2/1(VK3XX-1)       <--> Circuit(LEMNOD:N7LEM VK3XX-1)\r\nUplink 1(VK3XX-14)"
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
fn linbpqs_chat_calls_ours_and_each_lists_the_others_user_and_shows_what_it_says() {
    each_chat_lists_the_others_user_and_shows_what_it_says(&chat_network("LEMCHT:N7LEM-2"));
}

#[test]
fn ours_calls_linbpqs_chat_and_each_lists_the_others_user_and_shows_what_it_says() {
    each_chat_lists_the_others_user_and_shows_what_it_says(&chat_network(
        "LEMCHT:N7LEM-2|C NOWHERE\\r\\n",
    ));
}
