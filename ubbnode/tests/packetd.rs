// SPDX-License-Identifier: ISC

//! Each protocol through a live packetd reaches ubbnode.
//!
//! Design: [session-daemon](/docs/sessiond/design/session-daemon.md).
//!
//! Two or three packetd instances share `ether` channels — a modem with
//! no radio in it — or a pair of `axinetd` modems peered over UDP, and
//! ubbnode attaches to one of them.  A call placed from another with
//! packetd's `call` over AX.25, NET/ROM (to the node, and to a service by
//! its alias), INP3 (from two hops away) and ROSE must reach ubbnode,
//! and an ARNGLL datagram sent to ubbnode's station must be
//! acknowledged by its engine.  With a ubbnode on each of two packetd, a
//! message posted on one BBS must reach the other over ABTP, the
//! caller having proved the password it set there.  The
//! packetd binaries are found where `PACKETD_BIN` points.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod support;

use testkit::packetd::{Address, Bins, Ether, Packetd, Station};
use testkit::{ChildGuard, Telnet, free_ports, spawn, wait_for_port, wait_for_socket, write_file};

/// A NET/ROM node broadcasting every second, with INP3 to the
/// configured neighbors when there are any, on fast timers.
fn netrom_block(routes: &str) -> String {
    format!(
        r#"
netrom {{
    quality 200
    broadcast-interval 1
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
{routes}
    inp3 {{
        max-hops 4
        rtt-interval 2
        rtt-timeout 2
        rtt-retries 1
        negative-delay 2
        positive-delay 30
    }}
}}
"#
    )
}

/// A ROSE node at `address` reaching `other_address` through `other`.
fn rose_block(address: &str, other: &str, other_address: &str) -> String {
    format!(
        r#"
rose {{
    address "{address}"
    route "{other_address}" via="{other}" port="vhf"
}}
"#
    )
}

/// ubbnode attached to the packetd serving sessions on `engine_port`,
/// with chat answering on N7LEM-2, advertised as LEMCHT.
fn ubbnode_config(data_dir: &Path, engine: &str, daemon: &Path, telnet_port: u16) -> String {
    ubbnode_config_for(
        "N7LEM",
        data_dir,
        engine,
        daemon,
        telnet_port,
        "",
        r#"
chat {
    welcome "Welcome to chat!"
    address ax25 "N7LEM-2"
    address netrom "LEMCHT" quality=255
}
"#,
    )
}

/// `mail` is what goes inside the BBS's block, and `blocks` whatever
/// other services the station runs.
fn ubbnode_config_for(
    callsign: &str,
    data_dir: &Path,
    engine: &str,
    daemon: &Path,
    telnet_port: u16,
    mail: &str,
    blocks: &str,
) -> String {
    let mail =
        if mail.is_empty() { String::new() } else { format!("    bbs {{\n{mail}\n    }}\n") };
    format!(
        r#"
station {{
    id "{callsign}"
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
    address {engine}
}}
services {{
    telnet {{
        address tcp "127.0.0.1" {telnet_port}
    }}
{mail}{blocks}
}}
"#,
        data_dir.display(),
        daemon.display()
    )
}

/// Spawn ubbnode, keeping what it logs for the diagnosis of a failure.
fn spawn_ubbnode(config: &Path) -> ChildGuard {
    testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_ubbnode")),
        &[config.to_str().expect("a path in UTF-8")],
        &config.with_extension("log"),
        &[],
    )
}

/// The live stations of one test: the modems, the packetd, and ubbnode on
/// the first packetd.  Everything is killed when it is dropped.
struct Stations {
    bin: Bins,
    dir: tempfile::TempDir,
    children: Vec<ChildGuard>,
    /// Each packetd's session port, in the order spawned.
    sessions: Vec<u16>,
    ubbnodes: Vec<ChildGuard>,
}

impl Stations {
    fn new(bin: Bins) -> Self {
        Self {
            bin,
            dir: support::scratch_dir(),
            children: Vec::new(),
            sessions: Vec::new(),
            ubbnodes: Vec::new(),
        }
    }

