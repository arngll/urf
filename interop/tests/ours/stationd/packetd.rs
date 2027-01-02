// SPDX-License-Identifier: ISC

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use interop::screen::Screen;
use interop::stationd as support;

use testkit::ipmodemd;
use testkit::packetd::{Address, Bins, Ether, Inp3, Netrom, Packetd, Station};
use testkit::{ChildGuard, Telnet, free_ports, socket_at, write_file};
use urf::ax25;
use urf::circuit::Size;
use urf::packet::calls::Ax25;
use urf::packet::wire::Settings;
use urf::packet::{Circuit, Handle, Received};
use urf::station;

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

/// Config for a stationd attached to the packetd `tnc` names, with chat
/// answering on N7LEM-2, advertised as LEMCHT.
fn station_config(data_dir: &Path, tnc: &str) -> String {
    station_config_for(
        "N7LEM",
        data_dir,
        tnc,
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
    tnc: &str,
    mail: &str,
    blocks: &str,
) -> String {
    let mail =
        if mail.is_empty() { String::new() } else { format!("    bbs {{\n{mail}\n    }}\n") };
    format!(
        r#"
station {{
    id "{callsign}"
    storage "{data}"
    sockets "{data}.sockets"
    password_hash {{
        memory_kib 8
        passes 1
        lanes 1
    }}
}}
{tnc}services {{
    telnet {{
        address tcp "127.0.0.1" 0
    }}
{mail}{blocks}
}}
"#,
        data = data_dir.display(),
    )
}

/// The live stations of one test: the modems, the packetds, and the
/// stationds attached to them.  Everything is killed when it is dropped.
struct Stations {
    bin: Bins,
    dir: tempfile::TempDir,
    children: Vec<ChildGuard>,
    /// Each packetd's client socket, in the order spawned.
    client_sockets: Vec<Address>,
    stationds: Vec<ChildGuard>,
    session_logs: Vec<PathBuf>,
}

impl Stations {
    fn new(bin: Bins) -> Self {
        Self {
            bin,
            dir: tempfile::tempdir().unwrap(),
            children: Vec::new(),
            client_sockets: Vec::new(),
            stationds: Vec::new(),
            session_logs: Vec::new(),
        }
    }

    /// Start an ether with these channels.  Returns its modem address.
    fn ether(&mut self, channels: &[&str]) -> Address {
        let ether = Ether::start(&self.bin, self.dir.path(), channels);
        self.children.push(ether.child);
        ether.at
    }

    /// Start a packetd named `callsign` on the modem at `modem`, with its
    /// configuration adjusted by `with`.
    fn packetd(
        &mut self,
        callsign: &str,
        channel: &str,
        modem: &Address,
        with: impl FnOnce(Station) -> Station,
    ) {
        let station = with(Station::new(callsign, modem).port("vhf", channel));
        let name = callsign.to_lowercase();
        let packetd = Packetd::start(&self.bin, self.dir.path(), &name, &station);
        self.runs(packetd);
    }

    fn for_stationd(
        &mut self,
        callsign: &str,
        channel: &str,
        modem: &Address,
        with: impl FnOnce(Station) -> Station,
    ) -> String {
        let station = with(Station::new(callsign, modem).port("vhf", channel));
        let name = callsign.to_lowercase();
        let packetd = Packetd::configured(&self.bin, self.dir.path(), &name, &station);
        self.runs(packetd)
    }

    fn runs(&mut self, packetd: Packetd) -> String {
        let tnc = packetd.tnc();
        self.children.push(packetd.child);
        self.client_sockets.push(packetd.client);
        tnc
    }

    /// Start stationd attached to the packetd `tnc` names.  Returns its
    /// telnet port.
    fn stationd(&mut self, tnc: &str) -> u16 {
        let data_dir = self.dir.path().join("data");
        let config = write_file(self.dir.path(), "stationd.kdl", &station_config(&data_dir, tnc));
        self.spawn(&config, &data_dir)
    }

    /// Start a stationd named `callsign` attached to the packetd `tnc`
    /// names, with these mail services and blocks.  Returns its
    /// telnet port.
    fn stationd_as(&mut self, callsign: &str, tnc: &str, mail_services: &str, blocks: &str) -> u16 {
        let name = callsign.to_lowercase();
        let data_dir = self.dir.path().join(format!("{name}-data"));
        let config = write_file(
            self.dir.path(),
            &format!("stationd-{name}.kdl"),
            &station_config_for(callsign, &data_dir, tnc, mail_services, blocks),
        );
        self.spawn(&config, &data_dir)
    }

    fn spawn(&mut self, config: &Path, data_dir: &Path) -> u16 {
        self.follow(support::spawn_stationd(config, &[], &[]), data_dir)
    }

    fn follow(&mut self, mut stationd: ChildGuard, data_dir: &Path) -> u16 {
        let telnet_port = stationd.bound("telnet", Duration::from_secs(20)).port();
        self.stationds.push(stationd);
        self.session_logs.push(data_dir.join("ubbnode.log"));
        telnet_port
    }

    fn client_socket(&self, nth: usize) -> String {
        self.client_sockets[nth].url()
    }

    /// Run `call` with these arguments.  Returns whether it
    /// succeeded, its stdout and its stderr.
    fn call(&self, args: &[&str], input: &[&str]) -> (bool, String, String) {
        self.bin.place_call(args, input)
    }

    /// Call until the station answers with `expected` and the call was
    /// placed as `over` says.  This retries because the listeners
    /// register after stationd is up, and a route may take a moment to be
    /// learned.  Returns the stdout and stderr of the successful call.
    fn call_until(
        &self,
        args: &[&str],
        input: &[&str],
        expected: &str,
        over: &str,
        within: Duration,
    ) -> (String, String) {
        let deadline = Instant::now() + within;
        loop {
            let (ok, stdout, stderr) = self.call(args, input);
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
        let sessions = self.session_logs.iter().flat_map(std::fs::read_to_string);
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
    let a = stations.for_stationd("N7LEM", "2m", &modem, a_with);
    stations.packetd("VK2DOT", "2m", &modem, b_with);
    stations.stationd(&a);
    stations
}

#[test]
fn a_call_through_a_live_packetd_reaches_the_node_prompt() {
    let bin = Bins::from_env();
    let stations = pair(bin, |s| s, |s| s);
    let (stdout, _) = stations.call_until(
        &[
            "--from",
            "VK2DOT",
            "--server",
            &stations.client_socket(1),
            "--idle",
            "3",
            "vhf",
            "N7LEM",
        ],
        &["BOGUSCMD"],
        "N7LEM > ",
        "over AX.25",
        Duration::from_secs(30),
    );
    assert!(stdout.contains("Unknown command"), "the node did not refuse BOGUSCMD: {stdout:?}");
}

fn node_that_answers() -> Stations {
    let stations = pair(Bins::from_env(), |s| s, |s| s);
    let from_vk2dot = ["--from", "VK2DOT", "--server", &stations.client_socket(1), "--idle", "3"];
    let args = [&from_vk2dot[..], &["vhf", "N7LEM"]].concat();
    stations.call_until(&args, &["BYE"], "N7LEM > ", "over AX.25", Duration::from_secs(30));
    stations
}

#[test]
fn call_shows_the_node_on_a_split_screen_in_a_terminal() {
    let stations = node_that_answers();
    let mut call = tokio::process::Command::new(stations.bin.call());
    call.args(["--from", "VK2DOT", "--server", &stations.client_socket(1), "vhf", "N7LEM"]);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut screen = Screen::of(call, Size { columns: 76, rows: 12 });
        screen.shows_at(2, " N7LEM >").await;
        screen.types("BOGUSCMD\r").await;
        screen.shows_at(5, " N7LEM >").await;
        screen.types("BYE\r").await;
        let rows = screen.shows_at(9, " *** ~r calls again, and ~. leaves.").await;
        assert_eq!(
            rows[..10],
            [
                " *** Calling N7LEM on port vhf.",
                " *** Connected to N7LEM on vhf over AX.25.",
                " N7LEM >",
                " > BOGUSCMD",
                " *** Unknown command: BOGUSCMD",
                " N7LEM >",
                " > BYE",
                " 73 de N7LEM",
                " *** The call ended: disconnected.",
                " *** ~r calls again, and ~. leaves.",
            ]
        );
        screen.shows("─ N7LEM on vhf ─ call ended ─").await;
        screen.types("~.\r").await;
        assert_eq!(screen.ends().await.code(), Some(0));
    });
}

#[test]
fn call_sends_the_lines_of_a_pipe_to_the_node_and_writes_out_what_it_answers() {
    let stations = node_that_answers();
    let mut call = Command::new(stations.bin.call())
        .args(["--from", "VK2DOT", "--server", &stations.client_socket(1), "vhf", "N7LEM"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    call.stdin.take().unwrap().write_all(b"BOGUSCMD\nBYE\n").unwrap();
    let output = call.wait_with_output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "N7LEM > *** Unknown command: BOGUSCMD\rN7LEM > 73 de N7LEM\r"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "connected to N7LEM on vhf over AX.25\n\nthe call ended: disconnected\n"
    );
    assert_eq!(output.status.code(), Some(0));
}

async fn hears_until(circuit: &mut Circuit<Ax25>, end: &str) -> Result<String, String> {
    let mut heard = String::new();
    while !heard.ends_with(end) {
        match tokio::time::timeout(Duration::from_secs(10), circuit.recv()).await {
            Ok(Received::Packet(data)) => heard.push_str(&String::from_utf8_lossy(&data)),
            other => return Err(format!("{other:?} before {end:?}, after {heard:?}")),
        }
    }
    Ok(heard)
}

async fn greeted(client: &Handle, called: &str, greeting: &str) -> Result<Circuit<Ax25>, String> {
    let id = |call: &str| call.parse::<station::Id>().unwrap();
    let dial = ax25::wire::Dial {
        destination: id(called),
        ssid: None,
        via: ax25::wire::Path::DIRECT,
        port: None,
        mode: None,
        options: Settings::default(),
        behalf: None,
    };
    let from = ax25::wire::Name::new(id("VK2DOT").into(), vec![]);
    let placed = tokio::time::timeout(Duration::from_secs(10), client.call::<Ax25>(from, dial));
    let mut circuit = placed
        .await
        .map_err(|_| "the call was not answered in time".to_owned())?
        .map_err(|why| why.to_string())?;
    assert_eq!(hears_until(&mut circuit, greeting).await?, greeting);
    Ok(circuit)
}

async fn greeted_in_time(
    stations: &Stations,
    client: &Handle,
    called: &str,
    greeting: &str,
) -> Circuit<Ax25> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match greeted(client, called, greeting).await {
            Ok(circuit) => return circuit,
            Err(why) => assert!(
                Instant::now() < deadline,
                "{why}\nstationd said:\n{}\n{}",
                stations.stationd_log(),
                stations.packetd_logs()
            ),
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn kill_stationd(stations: &mut Stations) {
    for mut stationd in stations.stationds.drain(..) {
        assert_eq!(stationd.try_wait(), None, "{}", stationd.output_so_far());
        drop(stationd);
    }
}

#[test]
fn a_caller_at_the_node_prompt_is_still_answered_after_stationd_is_killed() {
    let mut stations = pair(Bins::from_env(), |s| s, |s| s);
    let client_socket = stations.client_socket(1);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let channel = urf::dial::dial(&client_socket.parse().unwrap()).await.unwrap();
        let client = Handle::register(channel).await.unwrap();
        let mut circuit = greeted_in_time(&stations, &client, "N7LEM", "N7LEM > ").await;
        kill_stationd(&mut stations);

        circuit.send("VERSION\r".into()).await.unwrap();
        assert_eq!(
            hears_until(&mut circuit, "N7LEM > ").await,
            Ok(format!("ubbnode {}\rN7LEM > ", env!("CARGO_PKG_VERSION"))),
            "{}",
            stations.packetd_logs()
        );
        circuit.send("BYE\r".into()).await.unwrap();
        assert_eq!(hears_until(&mut circuit, "\r").await, Ok("73 de N7LEM\r".to_owned()));
        let ended = tokio::time::timeout(Duration::from_secs(10), circuit.recv()).await;
        assert!(matches!(ended, Ok(Received::Closed(_))), "{ended:?}");
    });
}

#[test]
fn a_caller_of_a_program_on_a_terminal_is_still_answered_after_stationd_is_killed() {
    let mut stations = Stations::new(Bins::from_env());
    let modem = stations.ether(&["2m"]);
    let a = stations.for_stationd("N7LEM", "2m", &modem, |s| s);
    stations.packetd("VK2DOT", "2m", &modem, |s| s);
    let echoes = r#"
spawn "WX" {
    command "/bin/sh" "-c" "printf 'where? '; while read place; do printf 'rain at %s\\nwhere? ' \"$place\"; done"
    address ax25 "N7LEM-4"
    attach "pty"
}
"#;
    stations.stationd_as("N7LEM", &a, "", echoes);
    let client_socket = stations.client_socket(1);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let channel = urf::dial::dial(&client_socket.parse().unwrap()).await.unwrap();
        let client = Handle::register(channel).await.unwrap();
        let mut circuit = greeted_in_time(&stations, &client, "N7LEM-4", "where? ").await;
        circuit.send("Lerwick\r".into()).await.unwrap();
        assert_eq!(
            hears_until(&mut circuit, "where? ").await,
            Ok("rain at Lerwick\r\nwhere? ".to_owned())
        );

        kill_stationd(&mut stations);

        circuit.send("Unst\r".into()).await.unwrap();
        assert_eq!(
            hears_until(&mut circuit, "where? ").await,
            Ok("rain at Unst\r\nwhere? ".to_owned()),
            "{}",
            stations.packetd_logs()
        );
        circuit.send("\x04".into()).await.unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(10), circuit.recv()).await;
        assert!(matches!(ended, Ok(Received::Closed(_))), "{ended:?}");
    });
}

