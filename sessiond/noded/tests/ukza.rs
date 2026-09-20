// SPDX-License-Identifier: MIT

//! Each protocol through a live ukza reaches noded.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md), phase 5.
//!
//! Two or three ukza instances share `ether` channels — a modem with
//! no radio in it — or a pair of `axudp` modems peered over UDP, and
//! noded attaches to one of them.  A call placed from another with
//! ukza's `call` over AX.25, NET/ROM (to the node, and to a service by
//! its alias), INP3 (from two hops away) and ROSE must reach noded,
//! and an ARNGLL datagram sent to noded's station must be
//! acknowledged by its engine.  With a noded on each of two ukza, a
//! message posted on one BBS must reach the other over ABTP, the
//! caller having proved the password it set there.  The
//! ukza binaries are found where `UKZA_BIN` points.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A spawned child that is killed on drop, so a failing assertion
/// never leaks a live process.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

/// Ask the kernel for `N` distinct free ports.
fn free_ports<const N: usize>() -> [u16; N] {
    let listeners: Vec<TcpListener> =
        (0..N).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let mut ports = [0u16; N];
    for (port, listener) in ports.iter_mut().zip(&listeners) {
        *port = listener.local_addr().unwrap().port();
    }
    ports
}

/// Wait until something answers on `port`.
fn wait_for_port(what: &str, port: u16, timeout: Duration) {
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

/// The address a child reported binding, from its log.
///
/// A port the kernel hands back is free for whoever asks next, so a
/// test that picks one and writes it into a configuration can lose it
/// to another test in the same run.  Writing 0 and reading back what
/// the child bound cannot race: it holds the port before it says so.
fn bound_at(log: &Path, what: &str, timeout: Duration) -> SocketAddr {
    let deadline = Instant::now() + timeout;
    loop {
        let said = std::fs::read_to_string(log).unwrap_or_default();
        if let Some(address) = said
            .lines()
            .filter(|line| line.contains(what) && line.contains("is listening on"))
            .filter_map(|line| line.rsplit("is listening on ").next())
            .map(|rest| rest.split_whitespace().next().unwrap_or(rest))
            .filter_map(|token| token.parse::<SocketAddr>().ok())
            .next_back()
        {
            return address;
        }
        assert!(
            Instant::now() < deadline,
            "{what} did not say what it bound within {timeout:?}; it said:\n{said}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn write_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::File::create(&path).unwrap().write_all(contents.as_bytes()).unwrap();
    path
}

/// The last lines of a log, for a failure to show.
fn tail(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(40);
    lines[from..].join("\n")
}

/// A ukza station: its port on `channel`, and whatever `blocks` say
/// it does besides AX.25.
fn ukza_config(modem: &str, sessions: &str, callsign: &str, channel: &str, blocks: &str) -> String {
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
}}

sessions {{
    address {sessions}
}}

modem "tw" {{
    address url "{modem}"
}}

port "vhf" {{
    number 1
    modem "tw"
    channel "{channel}"
    modulation "AFSK1200"
    framing "HDLC"
}}
{blocks}
"#
    )
}

/// A NET/ROM node broadcasting every second, with INP3 to the
/// configured neighbours when there are any, on fast timers.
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

/// noded attached to the ukza serving sessions on `engine_port`,
/// with chat answering on N7LEM-2, advertised as LEMCHT.
fn noded_config(data_dir: &Path, engine: &str, daemon: &Path, telnet_port: u16) -> String {
    noded_config_for(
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
fn noded_config_for(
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

fn spawn(program: &Path, args: &[&str], log: &Path) -> ChildGuard {
    let out = std::fs::File::create(log).unwrap();
    let err = out.try_clone().unwrap();
    ChildGuard(
        Command::new(program)
            .args(args)
            .env("RUST_LOG", "ukza=debug,ether=info,axudp=info")
            .stdout(out)
            .stderr(err)
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {}: {e}", program.display())),
    )
}

/// Spawn noded, keeping what it logs for the diagnosis of a failure.
fn spawn_noded(config: &Path) -> (ChildGuard, Arc<Mutex<Vec<String>>>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_noded"))
        .arg(config)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn noded");
    let stdout = child.stdout.take().expect("stdout piped");
    let logged = Arc::new(Mutex::new(Vec::new()));
    let sink = logged.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            sink.lock().unwrap().push(line);
        }
    });
    (ChildGuard(child), logged)
}