    /// An ether with these channels; its modem address.
    fn ether(&mut self, channels: &[&str]) -> Address {
        let ether = Ether::start(&self.bin, self.dir.path(), channels);
        self.children.push(ether.child);
        ether.at
    }

    /// A packetd named `callsign` on the modem at `modem`, serving
    /// sessions at a socket path; the path.
    fn packetd_at_socket(&mut self, callsign: &str, channel: &str, modem: &Address) -> PathBuf {
        let name = callsign.to_lowercase();
        let socket = self.dir.path().join(format!("{name}.sessions.sock"));
        let station = Station::new(callsign, modem).sessions_at(&socket).port("vhf", channel);
        let packetd = Packetd::start(&self.bin, self.dir.path(), &name, &station);
        self.children.push(packetd.child);
        socket
    }

    /// A packetd named `callsign` on the modem at `modem`, doing what
    /// `blocks` say; its session port.
    fn packetd(&mut self, callsign: &str, channel: &str, modem: &Address, blocks: &str) -> u16 {
        let station = Station::new(callsign, modem).port("vhf", channel).block(blocks);
        self.packetd_from(&callsign.to_lowercase(), &station.to_kdl())
    }

    fn packetd_from(&mut self, name: &str, kdl: &str) -> u16 {
        let packetd = Packetd::start_kdl(&self.bin, self.dir.path(), name, kdl);
        let Address::Tcp(at) = packetd.sessions else {
            panic!("{name} serves sessions at a socket, not a port");
        };
        self.children.push(packetd.child);
        self.sessions.push(at.port());
        at.port()
    }

    /// ubbnode attached to the packetd on `engine_port`; its telnet port.
    fn ubbnode(&mut self, engine_port: u16) -> u16 {
        self.ubbnode_over(&format!("url \"http://127.0.0.1:{engine_port}\""))
    }

    /// ubbnode attached to the packetd at `engine`, `url "…"` or `unix "…"`;
    /// its telnet port.
    fn ubbnode_over(&mut self, engine: &str) -> u16 {
        let [telnet_port] = free_ports::<1>();
        let data_dir = self.dir.path().join("data");
        let daemon = self.sessiond("N7LEM", &data_dir);
        let config = write_file(
            self.dir.path(),
            "ubbnode.kdl",
            &ubbnode_config(&data_dir, engine, &daemon, telnet_port),
        );
        self.ubbnodes.push(spawn_ubbnode(&config));
        wait_for_port("ubbnode", telnet_port, Duration::from_secs(20));
        telnet_port
    }

    fn sessiond(&mut self, callsign: &str, data_dir: &Path) -> PathBuf {
        let name = callsign.to_lowercase();
        let socket = self.dir.path().join(format!("sessiond-{name}.sock"));
        let config = write_file(
            self.dir.path(),
            &format!("sessiond-{name}.kdl"),
            &format!(
                "station {{\n    id \"{callsign}\"\n    storage \"{}\"\n}}\nsessions {{\n    address unix \"{}\"\n}}\n",
                data_dir.display(),
                socket.display()
            ),
        );
        let log = self.dir.path().join(format!("sessiond-{name}.log"));
        self.children.push(spawn(support::sessiond(), &[config.to_str().unwrap()], &log));
        wait_for_socket(&format!("sessiond {callsign}"), &socket, Duration::from_secs(10));
        socket
    }

    /// A ubbnode named `callsign` attached to the packetd on `engine_port`,
    /// with these mail services and blocks; its telnet port.
    fn ubbnode_as(
        &mut self,
        callsign: &str,
        engine_port: u16,
        mail_services: &str,
        blocks: &str,
    ) -> u16 {
        let [telnet_port] = free_ports::<1>();
        let name = callsign.to_lowercase();
        let data_dir = self.dir.path().join(format!("{name}-data"));
        let daemon = self.sessiond(callsign, &data_dir);
        let config = write_file(
            self.dir.path(),
            &format!("ubbnode-{name}.kdl"),
            &ubbnode_config_for(
                callsign,
                &data_dir,
                &format!("url \"http://127.0.0.1:{engine_port}\""),
                &daemon,
                telnet_port,
                mail_services,
                blocks,
            ),
        );
        self.ubbnodes.push(spawn_ubbnode(&config));
        wait_for_port(&format!("ubbnode {callsign}"), telnet_port, Duration::from_secs(20));
        telnet_port
    }

