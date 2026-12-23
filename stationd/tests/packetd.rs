// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod support;

use testkit::axinetd::Axinetd;
use testkit::packetd::{Address, Bins, Ether, Inp3, Netrom, Packetd, Station};
use testkit::{ChildGuard, Telnet, free_ports, write_file};

fn rose_node(
    address: &'static str,
    other: &'static str,
    other_address: &'static str,
) -> impl FnOnce(Station) -> Station {
    move |station| {
        station
            .block("rose {\n}\n")
            .rose(address, &format!(r#"route "{other_address}" via="{other}" port="vhf""#))
    }
}

/// Config for a stationd attached to the packetd at `packetd`, with chat
/// answering on N7LEM-2, advertised as LEMCHT.
fn station_config(data_dir: &Path, packetd: &str) -> String {
    station_config_for(
        "N7LEM",
        data_dir,
        packetd,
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

/// `mail` is what goes inside the BBS's block, and `blocks` is whatever
/// other services the station runs.
fn station_config_for(
    callsign: &str,
    data_dir: &Path,
    packetd: &str,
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
tnc {{
    address {packetd}
}}
services {{
    telnet {{
        address tcp "127.0.0.1" 0
    }}
{mail}{blocks}
}}
"#,
        data_dir.display(),
    )
}

/// The live stations of one test: the modems, the packetds, and the
/// stationds attached to them.  Everything is killed when it is dropped.
struct Stations {
    bin: Bins,
    dir: tempfile::TempDir,
    children: Vec<ChildGuard>,
    /// Each packetd's session port, in the order spawned.
    sessions: Vec<u16>,
    stationds: Vec<ChildGuard>,
}

impl Stations {
    fn new(bin: Bins) -> Self {
        Self {
            bin,
            dir: tempfile::tempdir().unwrap(),
            children: Vec::new(),
            sessions: Vec::new(),
            stationds: Vec::new(),
        }
    }

    /// Start an ether with these channels.  Returns its modem address.
    fn ether(&mut self, channels: &[&str]) -> Address {
        let ether = Ether::start(&self.bin, self.dir.path(), channels);
        self.children.push(ether.child);
        ether.at
    }

    /// Start a packetd named `callsign` on the modem at `modem`, serving
    /// sessions at a socket path.  Returns the path.
    fn packetd_at_socket(&mut self, callsign: &str, channel: &str, modem: &Address) -> PathBuf {
        let name = callsign.to_lowercase();
        let socket = self.dir.path().join(format!("{name}.sessions.sock"));
        let station = Station::new(callsign, modem).sessions_at(&socket).port("vhf", channel);
        let packetd = Packetd::start(&self.bin, self.dir.path(), &name, &station);
        self.children.push(packetd.child);
        socket
    }

    /// Start a packetd named `callsign` on the modem at `modem`, with its
    /// configuration adjusted by `with`.  Returns its session port.
    fn packetd(
        &mut self,
        callsign: &str,
        channel: &str,
        modem: &Address,
        with: impl FnOnce(Station) -> Station,
    ) -> u16 {
        let station = with(Station::new(callsign, modem).port("vhf", channel));
        self.packetd_from(&callsign.to_lowercase(), &station)
    }

    fn packetd_from(&mut self, name: &str, station: &Station) -> u16 {
        let packetd = Packetd::start(&self.bin, self.dir.path(), name, station);
        let Address::Tcp(at) = packetd.sessions else {
            panic!("{name} serves sessions at a socket, not a port");
        };
        self.children.push(packetd.child);
        self.sessions.push(at.port());
        at.port()
    }

    /// Start stationd attached to the packetd on `packetd_port`.  Returns
    /// its telnet port.
    fn stationd(&mut self, packetd_port: u16) -> u16 {
        self.stationd_over(&format!("url \"http://127.0.0.1:{packetd_port}\""))
    }

    /// Start stationd attached to the packetd at `packetd`, which is
    /// `url "…"` or `unix "…"`.  Returns its telnet port.
    fn stationd_over(&mut self, packetd: &str) -> u16 {
        let data_dir = self.dir.path().join("data");
        let config =
            write_file(self.dir.path(), "stationd.kdl", &station_config(&data_dir, packetd));
        self.spawn(&config)
    }

    /// Start a stationd named `callsign` attached to the packetd on
    /// `packetd_port`, with these mail services and blocks.  Returns its
    /// telnet port.
    fn stationd_as(
        &mut self,
        callsign: &str,
        packetd_port: u16,
        mail_services: &str,
        blocks: &str,
    ) -> u16 {
        let name = callsign.to_lowercase();
        let data_dir = self.dir.path().join(format!("{name}-data"));
        let config = write_file(
            self.dir.path(),
            &format!("stationd-{name}.kdl"),
            &station_config_for(
                callsign,
                &data_dir,
                &format!("url \"http://127.0.0.1:{packetd_port}\""),
                mail_services,
                blocks,
            ),
        );
        self.spawn(&config)
    }

    fn spawn(&mut self, config: &Path) -> u16 {
        let mut stationd = support::spawn_stationd(config, &[], &[]);
        let telnet_port = stationd.bound("telnet", Duration::from_secs(20)).port();
        self.stationds.push(stationd);
        telnet_port
    }

    fn sessions(&self, nth: usize) -> String {
        format!("http://127.0.0.1:{}", self.sessions[nth])
    }

    /// Run packetd's `call` with these arguments.  Returns whether it
    /// succeeded, its stdout and its stderr.
    fn call(&self, args: &[&str]) -> (bool, String, String) {
        self.bin.place_call(args)
    }

    /// Call until the station answers with `expected` and the call was
    /// placed as `over` says.  This retries because the listeners
    /// register after stationd is up, and a route may take a moment to be
    /// learned.  Returns the stdout and stderr of the successful call.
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
                    "no call {over} answered with {expected:?} within {within:?}\ncall stdout: {stdout:?}\ncall stderr: {stderr}\nstationd said:\n{}\n{}",
                    self.stationd_log(),
                    self.packetd_logs()
                );
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn stationd_log(&self) -> String {
        let stationd = self.stationds.iter().map(ChildGuard::output_so_far);
        let sessions = std::fs::read_to_string(self.dir.path().join("ubbnode.log"));
        stationd.chain(sessions).collect::<Vec<_>>().join("\n----\n")
    }

    fn packetd_logs(&self) -> String {
        self.children
            .iter()
            .map(|child| format!("\n{}:\n{}\n", child.name(), child.tail()))
            .collect()
    }
}

/// Two packetds on one ether channel, with stationd attached to the
/// first.
fn pair(
    bin: Bins,
    a_with: impl FnOnce(Station) -> Station,
    b_with: impl FnOnce(Station) -> Station,
) -> Stations {
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let a = stations.packetd("N7LEM", "2m", &modem, a_with);
    stations.packetd("VK2DOT", "2m", &modem, b_with);
    stations.stationd(a);
    stations
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_call_through_a_live_packetd_reaches_the_node_prompt() {
    let bin = Bins::from_env();
    let stations = pair(bin, |s| s, |s| s);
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
        "over ax25",
        Duration::from_secs(30),
    );
    assert!(stdout.contains("Unknown command"), "the node did not refuse BOGUSCMD: {stdout:?}");
}

/// stationd reaches packetd over a Unix domain socket as well as over
/// TCP: attached that way, the node's PORTS lists packetd's port.
#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn stationd_attaches_to_packetd_over_a_socket() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let socket = stations.packetd_at_socket("N7LEM", "2m", &modem);
    let telnet = stations.stationd_over(&format!("unix \"{}\"", socket.display()));

    let mut node = Telnet::connect(telnet, Duration::from_secs(10));
    node.expect("user: ", Duration::from_secs(10));
    node.say("VK2DOT");
    node.expect("N7LEM > ", Duration::from_secs(10));
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        node.say("PORTS");
        let seen = node.expect("N7LEM > ", Duration::from_secs(5));
        if seen.lines().any(|line| line.trim_end() == "  1 vhf") {
            break;
        }
        assert!(Instant::now() < deadline, "packetd's port never showed: {seen}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn stationd_answers_again_once_packetd_restarts() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let socket = stations.packetd_at_socket("N7LEM", "2m", &modem);
    stations.packetd("VK2DOT", "2m", &modem, |s| s);
    stations.stationd_over(&format!("unix \"{}\"", socket.display()));
    let reaches_the_node = |stations: &Stations| {
        stations.call_until(
            &["N7LEM", "--from", "VK2DOT", "--sessions", &stations.sessions(0), "--seconds", "3"],
            "N7LEM > ",
            "over ax25",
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
    let a = stations
        .packetd("N7LEM", "2m", &modem, |s| s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl()));
    let b = stations
        .packetd("VK2DOT", "2m", &modem, |s| s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl()));
    stations.stationd(a);
    stations.stationd_as("VK2DOT", b, "", "");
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
        "over netrom",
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
    let a = stations
        .packetd("N7LEM", "2m", &modem, |s| s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl()));
    let b = stations.packetd("VK2DOT", "2m", &modem, |s| {
        s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl()).netrom_alias("DOTNOD")
    });
    let telnet = stations.stationd(a);
    stations.stationd_as(
        "VK2DOT",
        b,
        "",
        r#"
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
    assert!(ports.lines().any(|line| line.trim_end() == "  1 vhf"), "{ports}");
    node.say("BYE");
    node.expect("N7LEM > ", Duration::from_secs(30));
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn an_inp3_call_from_two_hops_away_reaches_the_node_prompt() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m", "70cm"]);
    let a = stations.packetd("N7LEM", "2m", &modem, |s| {
        s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl())
            .netrom_route(r#"route "VK2DOT" port="vhf" quality=200 inp3=#true"#)
    });
    let b_station = Station::new("VK2DOT", &modem)
        .port("vhf", "2m")
        .port("uhf", "70cm")
        .block(&Netrom::every(1).inp3(Inp3::FAST).kdl())
        .netrom_route(r#"route "N7LEM" port="vhf" quality=200 inp3=#true"#)
        .netrom_route(r#"route "VK3XX" port="uhf" quality=200 inp3=#true"#);
    let b = stations.packetd_from("vk2dot", &b_station);
    let c = stations.packetd("VK3XX", "70cm", &modem, |s| {
        s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl())
            .netrom_route(r#"route "VK2DOT" port="vhf" quality=200 inp3=#true"#)
    });
    stations.stationd(a);
    stations.stationd_as("VK2DOT", b, "", "");
    stations.stationd_as("VK3XX", c, "", "");

    let (stdout, _) = stations.call_until(
        &[
            "N7LEM",
            "--from",
            "VK3XX-5",
            "--protocol",
            "netrom",
            "--sessions",
            &stations.sessions(2),
            "--send",
            "BOGUSCMD",
            "--seconds",
            "3",
        ],
        "N7LEM > ",
        "over netrom",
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
        rose_node("2080000001", "VK2DOT", "2080000002"),
        rose_node("2080000002", "N7LEM", "2080000001"),
    );
    let (stdout, _) = stations.call_until(
        &[
            "2080000001",
            "--to-call",
            "N7LEM",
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
        "over rose",
        Duration::from_secs(40),
    );
    assert!(stdout.contains("Unknown command"), "{stdout:?}");
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn an_arngll_datagram_to_the_node_is_acknowledged_by_its_packetd() {
    let bin = Bins::from_env();
    let stations = pair(bin, |s| s, |s| s);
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
    let [a_udp, b_udp] = free_ports::<2>();
    let [a_modem, b_modem] =
        [(a_udp, b_udp, "axinetd-a"), (b_udp, a_udp, "axinetd-b")].map(|(udp, peer, name)| {
            let log = stations.dir.path().join(format!("{name}.log"));
            let (axinetd, modem) =
                Axinetd::serving().bind(udp).peer("2m", peer).start(&stations.bin, &log);
            stations.children.push(axinetd);
            modem
        });
    let a = stations.packetd("N7LEM", "2m", &a_modem, |s| s);
    stations.packetd("VK2DOT", "2m", &b_modem, |s| s);
    stations.stationd(a);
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
        "over ax25",
        Duration::from_secs(30),
    );
    assert!(stdout.contains("Unknown command"), "{stdout:?}");
}

const ABTP_PASSWORD: &str = "n7lem-at-vk2dot";

/// Log in over telnet to the node `node` as `callsign` and enter the BBS.
fn bbs(port: u16, node: &str, callsign: &str) -> Telnet {
    let mut telnet = support::login(port, callsign, node).unwrap_or_else(|why| panic!("{why}"));
    telnet.say("BBS");
    telnet.expect(&format!("{callsign} BBS>"), Duration::from_secs(10));
    telnet
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_message_posted_on_one_stationd_reaches_another_over_abtp() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let a = stations.packetd("N7LEM", "2m", &modem, |s| s);
    let b = stations.packetd("VK2DOT", "2m", &modem, |s| s);
    let a_telnet = stations.stationd_as(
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
    let b_telnet = stations.stationd_as(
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
            "the message never arrived; last listing:\n{listing}\nstationd said:\n{}\n{}",
            stations.stationd_log(),
            stations.packetd_logs()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    reader.say("R 1");
    let shown = reader.expect("VK2DOT BBS>", Duration::from_secs(10));
    assert!(shown.contains("From: N7LEM"), "{shown}");
    assert!(shown.contains("To: VK2DOT"), "{shown}");
    assert!(shown.contains("The first message to travel by ABTP."), "{shown}");
    let logs = stations.stationd_log();
    assert!(
        logs.contains("ABTP N7LEM: authenticated"),
        "VK2DOT did not authenticate N7LEM:\n{logs}"
    );
    assert!(
        logs.contains("message #1 acknowledged"),
        "the sender did not hear the acknowledgment:\n{logs}"
    );
}