/// stationd reaches packetd over a Unix domain socket: attached that
/// way, the node's PORTS lists packetd's port.
#[test]
fn stationd_attaches_to_packetd_over_a_socket() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let tnc = stations.for_stationd("N7LEM", "2m", &modem, |s| s);
    let telnet = stations.stationd(&tnc);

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
fn stationd_answers_again_once_packetd_restarts() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let tnc = stations.for_stationd("N7LEM", "2m", &modem, |s| s);
    stations.packetd("VK2DOT", "2m", &modem, |s| s);
    stations.stationd(&tnc);
    let reaches_the_node = |stations: &Stations| {
        stations.call_until(
            &[
                "--from",
                "VK2DOT",
                "--server",
                &stations.client_socket(1),
                "--idle",
                "3",
                "vhf",
                "N7LEM",
            ],
            &[],
            "N7LEM > ",
            "over AX.25",
            Duration::from_secs(60),
        )
    };
    reaches_the_node(&stations);

    drop(stations.children.remove(1));
    assert_eq!(stations.for_stationd("N7LEM", "2m", &modem, |s| s), tnc);

    reaches_the_node(&stations);
}

#[test]
fn a_netrom_call_reaches_the_node_prompt_and_an_alias_reaches_the_chat() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let a = stations.for_stationd("N7LEM", "2m", &modem, |s| {
        s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl()).reserve_netrom("N7LEM-2")
    });
    let b = stations.for_stationd("VK2DOT", "2m", &modem, |s| {
        s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl())
    });
    stations.stationd(&a);
    stations.stationd_as("VK2DOT", &b, "", "");
    let (stdout, _) = stations.call_until(
        &["--from", "VK2DOT-5", "--server", &stations.client_socket(1), "--idle", "3", "N7LEM"],
        &["BOGUSCMD"],
        "N7LEM > ",
        "over NET/ROM",
        Duration::from_secs(40),
    );
    assert!(stdout.contains("Unknown command"), "{stdout:?}");

    let (stdout, _) = stations.call_until(
        &["--from", "VK2DOT-5", "--server", &stations.client_socket(1), "--idle", "3", "LEMCHT"],
        &[],
        "welcome to N7LEM-2 chat",
        "connected to LEMCHT",
        Duration::from_secs(40),
    );
    assert!(stdout.contains("Welcome to chat!"), "{stdout:?}");
}