/// The live stations of one test: the modems, the ukza, and noded on
/// the first ukza.  Everything is killed when it is dropped.
struct Stations {
    bin: PathBuf,
    dir: tempfile::TempDir,
    children: Vec<ChildGuard>,
    /// Each ukza's session port, in the order spawned.
    sessions: Vec<u16>,
    nodeds: Vec<(ChildGuard, Arc<Mutex<Vec<String>>>)>,
}

/// Where the ukza binaries are.
fn ukza_bin() -> PathBuf {
    let dir = PathBuf::from(
        std::env::var_os("UKZA_BIN")
            .unwrap_or_else(|| panic!("UKZA_BIN is not set; run these through tools/interop.sh")),
    );
    for binary in ["ukza", "ether", "call"] {
        assert!(
            dir.join(binary).is_file(),
            "UKZA_BIN={} holds no built {binary}; run tools/interop.sh",
            dir.display()
        );
    }
    dir
}

impl Stations {
    fn new(bin: PathBuf) -> Self {
        Self {
            bin,
            dir: tempfile::tempdir().unwrap(),
            children: Vec::new(),
            sessions: Vec::new(),
            nodeds: Vec::new(),
        }
    }

    /// An ether with these channels; its modem address.
    fn ether(&mut self, channels: &[&str]) -> String {
        let mut args = vec!["--listen".to_owned(), "127.0.0.1:0".to_owned()];
        for channel in channels {
            args.push("--channel".into());
            args.push((*channel).into());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let log = self.dir.path().join("ether.log");
        self.children.push(spawn(&self.bin.join("ether"), &args, &log));
        let at = bound_at(&log, "ether", Duration::from_secs(10));
        format!("http://{at}")
    }

    /// A ukza named `callsign` on the modem at `modem`, serving
    /// sessions at a socket path; the path.
    fn ukza_at_socket(&mut self, callsign: &str, channel: &str, modem: &str) -> PathBuf {
        let name = callsign.to_lowercase();
        let socket = self.dir.path().join(format!("{name}.sessions.sock"));
        let config = write_file(
            self.dir.path(),
            &format!("{name}.kdl"),
            &ukza_config(modem, &format!("unix \"{}\"", socket.display()), callsign, channel, ""),
        );
        let log = self.dir.path().join(format!("{name}.log"));
        self.children.push(spawn(&self.bin.join("ukza"), &[config.to_str().unwrap()], &log));
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::os::unix::net::UnixStream::connect(&socket).is_err() {
            assert!(
                Instant::now() < deadline,
                "ukza {callsign} is not listening at {}",
                socket.display()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        socket
    }

    /// A ukza named `callsign` on the modem at `modem`, doing what
    /// `blocks` say; its session port.
    fn ukza(&mut self, callsign: &str, channel: &str, modem: &str, blocks: &str) -> u16 {
        let name = callsign.to_lowercase();
        let config = write_file(
            self.dir.path(),
            &format!("{name}.kdl"),
            &ukza_config(modem, "tcp \"127.0.0.1\" 0", callsign, channel, blocks),
        );
        let log = self.dir.path().join(format!("{name}.log"));
        self.children.push(spawn(&self.bin.join("ukza"), &[config.to_str().unwrap()], &log));
        let port = bound_at(&log, "sessions", Duration::from_secs(10)).port();
        self.sessions.push(port);
        port
    }

    /// noded attached to the ukza on `engine_port`; its telnet port.
    fn noded(&mut self, engine_port: u16) -> u16 {
        self.noded_over(&format!("url \"http://127.0.0.1:{engine_port}\""))
    }

    /// noded attached to the ukza at `engine`, `url "…"` or `unix "…"`;
    /// its telnet port.
    fn noded_over(&mut self, engine: &str) -> u16 {
        let [telnet_port] = free_ports::<1>();
        let data_dir = self.dir.path().join("data");
        let daemon = self.usrv("N7LEM", &data_dir);
        let config = write_file(
            self.dir.path(),
            "noded.kdl",
            &noded_config(&data_dir, engine, &daemon, telnet_port),
        );
        self.nodeds.push(spawn_noded(&config));
        wait_for_port("noded", telnet_port, Duration::from_secs(20));
        telnet_port
    }

    fn usrv(&mut self, callsign: &str, data_dir: &Path) -> PathBuf {
        let name = callsign.to_lowercase();
        let socket = self.dir.path().join(format!("usrv-{name}.sock"));
        let config = write_file(
            self.dir.path(),
            &format!("usrv-{name}.kdl"),
            &format!(
                "station {{\n    id \"{callsign}\"\n    storage \"{}\"\n}}\nsessions {{\n    address unix \"{}\"\n}}\n",
                data_dir.display(),
                socket.display()
            ),
        );
        let usrv = Path::new(env!("CARGO_BIN_EXE_noded")).with_file_name("usrv");
        let log = self.dir.path().join(format!("usrv-{name}.log"));
        self.children.push(spawn(&usrv, &[config.to_str().unwrap()], &log));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !socket.exists() {
            assert!(
                Instant::now() < deadline,
                "usrv {callsign} is not serving at {}",
                socket.display()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        socket
    }

    /// A noded named `callsign` attached to the ukza on `engine_port`,
    /// with these mail services and blocks; its telnet port.
    fn noded_as(
        &mut self,
        callsign: &str,
        engine_port: u16,
        mail_services: &str,
        blocks: &str,
    ) -> u16 {
        let [telnet_port] = free_ports::<1>();
        let name = callsign.to_lowercase();
        let data_dir = self.dir.path().join(format!("{name}-data"));
        let daemon = self.usrv(callsign, &data_dir);
        let config = write_file(
            self.dir.path(),
            &format!("noded-{name}.kdl"),
            &noded_config_for(
                callsign,
                &data_dir,
                &format!("url \"http://127.0.0.1:{engine_port}\""),
                &daemon,
                telnet_port,
                mail_services,
                blocks,
            ),
        );
        self.nodeds.push(spawn_noded(&config));
        wait_for_port(&format!("noded {callsign}"), telnet_port, Duration::from_secs(20));
        telnet_port
    }

    fn sessions(&self, nth: usize) -> String {
        format!("http://127.0.0.1:{}", self.sessions[nth])
    }

    /// Run ukza's `call` with these arguments: its status, stdout and stderr.
    fn call(&self, args: &[&str]) -> (bool, String, String) {
        let output = Command::new(self.bin.join("call")).args(args).output().expect("run call");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    /// Call until noded answers with `expected` on the way in and the
    /// call was placed as `over` says, since the listeners register
    /// after noded is up and a route may take a moment to be learned.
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
                    "no call {over} answered with {expected:?} within {within:?}\ncall stdout: {stdout:?}\ncall stderr: {stderr}\nnoded said:\n{}\n{}",
                    self.noded_log(),
                    self.ukza_logs()
                );
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn noded_log(&self) -> String {
        self.nodeds
            .iter()
            .map(|(_, logged)| logged.lock().unwrap().join("\n"))
            .collect::<Vec<_>>()
            .join("\n----\n")
    }

    fn ukza_logs(&self) -> String {
        let mut out = String::new();
        for entry in std::fs::read_dir(self.dir.path()).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "log") {
                out.push_str(&format!("\n{}:\n{}\n", path.display(), tail(&path)));
            }
        }
        out
    }
}

/// Two ukza on one ether channel, noded on the first.
fn pair(bin: PathBuf, a_blocks: &str, b_blocks: &str) -> Stations {
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let a = stations.ukza("N7LEM", "2m", &modem, a_blocks);
    stations.ukza("VK2DOT", "2m", &modem, b_blocks);
    stations.noded(a);
    stations
}

#[test]
#[ignore = "stands a live ukza up: tools/interop.sh"]
fn a_call_through_a_live_ukza_reaches_the_node_prompt() {
    let bin = ukza_bin();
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

/// noded reaches its engine over a Unix domain socket as well as
/// over TCP: attached that way, its PORTS lists the engine's port.
#[test]
#[ignore = "stands a live ukza up: tools/interop.sh"]
fn noded_attaches_to_its_engine_over_a_socket() {
    let bin = ukza_bin();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let socket = stations.ukza_at_socket("N7LEM", "2m", &modem);
    let telnet = stations.noded_over(&format!("unix \"{}\"", socket.display()));

    let mut node = Telnet::connect(telnet);
    node.expect("user: ", Duration::from_secs(10));
    node.send("VK2DOT");
    node.expect("N7LEM > ", Duration::from_secs(10));
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        node.send("PORTS");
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
#[ignore = "stands a live ukza up: tools/interop.sh"]
fn a_netrom_call_reaches_the_node_prompt_and_an_alias_reaches_the_chat() {
    let bin = ukza_bin();
    let stations = pair(bin, &netrom_block(""), &netrom_block(""));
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
        "welcome to N7LEM chat",
        "connected to LEMCHT",
        Duration::from_secs(40),
    );
    assert!(stdout.contains("Welcome to chat!"), "{stdout:?}");
}

#[test]
#[ignore = "stands a live ukza up: tools/interop.sh"]
fn an_inp3_call_from_two_hops_away_reaches_the_node_prompt() {
    let bin = ukza_bin();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m", "70cm"]);
    let a = stations.ukza(
        "N7LEM",
        "2m",
        &modem,
        &netrom_block(r#"    route "VK2DOT" port="vhf" quality=200 inp3=#true"#),
    );
    let [b_port] = free_ports::<1>();
    let b_config = format!(
        r#"
node {{
    callsign "VK2DOT"
    hamaddr "VK2DOT"
}}

sessions {{
    address tcp "127.0.0.1" {b_port}
}}

modem "tw" {{
    address url "{modem}"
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
        netrom_block(
            "    route \"N7LEM\" port=\"vhf\" quality=200 inp3=#true\n    route \"VK3XX\" port=\"uhf\" quality=200 inp3=#true"
        )
    );
    let config = write_file(stations.dir.path(), "vk2dot.kdl", &b_config);
    let log = stations.dir.path().join("vk2dot.log");
    let ukza = stations.bin.join("ukza");
    stations.children.push(spawn(&ukza, &[config.to_str().unwrap()], &log));
    wait_for_port("ukza VK2DOT", b_port, Duration::from_secs(10));
    stations.sessions.push(b_port);
    stations.ukza(
        "VK3XX",
        "70cm",
        &modem,
        &netrom_block(r#"    route "VK2DOT" port="vhf" quality=200 inp3=#true"#),
    );
    stations.noded(a);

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
#[ignore = "stands a live ukza up: tools/interop.sh"]
fn a_rose_call_reaches_the_node_prompt() {
    let bin = ukza_bin();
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
#[ignore = "stands a live ukza up: tools/interop.sh"]
fn an_arngll_datagram_to_the_node_is_acknowledged_by_its_engine() {
    let bin = ukza_bin();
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
        stations.ukza_logs()
    );
}

#[test]
#[ignore = "stands a live ukza up: tools/interop.sh"]
fn a_call_over_axudp_reaches_the_node_prompt() {
    let bin = ukza_bin();
    let mut stations = Stations::new(bin);
    let [a_modem, b_modem, a_udp, b_udp] = free_ports::<4>();
    for (modem, udp, peer, name) in
        [(a_modem, a_udp, b_udp, "axudp-a"), (b_modem, b_udp, a_udp, "axudp-b")]
    {
        let log = stations.dir.path().join(format!("{name}.log"));
        stations.children.push(spawn(
            &stations.bin.join("axudp"),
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
    let a = stations.ukza("N7LEM", "2m", &format!("http://127.0.0.1:{a_modem}"), "");
    stations.ukza("VK2DOT", "2m", &format!("http://127.0.0.1:{b_modem}"), "");
    stations.noded(a);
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

/// A telnet client that keeps what it has read, less the IAC
/// negotiation, so a failure shows the whole conversation.
struct Telnet {
    stream: TcpStream,
    seen: Vec<u8>,
}

impl Telnet {
    fn connect(port: u16) -> Self {
        let stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to telnet");
        Self { stream, seen: Vec::new() }
    }

    fn send(&mut self, line: &str) {
        self.stream.write_all(format!("{line}\r\n").as_bytes()).expect("write to telnet");
    }

    /// Read until `needle` has arrived since the last call; what
    /// arrived, as text.
    fn expect(&mut self, needle: &str, within: Duration) -> String {
        let deadline = Instant::now() + within;
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            if String::from_utf8_lossy(&got).contains(needle) {
                self.seen.extend_from_slice(&got);
                return String::from_utf8_lossy(&got).into_owned();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "no {needle:?} within {within:?}; so far:\n{}\n{}",
                String::from_utf8_lossy(&self.seen),
                String::from_utf8_lossy(&got)
            );
            self.stream.set_read_timeout(Some(remaining)).unwrap();
            match self.stream.read(&mut buf) {
                Ok(0) => {
                    panic!("telnet closed before {needle:?}: {}", String::from_utf8_lossy(&got))
                }
                Ok(n) => got.extend(strip_iac(&buf[..n])),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => panic!("telnet read: {e}"),
            }
        }
    }
}

/// The bytes less telnet's three-byte IAC negotiations.
fn strip_iac(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0xFF && i + 2 < bytes.len() {
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

const ABTP_PASSWORD: &str = "n7lem-at-vk2dot";

/// Log in over telnet to the node `node` as `callsign` and enter the BBS.
fn bbs(port: u16, node: &str, callsign: &str) -> Telnet {
    let mut telnet = Telnet::connect(port);
    telnet.expect("user: ", Duration::from_secs(10));
    telnet.send(callsign);
    telnet.expect(&format!("{node} > "), Duration::from_secs(10));
    telnet.send("BBS");
    telnet.expect(&format!("{callsign} BBS>"), Duration::from_secs(10));
    telnet
}

#[test]
#[ignore = "stands a live ukza up: tools/interop.sh"]
fn a_message_posted_on_one_noded_reaches_another_over_abtp() {
    let bin = ukza_bin();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let a = stations.ukza("N7LEM", "2m", &modem, "");
    let b = stations.ukza("VK2DOT", "2m", &modem, "");
    let a_telnet = stations.noded_as(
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
    let b_telnet = stations.noded_as(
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
    registrar.send(&format!("PASSWORD {ABTP_PASSWORD}"));
    registrar.expect("Password updated.", Duration::from_secs(10));
    drop(registrar);

    let mut sender = bbs(a_telnet, "N7LEM", "N7LEM");
    sender.send("SP VK2DOT");
    sender.expect("Subject:", Duration::from_secs(10));
    sender.send("Hello over ABTP");
    sender.expect("/EX", Duration::from_secs(10));
    sender.send("The first message to travel by ABTP.");
    sender.send("/EX");
    sender.expect("saved.", Duration::from_secs(10));

    let mut reader = bbs(b_telnet, "VK2DOT", "VK2DOT");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        reader.send("L");
        let listing = reader.expect("VK2DOT BBS>", Duration::from_secs(10));
        if listing.contains("Hello over ABTP") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the message never arrived; last listing:\n{listing}\nnoded said:\n{}\n{}",
            stations.noded_log(),
            stations.ukza_logs()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    reader.send("R 1");
    let shown = reader.expect("VK2DOT BBS>", Duration::from_secs(10));
    assert!(shown.contains("From: N7LEM"), "{shown}");
    assert!(shown.contains("To: VK2DOT"), "{shown}");
    assert!(shown.contains("The first message to travel by ABTP."), "{shown}");
    let logs = stations.noded_log();
    assert!(
        logs.contains("ABTP N7LEM: authenticated"),
        "VK2DOT did not authenticate N7LEM:\n{logs}"
    );
    assert!(
        logs.contains("message #1 acknowledged"),
        "the sender did not hear the acknowledgement:\n{logs}"
    );
}