    fn sessions(&self, nth: usize) -> String {
        format!("http://127.0.0.1:{}", self.sessions[nth])
    }

    /// Run packetd's `call` with these arguments: its status, stdout and stderr.
    fn call(&self, args: &[&str]) -> (bool, String, String) {
        self.bin.place_call(args)
    }

    /// Call until ubbnode answers with `expected` on the way in and the
    /// call was placed as `over` says, since the listeners register
    /// after ubbnode is up and a route may take a moment to be learned.
    /// What the successful call printed.
    fn call_until(
        &self,
        args: &[&str],
        expected: &str,
        over: &str,
        within: Duration,
    ) -> (String, String) {
        let deadline = Instant::now() + within;
        loop {
            let (ok, stdout, stderr) = self.call(args);
            if ok && stdout.contains(expected) && stderr.contains(over) {
                return (stdout, stderr);
            }
            if Instant::now() >= deadline {
                panic!(
                    "no call {over} answered with {expected:?} within {within:?}\ncall stdout: {stdout:?}\ncall stderr: {stderr}\nubbnode said:\n{}\n{}",
                    self.ubbnode_log(),
                    self.packetd_logs()
                );
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn ubbnode_log(&self) -> String {
        self.ubbnodes.iter().map(ChildGuard::output_so_far).collect::<Vec<_>>().join("\n----\n")
    }

    fn packetd_logs(&self) -> String {
        self.children
            .iter()
            .map(|child| format!("\n{}:\n{}\n", child.name(), child.tail()))
            .collect()
    }
}

/// Two packetd on one ether channel, ubbnode on the first.
fn pair(bin: Bins, a_blocks: &str, b_blocks: &str) -> Stations {
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let a = stations.packetd("N7LEM", "2m", &modem, a_blocks);
    stations.packetd("VK2DOT", "2m", &modem, b_blocks);
    stations.ubbnode(a);
    stations
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_call_through_a_live_packetd_reaches_the_node_prompt() {
    let bin = Bins::from_env();
    let stations = pair(bin, "", "");
    let (stdout, _) = stations.call_until(
        &[
            "N7LEM",
            "--from",
            "VK2DOT",
            "--sessions",
            &stations.sessions(1),
            "--send",
            "BOGUSCMD",
            "--seconds",
            "3",
        ],
        "N7LEM > ",
        "over PROTOCOL_AX25",
        Duration::from_secs(30),
    );
    assert!(stdout.contains("Unknown command"), "the node did not refuse BOGUSCMD: {stdout:?}");
}

/// ubbnode reaches its engine over a Unix domain socket as well as
/// over TCP: attached that way, its PORTS lists the engine's port.
#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn ubbnode_attaches_to_its_engine_over_a_socket() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let socket = stations.packetd_at_socket("N7LEM", "2m", &modem);
    let telnet = stations.ubbnode_over(&format!("unix \"{}\"", socket.display()));

    let mut node = Telnet::connect(telnet, Duration::from_secs(10));
    node.expect("user: ", Duration::from_secs(10));
    node.say("VK2DOT");
    node.expect("N7LEM > ", Duration::from_secs(10));
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        node.say("PORTS");
        let seen = node.expect("N7LEM > ", Duration::from_secs(5));
        if seen.contains("tw:2m") {
            assert!(seen.contains("  1 vhf      N7LEM     tw:2m"), "{seen}");
            break;
        }
        assert!(Instant::now() < deadline, "the engine's port never showed: {seen}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn ubbnode_answers_again_once_its_engine_restarts() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let socket = stations.packetd_at_socket("N7LEM", "2m", &modem);
    stations.packetd("VK2DOT", "2m", &modem, "");
    stations.ubbnode_over(&format!("unix \"{}\"", socket.display()));
    let reaches_the_node = |stations: &Stations| {
        stations.call_until(
            &["N7LEM", "--from", "VK2DOT", "--sessions", &stations.sessions(0), "--seconds", "3"],
            "N7LEM > ",
            "over PROTOCOL_AX25",
            Duration::from_secs(60),
        )
    };
    reaches_the_node(&stations);

    drop(stations.children.remove(1));
    let station = Station::new("N7LEM", &modem).sessions_at(&socket).port("vhf", "2m");
    let again = Packetd::start(&stations.bin, stations.dir.path(), "n7lem-again", &station);
    stations.children.push(again.child);

    reaches_the_node(&stations);
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_netrom_call_reaches_the_node_prompt_and_an_alias_reaches_the_chat() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let a = stations.packetd("N7LEM", "2m", &modem, &netrom_block(""));
    let b = stations.packetd("VK2DOT", "2m", &modem, &netrom_block(""));
    stations.ubbnode(a);
    stations.ubbnode_as("VK2DOT", b, "", "");
    let (stdout, _) = stations.call_until(
        &[
            "N7LEM",
            "--from",
            "VK2DOT-5",
            "--protocol",
            "netrom",
            "--sessions",
            &stations.sessions(1),
            "--send",
            "BOGUSCMD",
            "--seconds",
            "3",
        ],
        "N7LEM > ",
        "over PROTOCOL_NETROM",
        Duration::from_secs(40),
    );
    assert!(stdout.contains("Unknown command"), "{stdout:?}");

    let (stdout, _) = stations.call_until(
        &[
            "LEMCHT",
            "--from",
            "VK2DOT-5",
            "--protocol",
            "netrom",
            "--sessions",
            &stations.sessions(1),
            "--seconds",
            "3",
        ],
        "welcome to N7LEM-2 chat",
        "connected to LEMCHT",
        Duration::from_secs(40),
    );
    assert!(stdout.contains("Welcome to chat!"), "{stdout:?}");
}

fn connect_until(node: &mut Telnet, command: &str, answered: &str, within: Duration) {
    let deadline = Instant::now() + within;
    loop {
        node.say(command);
        match node.try_expect(answered, Duration::from_secs(15)) {
            Ok(_) => return,
            Err(why) => {
                assert!(Instant::now() < deadline, "{command}: {why}");
                node.expect("N7LEM > ", Duration::from_secs(15));
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_caller_at_the_node_prompt_connects_out_over_ax25_and_netrom() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let a = stations.packetd("N7LEM", "2m", &modem, &netrom_block(""));
    let b = stations.packetd("VK2DOT", "2m", &modem, &netrom_block(""));
    let telnet = stations.ubbnode(a);
    stations.ubbnode_as(
        "VK2DOT",
        b,
        "",
        r#"
node {
    address netrom "DOTNOD" quality=200
}
chat {
    welcome "Welcome to chat!"
    address ax25 "VK2DOT-2"
}
"#,
    );

    let mut node = Telnet::connect(telnet, Duration::from_secs(10));
    node.expect("user: ", Duration::from_secs(10));
    node.say("W1AW");
    node.expect("N7LEM > ", Duration::from_secs(10));

    connect_until(&mut node, "C 1 VK2DOT-2", "welcome to VK2DOT-2 chat", Duration::from_secs(40));
    node.say("/B");
    node.expect("N7LEM > ", Duration::from_secs(30));

    connect_until(&mut node, "C DOTNOD", "VK2DOT > ", Duration::from_secs(60));
    node.say("PORTS");
    let ports = node.expect("VK2DOT > ", Duration::from_secs(30));
    assert!(ports.contains("  1 vhf      VK2DOT    tw:2m"), "{ports}");
    node.say("BYE");
    node.expect("N7LEM > ", Duration::from_secs(30));
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn an_inp3_call_from_two_hops_away_reaches_the_node_prompt() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m", "70cm"]);
    let a = stations.packetd(
        "N7LEM",
        "2m",
        &modem,
        &netrom_block(r#"    route "VK2DOT" port="vhf" quality=200 inp3=#true"#),
    );
    let b_config = format!(
        r#"
node {{
    callsign "VK2DOT"
    hamaddr "VK2DOT"
}}

sessions {{
    address tcp "127.0.0.1" 0
}}

modem "tw" {{
    address {}
}}

port "vhf" {{
    number 1
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}}

port "uhf" {{
    number 2
    modem "tw"
    channel "70cm"
    modulation "AFSK1200"
    framing "HDLC"
}}
{}
"#,
        modem.kdl(),
        netrom_block(
            "    route \"N7LEM\" port=\"vhf\" quality=200 inp3=#true\n    route \"VK3XX\" port=\"uhf\" quality=200 inp3=#true"
        )
    );
    let b = stations.packetd_from("vk2dot", &b_config);
    let c = stations.packetd(
        "VK3XX",
        "70cm",
        &modem,
        &netrom_block(r#"    route "VK2DOT" port="vhf" quality=200 inp3=#true"#),
    );
    stations.ubbnode(a);
    stations.ubbnode_as("VK2DOT", b, "", "");
    stations.ubbnode_as("VK3XX", c, "", "");

    let (stdout, _) = stations.call_until(
        &[
            "N7LEM",
            "--from",
            "VK3XX-5",
            "--protocol",
            "inp3",
            "--sessions",
            &stations.sessions(2),
            "--send",
            "BOGUSCMD",
            "--seconds",
            "3",
        ],
        "N7LEM > ",
        "over PROTOCOL_INP3",
        Duration::from_secs(60),
    );
    assert!(stdout.contains("Unknown command"), "{stdout:?}");
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_rose_call_reaches_the_node_prompt() {
    let bin = Bins::from_env();
    let stations = pair(
        bin,
        &rose_block("2080000001", "VK2DOT", "2080000002"),
        &rose_block("2080000002", "N7LEM", "2080000001"),
    );
    let (stdout, _) = stations.call_until(
        &[
            "2080000001",
            "--from",
            "VK2DOT-5",
            "--protocol",
            "rose",
            "--sessions",
            &stations.sessions(1),
            "--send",
            "BOGUSCMD",
            "--seconds",
            "3",
        ],
        "N7LEM > ",
        "over PROTOCOL_ROSE",
        Duration::from_secs(40),
    );
    assert!(stdout.contains("Unknown command"), "{stdout:?}");
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn an_arngll_datagram_to_the_node_is_acknowledged_by_its_engine() {
    let bin = Bins::from_env();
    let stations = pair(bin, "", "");
    let (ok, stdout, stderr) = stations.call(&[
        "N7LEM",
        "--from",
        "VK2DOT",
        "--protocol",
        "arngll",
        "--port",
        "vhf",
        "--msg",
        "hello from VK2DOT",
        "--sessions",
        &stations.sessions(1),
    ]);
    assert!(
        ok && stderr.contains("acknowledged by N7LEM on port vhf"),
        "the datagram was not acknowledged:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        stations.packetd_logs()
    );
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_call_over_axudp_reaches_the_node_prompt() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let [a_modem, b_modem, a_udp, b_udp] = free_ports::<4>();
    for (modem, udp, peer, name) in
        [(a_modem, a_udp, b_udp, "axinetd-a"), (b_modem, b_udp, a_udp, "axinetd-b")]
    {
        let log = stations.dir.path().join(format!("{name}.log"));
        stations.children.push(spawn(
            &stations.bin.bin("axinetd"),
            &[
                "--listen",
                &format!("127.0.0.1:{modem}"),
                "--bind",
                &format!("127.0.0.1:{udp}"),
                "--peer",
                &format!("2m=127.0.0.1:{peer}"),
            ],
            &log,
        ));
        wait_for_port(name, modem, Duration::from_secs(10));
    }
    let at = |port: u16| Address::Tcp(std::net::SocketAddr::from(([127, 0, 0, 1], port)));
    let a = stations.packetd("N7LEM", "2m", &at(a_modem), "");
    stations.packetd("VK2DOT", "2m", &at(b_modem), "");
    stations.ubbnode(a);
    let (stdout, _) = stations.call_until(
        &[
            "N7LEM",
            "--from",
            "VK2DOT",
            "--sessions",
            &stations.sessions(1),
            "--send",
            "BOGUSCMD",
            "--seconds",
            "3",
        ],
        "N7LEM > ",
        "over PROTOCOL_AX25",
        Duration::from_secs(30),
    );
    assert!(stdout.contains("Unknown command"), "{stdout:?}");
}

const ABTP_PASSWORD: &str = "n7lem-at-vk2dot";

/// Log in over telnet to the node `node` as `callsign` and enter the BBS.
fn bbs(port: u16, node: &str, callsign: &str) -> Telnet {
    let mut telnet = Telnet::connect(port, Duration::from_secs(10));
    telnet.expect("user: ", Duration::from_secs(10));
    telnet.say(callsign);
    telnet.expect(&format!("{node} > "), Duration::from_secs(10));
    telnet.say("BBS");
    telnet.expect(&format!("{callsign} BBS>"), Duration::from_secs(10));
    telnet
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_message_posted_on_one_ubbnode_reaches_another_over_abtp() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let a = stations.packetd("N7LEM", "2m", &modem, "");
    let b = stations.packetd("VK2DOT", "2m", &modem, "");
    let a_telnet = stations.ubbnode_as(
        "N7LEM",
        a,
        &format!(
            r#"
        forward_remote {{
            id "VK2DOT"
            to_calls {{
                - "VK2DOT"
            }}
            send_new #true
            ax25 port="vhf"
            abtp password="{ABTP_PASSWORD}" id="VK2DOT-3"
        }}
"#
        ),
        "",
    );
    let b_telnet = stations.ubbnode_as(
        "VK2DOT",
        b,
        r#"
        abtp {
            address ax25 "VK2DOT-3"
        }
        forward_remote {
            id "N7LEM"
        }
"#,
        "",
    );

    let mut registrar = bbs(b_telnet, "VK2DOT", "N7LEM");
    registrar.say(&format!("PASSWORD {ABTP_PASSWORD}"));
    registrar.expect("Password updated.", Duration::from_secs(10));
    drop(registrar);

    let mut sender = bbs(a_telnet, "N7LEM", "N7LEM");
    sender.say("SP VK2DOT");
    sender.expect("Subject:", Duration::from_secs(10));
    sender.say("Hello over ABTP");
    sender.expect("/EX", Duration::from_secs(10));
    sender.say("The first message to travel by ABTP.");
    sender.say("/EX");
    sender.expect("saved.", Duration::from_secs(10));

    let mut reader = bbs(b_telnet, "VK2DOT", "VK2DOT");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        reader.say("L");
        let listing = reader.expect("VK2DOT BBS>", Duration::from_secs(10));
        if listing.contains("Hello over ABTP") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the message never arrived; last listing:\n{listing}\nubbnode said:\n{}\n{}",
            stations.ubbnode_log(),
            stations.packetd_logs()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    reader.say("R 1");
    let shown = reader.expect("VK2DOT BBS>", Duration::from_secs(10));
    assert!(shown.contains("From: N7LEM"), "{shown}");
    assert!(shown.contains("To: VK2DOT"), "{shown}");
    assert!(shown.contains("The first message to travel by ABTP."), "{shown}");
    let logs = stations.ubbnode_log();
    assert!(
        logs.contains("ABTP N7LEM: authenticated"),
        "VK2DOT did not authenticate N7LEM:\n{logs}"
    );
    assert!(
        logs.contains("message #1 acknowledged"),
        "the sender did not hear the acknowledgment:\n{logs}"
    );
}