fn linked_chat(address: &str, alias: &str, partner: &str) -> String {
    format!(
        r#"
chat {{
    welcome "Welcome to chat!"
    address ax25 "{address}"
    address netrom "{alias}" quality=255
    link {{
        remote "{partner}"
    }}
}}
"#
    )
}

fn chatting(telnet: u16, caller: &str, node: &str) -> Telnet {
    let mut telnet = support::login(telnet, caller, node).unwrap_or_else(|why| panic!("{why}"));
    telnet.say("CHAT");
    telnet.expect("Type /H for help", Duration::from_secs(20));
    telnet
}

fn until_listed(stations: &Stations, telnet: &mut Telnet, user: &str) {
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        telnet.say("/U");
        match telnet.try_expect(user, Duration::from_secs(5)) {
            Ok(_) => return,
            Err(why) => assert!(
                Instant::now() < deadline,
                "{why}\n{}\n{}",
                stations.stationd_log(),
                stations.packetd_logs()
            ),
        }
    }
}

#[test]
fn users_of_two_stations_with_a_chat_link_between_them_hear_each_other() {
    let mut stations = Stations::new(Bins::from_env());
    let modem = stations.ether(&["2m"]);
    let a = stations.for_stationd("N7LEM", "2m", &modem, |s| {
        s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl()).reserve_netrom("N7LEM-2")
    });
    let b = stations.for_stationd("VK2DOT", "2m", &modem, |s| {
        s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl()).reserve_netrom("VK2DOT-2")
    });
    let n7lem =
        stations.stationd_as("N7LEM", &a, "", &linked_chat("N7LEM-2", "LEMCHT", "VK2DOT-2"));
    let vk2dot =
        stations.stationd_as("VK2DOT", &b, "", &linked_chat("VK2DOT-2", "DOTCHT", "N7LEM-2"));

    let mut w1aw = chatting(n7lem, "W1AW", "N7LEM");
    let mut k1abc = chatting(vk2dot, "K1ABC", "VK2DOT");
    until_listed(&stations, &mut w1aw, "\n  K1ABC @ VK2DOT-2\r\n");
    until_listed(&stations, &mut k1abc, "\n  W1AW @ N7LEM-2\r\n");

    w1aw.say("hello from N7LEM");
    k1abc.expect("W1AW: hello from N7LEM\r\n", Duration::from_secs(60));
    k1abc.say("hello from VK2DOT");
    w1aw.expect("K1ABC: hello from VK2DOT\r\n", Duration::from_secs(60));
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
fn a_caller_at_the_node_prompt_connects_out_over_ax25_and_netrom() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m"]);
    let a = stations.for_stationd("N7LEM", "2m", &modem, |s| {
        s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl()).reserve_netrom("N7LEM-2")
    });
    let b = stations.for_stationd("VK2DOT", "2m", &modem, |s| {
        s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl()).netrom_alias("DOTNOD")
    });
    let telnet = stations.stationd(&a);
    stations.stationd_as(
        "VK2DOT",
        &b,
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
fn a_telnet_caller_interrupts_a_command_at_a_called_station_with_the_key_or_the_telnet_command() {
    const INTERRUPT: &[u8] = &[0x03];
    const IAC_INTERRUPT_PROCESS: &[u8] = &[0xFF, 0xF4];

    let mut stations = Stations::new(Bins::from_env());
    let modem = stations.ether(&["2m"]);
    let a = stations.for_stationd("N7LEM", "2m", &modem, |s| s);
    let b = stations.for_stationd("VK2DOT", "2m", &modem, |s| s);
    let telnet = stations.stationd(&a);
    let hangs = r#"
spawn "HANGS" {
    command "/bin/sh" "-c" "trap 'echo interrupted' INT; echo hanging; while :; do sleep 0.1; done"
    address ax25 "VK2DOT-4"
    attach "pty"
}
"#;
    stations.stationd_as("VK2DOT", &b, "", hangs);

    let mut node = support::login(telnet, "W1AW", "N7LEM").unwrap_or_else(|why| panic!("{why}"));
    connect_until(&mut node, "C 1 VK2DOT-4", "hanging", Duration::from_secs(40));
    for interrupt in [INTERRUPT, IAC_INTERRUPT_PROCESS] {
        node.write_all(interrupt).unwrap();
        node.expect("interrupted", Duration::from_secs(20));
    }
}

#[test]
fn an_inp3_call_from_two_hops_away_reaches_the_node_prompt() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let modem = stations.ether(&["2m", "70cm"]);
    let a = stations.for_stationd("N7LEM", "2m", &modem, |s| {
        s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl())
            .reserve_netrom("N7LEM-2")
            .netrom_route(r#"route "VK2DOT" port="vhf" quality=200 inp3=#true"#)
    });
    let b = stations.for_stationd("VK2DOT", "2m", &modem, |s| {
        s.port("uhf", "70cm")
            .block(&Netrom::every(1).inp3(Inp3::FAST).kdl())
            .netrom_route(r#"route "N7LEM" port="vhf" quality=200 inp3=#true"#)
            .netrom_route(r#"route "VK3XX" port="uhf" quality=200 inp3=#true"#)
    });
    let c = stations.for_stationd("VK3XX", "70cm", &modem, |s| {
        s.block(&Netrom::every(1).inp3(Inp3::FAST).kdl())
            .netrom_route(r#"route "VK2DOT" port="vhf" quality=200 inp3=#true"#)
    });
    stations.stationd(&a);
    stations.stationd_as("VK2DOT", &b, "", "");
    stations.stationd_as("VK3XX", &c, "", "");

    let (stdout, _) = stations.call_until(
        &["--from", "VK3XX-5", "--server", &stations.client_socket(2), "--idle", "3", "N7LEM"],
        &["BOGUSCMD"],
        "N7LEM > ",
        "over NET/ROM",
        Duration::from_secs(60),
    );
    assert!(stdout.contains("Unknown command"), "{stdout:?}");
}

#[test]
fn a_rose_call_reaches_the_node_prompt() {
    let bin = Bins::from_env();
    let stations = pair(
        bin,
        rose_node("2080000001", "VK2DOT", "2080000002"),
        rose_node("2080000002", "N7LEM", "2080000001"),
    );
    let (stdout, _) = stations.call_until(
        &[
            "--from",
            "VK2DOT-5",
            "--server",
            &stations.client_socket(1),
            "--idle",
            "3",
            "2080000001",
            "N7LEM",
        ],
        &["BOGUSCMD"],
        "N7LEM > ",
        "over ROSE",
        Duration::from_secs(40),
    );
    assert!(stdout.contains("Unknown command"), "{stdout:?}");
}

#[test]
fn a_rose_call_to_a_services_station_id_reaches_the_service() {
    let bin = Bins::from_env();
    let stations = pair(
        bin,
        rose_node("2080000001", "VK2DOT", "2080000002"),
        rose_node("2080000002", "N7LEM", "2080000001"),
    );
    stations.call_until(
        &[
            "--from",
            "VK2DOT-5",
            "--server",
            &stations.client_socket(1),
            "--idle",
            "3",
            "2080000001",
            "N7LEM-2",
        ],
        &[],
        "Welcome to chat!",
        "over ROSE",
        Duration::from_secs(40),
    );
}

#[test]
fn an_arngll_datagram_to_the_node_is_acknowledged_by_its_packetd() {
    let bin = Bins::from_env();
    let stations = pair(bin, |s| s, |s| s);
    let (ok, stdout, stderr) = stations.bin.send_datagram(
        &stations.client_socket(1),
        &["N7LEM", "vhf", "hello from VK2DOT", "--from", "VK2DOT", "--arngll"],
    );
    assert!(
        ok && stdout.contains("acknowledged by N7LEM on port vhf"),
        "the datagram was not acknowledged:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        stations.packetd_logs()
    );
}

#[test]
fn a_call_over_axudp_reaches_the_node_prompt() {
    let bin = Bins::from_env();
    let mut stations = Stations::new(bin);
    let [a_udp, b_udp] = free_ports::<2>();
    let [a_modem, b_modem] =
        [(a_udp, "VK2DOT", b_udp, "ipmodemd-a"), (b_udp, "N7LEM", a_udp, "ipmodemd-b")].map(
            |(udp, station, peer, name)| {
                let log = stations.dir.path().join(format!("{name}.log"));
                let (ipmodemd, modem) = ipmodemd::Config::serving()
                    .bind(udp)
                    .peer("2m", station, peer)
                    .start(&stations.bin, &log);
                stations.children.push(ipmodemd);
                modem
            },
        );
    let a = stations.for_stationd("N7LEM", "2m", &a_modem, |s| s);
    stations.packetd("VK2DOT", "2m", &b_modem, |s| s);
    stations.stationd(&a);
    let (stdout, _) = stations.call_until(
        &[
            "--from",
            "VK2DOT",
            "--server",
            &stations.client_socket(1),
            "--idle",
            "3",
            "vhf",
            "N7LEM",
        ],
        &["BOGUSCMD"],
        "N7LEM > ",
        "over AX.25",
        Duration::from_secs(30),
    );
    assert!(stdout.contains("Unknown command"), "{stdout:?}");
}

fn words(program: &Path, arguments: &[String]) -> String {
    let quoted = arguments.iter().map(|argument| format!(" \"{argument}\""));
    format!("\"{}\"{}", program.display(), quoted.collect::<String>())
}

fn is_running(pid: i32) -> bool {
    let pid = rustix::process::Pid::from_raw(pid).expect("a pid");
    rustix::process::test_kill_process(pid) != Err(rustix::io::Errno::SRCH)
}

fn stationd_that_runs_its_packetd(grace: &str) -> (Stations, u16) {
    let mut stations = Stations::new(Bins::from_env());
    let dir = stations.dir.path().to_owned();
    let [near, far] = free_ports::<2>();
    let (ipmodemd, modem) = ipmodemd::Config::serving()
        .bind(far)
        .peer("2m", "N7LEM", near)
        .start(&stations.bin, &dir.join("ipmodemd-vk2dot.log"));
    stations.children.push(ipmodemd);
    stations.packetd("VK2DOT", "2m", &modem, |s| s);

    let modem = socket_at(&dir, "ipmodemd-n7lem.sock");
    let ipmodemd = dir.join("ipmodemd-n7lem.kdl");
    ipmodemd::Config::serving().bind(near).peer("2m", "VK2DOT", far).write(&ipmodemd, &modem);
    let station = Station::new("N7LEM", &Address::Unix(modem)).port("vhf", "2m");
    let packetd = station.write(&dir, "n7lem");
    let programs = format!(
        "programs {{\n    ipmodemd {}\n    packetd {}\n}}\n",
        words(&stations.bin.bin("ipmodemd"), &[ipmodemd.display().to_string()]),
        words(&stations.bin.packetd(), &[packetd.config.display().to_string()]),
    );
    let tnc = [packetd.tnc(), programs, station.to_packetctl()].concat();
    let data_dir = dir.join("data");
    let config = station_config(&data_dir, &tnc).replacen(
        "station {\n",
        &format!("station {{\n    shutdown_grace {grace}\n"),
        1,
    );
    let telnet = stations.spawn(&write_file(&dir, "stationd.kdl", &config), &data_dir);
    (stations, telnet)
}

#[test]
fn stationd_alone_runs_a_station_that_a_caller_reaches_and_stops_all_of_it() {
    let (mut stations, _) = stationd_that_runs_its_packetd("60");
    let reaches_the_node = |stations: &Stations| {
        stations.call_until(
            &[
                "--from",
                "VK2DOT",
                "--server",
                &stations.client_socket(0),
                "--idle",
                "3",
                "vhf",
                "N7LEM",
            ],
            &[],
            "N7LEM > ",
            "over AX.25",
            Duration::from_secs(60),
        )
    };
    reaches_the_node(&stations);

    let running = |stations: &Stations, name| support::pids(&stations.stationds[0], name);
    let first = running(&stations, "packetd");
    assert_eq!(first.len(), 1);
    support::kill(first[0]).unwrap();
    reaches_the_node(&stations);
    assert_eq!(running(&stations, "packetd").len(), 2);

    let started: Vec<(&str, i32)> = ["ipmodemd", "packetd", "userd", "messagesd", "chatd"]
        .into_iter()
        .flat_map(|name| running(&stations, name).into_iter().map(move |pid| (name, pid)))
        .collect();
    assert_eq!(started.len(), 6, "{started:?}");
    let stationd = stations.stationds.remove(0);
    stationd.sigterm();
    let output = stationd.wait_exit(Duration::from_secs(60));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let left: Vec<_> = started.into_iter().filter(|(_, pid)| is_running(*pid)).collect();
    assert_eq!(left, []);
}

#[test]
fn callers_are_told_of_a_shutdown_and_disconnected_and_no_caller_is_taken_in_the_meantime() {
    let (mut stations, telnet_port) = stationd_that_runs_its_packetd("20");
    let client_socket = stations.client_socket(0);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let channel = urf::dial::dial(&client_socket.parse().unwrap()).await.unwrap();
        let client = Handle::register(channel).await.unwrap();
        let mut circuit = greeted_in_time(&stations, &client, "N7LEM", "N7LEM > ").await;
        let mut telnet = support::login(telnet_port, "KZ2X", "N7LEM").unwrap();
        let started: Vec<(&str, i32)> = ["ipmodemd", "packetd", "userd", "messagesd", "chatd"]
            .into_iter()
            .flat_map(|name| {
                support::pids(&stations.stationds[0], name).into_iter().map(move |pid| (name, pid))
            })
            .collect();
        assert_eq!(started.len(), 5, "{started:?}");

        let stationd = stations.stationds.remove(0);
        stationd.sigterm();

        let line = "*** N7LEM: the station is shutting down in 20s";
        telnet.expect(line, Duration::from_secs(10));
        let told = hears_until(&mut circuit, &format!("{line}\r")).await;
        assert!(told.is_ok(), "{told:?}\n{}", stationd.output_so_far());

        let refused = tried_until_refused(telnet_port).await;
        assert_eq!(refused, std::io::ErrorKind::ConnectionRefused);
        let late = greeted(&client, "N7LEM", "N7LEM > ").await;
        assert!(late.is_err(), "a caller was taken\n{}", stationd.output_so_far());

        circuit.send("VERSION\r".into()).await.unwrap();
        let answered = hears_until(&mut circuit, "N7LEM > ").await.unwrap();
        assert!(answered.contains(env!("CARGO_PKG_VERSION")), "{answered:?}");

        let ended = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if let closed @ Received::Closed(_) = circuit.recv().await {
                    break closed;
                }
            }
        });
        let ended = ended.await;
        assert!(ended.is_ok(), "the RF caller stays connected\n{}", stationd.output_so_far());
        let closed = telnet.try_expect("nothing says this", Duration::from_secs(30)).unwrap_err();
        assert!(closed.starts_with("telnet closed"), "{closed}");

        let output = stationd.wait_exit(Duration::from_secs(60));
        assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(!said.contains("bringing it up again"), "{said}");
        let left: Vec<_> = started.into_iter().filter(|(_, pid)| is_running(*pid)).collect();
        assert_eq!(left, []);
    });
}

async fn tried_until_refused(port: u16) -> std::io::ErrorKind {
    let refused = async {
        loop {
            match tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                Ok(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                Err(why) => break why.kind(),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), refused).await.expect("the listener is closed")
}

const ABTP_PASSWORD: &str = "n7lem-at-vk2dot";

/// Log in over telnet to the node `node` as `callsign` and enter the BBS.
fn bbs(port: u16, node: &str, callsign: &str) -> Telnet {
    let mut telnet = support::login(port, callsign, node).unwrap_or_else(|why| panic!("{why}"));
    telnet.say("BBS");
    telnet.expect(&format!("{callsign} BBS>"), Duration::from_secs(10));
    telnet
}

fn calling_vk2dot() -> String {
    format!(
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
    )
}

fn vk2dot_called_by_n7lem(stations: &mut Stations, tnc: &str) -> u16 {
    support::add_user(&stations.dir.path().join("vk2dot-data"), "N7LEM", ABTP_PASSWORD);
    stations.stationd_as(
        "VK2DOT",
        tnc,
        r#"
        abtp {
            address ax25 "VK2DOT-3"
        }
        forward_remote {
            id "N7LEM"
        }
"#,
        "",
    )
}

fn a_message_travels_by_abtp(stations: &Stations, a_telnet: u16, b_telnet: u16) {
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

#[test]
fn a_message_posted_on_one_stationd_reaches_another_over_abtp() {
    let mut stations = Stations::new(Bins::from_env());
    let modem = stations.ether(&["2m"]);
    let a = stations.for_stationd("N7LEM", "2m", &modem, |s| s);
    let b = stations.for_stationd("VK2DOT", "2m", &modem, |s| s);
    let a_telnet = stations.stationd_as("N7LEM", &a, &calling_vk2dot(), "");
    let b_telnet = vk2dot_called_by_n7lem(&mut stations, &b);
    a_message_travels_by_abtp(&stations, a_telnet, b_telnet);
}

struct Installed {
    dir: tempfile::TempDir,
}

impl Installed {
    fn from(bins: &Bins) -> Self {
        let built = bins.bin("stationd");
        let dir = tempfile::tempdir_in(built.parent().unwrap()).unwrap();
        let installed = Self { dir };
        std::fs::create_dir(installed.sbin()).unwrap();
        std::fs::create_dir(installed.libexec()).unwrap();
        for daemon in ["stationd", "userd", "messagesd"] {
            std::fs::hard_link(bins.bin(daemon), installed.sbin().join(daemon)).unwrap();
        }
        for helper in ["telnet", "ubbnode", "rfmsgsfwd"] {
            std::os::unix::fs::symlink(bins.bin(helper), installed.libexec().join(helper)).unwrap();
        }
        installed
    }

    fn sbin(&self) -> PathBuf {
        self.dir.path().join("sbin")
    }

    fn libexec(&self) -> PathBuf {
        self.dir.path().join("libexec")
    }
}

#[test]
fn a_station_with_its_helpers_apart_from_its_daemons_answers_telnet_and_the_air_and_forwards() {
    let bins = Bins::from_env();
    let installed = Installed::from(&bins);
    let mut stations = Stations::new(bins);
    let modem = stations.ether(&["2m"]);
    let a = stations.for_stationd("N7LEM", "2m", &modem, |s| s);
    let b = stations.for_stationd("VK2DOT", "2m", &modem, |s| s);
    let data_dir = stations.dir.path().join("n7lem-data");
    let config = station_config_for("N7LEM", &data_dir, &a, &calling_vk2dot(), "").replacen(
        "station {\n",
        &format!("station {{\n    libexec \"{}\"\n", installed.libexec().display()),
        1,
    );
    let config = write_file(stations.dir.path(), "stationd-n7lem.kdl", &config);
    let stationd =
        support::spawn_stationd_at(&installed.sbin().join("stationd"), &config, &[], &[]);
    let a_telnet = stations.follow(stationd, &data_dir);
    let b_telnet = vk2dot_called_by_n7lem(&mut stations, &b);

    stations.call_until(
        &["--from", "K1ABC", "--server", &stations.client_socket(1), "--idle", "3", "vhf", "N7LEM"],
        &[],
        "N7LEM > ",
        "over AX.25",
        Duration::from_secs(30),
    );
    a_message_travels_by_abtp(&stations, a_telnet, b_telnet);
}

const CALLED_WITHIN: Duration = Duration::from_secs(150);

const MAIL_FOR_W9BPQ: &str = r#"
        filters {
            rej_to {
                - "SPAM"
            }
        }
        forward_remote {
            id "W9BPQ"
            at_calls {
                - "W9BPQ"
            }
            fwd_interval 60
        }
"#;

fn send(bbs: &mut Telnet, to: &str, subject: &str) -> Result<String, String> {
    bbs.say(&format!("sp {to}"));
    bbs.hears("Subject:")?;
    bbs.say(subject);
    bbs.hears("Enter message body")?;
    bbs.say("Noon at the club?");
    bbs.say("/EX");
    bbs.hears("K1ABC BBS>")
}

#[test]
fn a_partner_is_called_for_what_waited_before_and_after_messagesd_was_killed() {
    let mut stations = Stations::new(Bins::from_env());
    let modem = stations.ether(&["2m"]);
    let tnc = stations.for_stationd("N7LEM", "2m", &modem, |s| s);
    let port = stations.stationd_as("N7LEM", &tnc, MAIL_FOR_W9BPQ, "");
    let stationd = &stations.stationds[0];

    support::against(stationd, || {
        let mut k1abc = support::login(port, "K1ABC", "N7LEM")?;
        k1abc.say("bbs");
        k1abc.hears("K1ABC BBS>")?;
        let said = send(&mut k1abc, "vk3xx @ w9bpq", "Lunch")?;
        if !said.contains("Message /K1ABC/SENT/1 saved.") {
            return Err(format!("sent: {said:?}"));
        }
        support::kill(support::pids(stationd, "messagesd")[0])?;
        testkit::wait::tried(support::WITHIN, || {
            support::pids(stationd, "messagesd")
                .get(1)
                .copied()
                .ok_or("messagesd is not started again")
        })?;

        for (to, subject, answer) in [
            ("spam", "Buy now", "Message rejected by filter."),
            ("vk3xx @ w9bpq", "Supper", "Message /K1ABC/SENT/2 saved."),
        ] {
            let said = send(&mut k1abc, to, subject)?;
            if !said.contains(answer) {
                return Err(format!("{to}: {said:?}"));
            }
        }
        Ok(())
    });
    stationd.says("Forward[W9BPQ]: connecting to W9BPQ (2 messages queued)", CALLED_WITHIN);
}
