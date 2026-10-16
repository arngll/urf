// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

mod support;

use testkit::packetd::{Bins, Ether, Packetd, Station};
use testkit::{ChildGuard, Telnet, free_ports, wait_for_port, write_file};

const WITHIN: Duration = Duration::from_secs(20);

fn fixture() -> &'static Path {
    static FIXTURE: OnceLock<PathBuf> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let profile =
            Path::new(env!("CARGO_BIN_EXE_stationd")).parent().expect("a profile directory");
        escargot::CargoBuild::new()
            .package("stationd")
            .example("station_fixture")
            .target_dir(profile.parent().expect("a target directory"))
            .run()
            .expect("the fixture builds")
            .path()
            .to_owned()
    })
}

fn spawned(name: &str, mode: &str, attach: &str, address: &str) -> String {
    format!(
        "    spawn \"{name}\" {{\n        command \"{}\" \"{mode}\"\n        attach \"{attach}\"\n        address {address}\n    }}\n",
        fixture().display()
    )
}

fn stationd(dir: &Path, station: &str, services: &str) -> (ChildGuard, PathBuf) {
    let config = write_file(dir, "stationd.kdl", &format!("{station}services {{\n{services}}}\n"));
    let child = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_stationd")),
        &[config.to_str().expect("a path in UTF-8")],
        &dir.join("stationd.log"),
        &[],
    );
    child.says("stationd daemon up", WITHIN);
    (child, config)
}

fn in_memory() -> &'static str {
    "station {\n    id \"N7LEM\"\n    storage \":memory:\"\n}\n"
}

struct Caller {
    stream: TcpStream,
    heard: Vec<u8>,
}

impl Caller {
    fn logged_in(port: u16, call: &str) -> Self {
        let mut caller = Self { stream: testkit::wait::connect(port, WITHIN), heard: Vec::new() };
        caller.until(b"user: ");
        caller.send(format!("{call}\r").as_bytes());
        caller
    }

    fn send(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).unwrap();
    }

    fn rest(&mut self) -> String {
        let deadline = Instant::now() + WITHIN;
        let mut chunk = [0; 256];
        self.stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        loop {
            assert!(
                Instant::now() < deadline,
                "never hung up: {:?}",
                String::from_utf8_lossy(&self.heard)
            );
            match self.stream.read(&mut chunk) {
                Ok(0) => return String::from_utf8_lossy(&self.heard).into_owned(),
                Ok(n) => self.heard.extend_from_slice(&testkit::telnet::strip_telnet(&chunk[..n])),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(_) => return String::from_utf8_lossy(&self.heard).into_owned(),
            }
        }
    }

    fn until(&mut self, needle: &[u8]) -> String {
        let deadline = Instant::now() + WITHIN;
        let mut chunk = [0; 256];
        self.stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        while !self.heard.windows(needle.len()).any(|w| w == needle) {
            let heard = String::from_utf8_lossy(&self.heard);
            assert!(Instant::now() < deadline, "no {needle:?} in {heard:?}");
            match self.stream.read(&mut chunk) {
                Ok(0) => panic!("hung up before {needle:?}: {heard:?}"),
                Ok(n) => self.heard.extend_from_slice(&testkit::telnet::strip_telnet(&chunk[..n])),
                Err(_) => {}
            }
        }
        String::from_utf8_lossy(&self.heard).into_owned()
    }
}

fn from<'a>(heard: &'a str, start: &str) -> &'a str {
    heard.find(start).map_or(heard, |at| &heard[at..])
}

#[test]
fn a_raw_mode_set_after_a_prompt_takes_the_bytes_after_its_offset_as_they_came() {
    let dir = tempfile::tempdir().unwrap();
    let [port] = free_ports::<1>();
    let address = format!("tcp \"127.0.0.1\" {port}");
    let (_stationd, _) = stationd(dir.path(), in_memory(), &spawned("RAW", "raw", "tty", &address));

    let mut caller = Caller::logged_in(port, "W1AW");
    caller.until(b"offset 0\n");
    caller.send(b"ab\x15cd\r");
    let heard = caller.until(b"0d\n");
    assert_eq!(from(&heard, "prompt>"), "prompt>\r\noffset 0\nread 61 62 15 63 64 0d\n");
}

#[test]
fn every_tty_call_on_a_socket_session_is_a_failed_precondition() {
    let dir = tempfile::tempdir().unwrap();
    let [port] = free_ports::<1>();
    let address = format!("tcp \"127.0.0.1\" {port}");
    let (_stationd, _) =
        stationd(dir.path(), in_memory(), &spawned("SOCK", "refused", "socket", &address));

    let mut caller = Caller::logged_in(port, "W1AW");
    let heard = caller.until(b"drain FailedPrecondition\n");
    assert_eq!(
        from(&heard, "get "),
        "get FailedPrecondition\nmode FailedPrecondition\necho FailedPrecondition\n\
         charset FailedPrecondition\ndrain FailedPrecondition\n"
    );
}

fn pid(said: &str) -> u32 {
    said.lines()
        .find_map(|line| line.trim().strip_prefix("pid "))
        .and_then(|pid| pid.parse().ok())
        .unwrap_or_else(|| panic!("no pid in {said:?}"))
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_telnet_caller_and_an_ax25_caller_each_reach_a_process_of_their_own() {
    let bins = Bins::from_env();
    let dir = tempfile::tempdir().unwrap();
    let ether = Ether::start(&bins, dir.path(), &["2m"]);
    let n7lem = Packetd::start(
        &bins,
        dir.path(),
        "n7lem",
        &Station::new("N7LEM", &ether.at).port("vhf", "2m"),
    );
    let vk2dot = Packetd::start(
        &bins,
        dir.path(),
        "vk2dot",
        &Station::new("VK2DOT", &ether.at).port("vhf", "2m"),
    );
    let [port] = free_ports::<1>();
    let station = format!(
        "station {{\n    id \"N7LEM\"\n    storage \":memory:\"\n}}\ntnc {{\n    address {}\n}}\n",
        n7lem.sessions.kdl()
    );
    let addresses = format!("ax25 \"N7LEM-5\"\n        address tcp \"127.0.0.1\" {port}");
    let (_stationd, config) =
        stationd(dir.path(), &station, &spawned("ECHO", "echo", "tty", &addresses));
    let config = std::path::absolute(&config).unwrap();
    wait_for_port("stationd", port, WITHIN);

    let mut telnet = Telnet::connect(port, WITHIN);
    telnet.expect("user: ", WITHIN);
    telnet.say("W1AW");
    let greeting = telnet.expect("pid ", WITHIN);
    let telnet_said = greeting + &telnet.expect("\r\n", WITHIN);
    telnet.say("hello");
    let echoed = telnet.expect("you said: hello\r\n", WITHIN);

    let deadline = Instant::now() + WITHIN;
    let ax25_said = loop {
        let (ok, stdout, stderr) = bins.place_call(&[
            "N7LEM-5",
            "--from",
            "VK2DOT",
            "--sessions",
            &vk2dot.sessions.url(),
            "--send",
            "hello",
            "--seconds",
            "3",
        ]);
        if ok && stdout.contains("you said: hello") {
            break stdout;
        }
        assert!(Instant::now() < deadline, "no AX.25 session: {stdout:?} {stderr}");
        std::thread::sleep(Duration::from_millis(500));
    };

    let telnet_pid = pid(&telnet_said);
    assert_eq!(
        from(&telnet_said, "URF_REMOTE_USER"),
        format!(
            "URF_REMOTE_USER=W1AW\r\nURF_PROTOCOL=telnet\r\nURF_AUTHENTICATED unset\r\n\
             URF_CONFIG={}\r\npid {telnet_pid}\r\n",
            config.display()
        )
    );
    assert_eq!(echoed, "hello\r\nyou said: hello\r\n");
    let ax25_pid = pid(&ax25_said.replace('\r', "\n"));
    assert_eq!(
        ax25_said.replace('\r', "\n").lines().filter(|l| !l.is_empty()).collect::<Vec<_>>(),
        [
            "URF_REMOTE_USER=VK2DOT".to_owned(),
            "URF_PROTOCOL=AX.25".to_owned(),
            "URF_AUTHENTICATED unset".to_owned(),
            format!("URF_CONFIG={}", config.display()),
            format!("pid {ax25_pid}"),
            "you said: hello".to_owned(),
        ]
    );
    assert_ne!(telnet_pid, ax25_pid);
    drop(vk2dot);
    drop(n7lem);
    drop(ether);
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_telnet_caller_and_an_ax25_caller_reach_the_node_at_once_in_two_ubbnode_processes() {
    let bins = Bins::from_env();
    let dir = tempfile::tempdir().unwrap();
    let ether = Ether::start(&bins, dir.path(), &["2m"]);
    let n7lem = Packetd::start(
        &bins,
        dir.path(),
        "n7lem",
        &Station::new("N7LEM", &ether.at).port("vhf", "2m"),
    );
    let vk2dot = Packetd::start(
        &bins,
        dir.path(),
        "vk2dot",
        &Station::new("VK2DOT", &ether.at).port("vhf", "2m"),
    );
    let [telnet_port, listing_port] = free_ports::<2>();
    let station = format!(
        "station {{\n    id \"N7LEM\"\n    storage \":memory:\"\n}}\ntnc {{\n    address {}\n}}\n",
        n7lem.sessions.kdl()
    );
    let services = format!(
        "    telnet {{\n        address tcp \"127.0.0.1\" {telnet_port}\n    }}\n{}",
        spawned("LIST", "sessions", "socket", &format!("tcp \"127.0.0.1\" {listing_port}"))
    );
    support::ubbnode();
    let (_stationd, _) = stationd(dir.path(), &station, &services);
    wait_for_port("stationd", telnet_port, WITHIN);

    let mut telnet = Telnet::connect(telnet_port, WITHIN);
    telnet.expect("user: ", WITHIN);
    telnet.say("W1AW");
    telnet.expect("N7LEM > ", WITHIN);

    let sessions = vk2dot.sessions.url();
    let calling = std::thread::spawn(move || {
        let bins = Bins::from_env();
        let deadline = Instant::now() + WITHIN;
        loop {
            let (ok, stdout, stderr) = bins.place_call(&[
                "N7LEM",
                "--from",
                "VK2DOT",
                "--sessions",
                &sessions,
                "--seconds",
                "8",
            ]);
            if ok && stdout.contains("N7LEM > ") {
                return stdout;
            }
            assert!(Instant::now() < deadline, "no AX.25 session: {stdout:?} {stderr}");
            std::thread::sleep(Duration::from_millis(500));
        }
    });

    let deadline = Instant::now() + WITHIN;
    let listing = loop {
        let mut listing = Caller::logged_in(listing_port, "KZ2X");
        let heard = listing.rest();
        let heard = from(&heard, "W1AW").to_owned();
        if heard.contains("VK2DOT AX.25 node") {
            break heard;
        }
        assert!(Instant::now() < deadline, "the AX.25 session never listed: {heard}");
        std::thread::sleep(Duration::from_millis(500));
    };
    let pids: Vec<&str> = listing
        .lines()
        .filter(|line| line.contains(" node pid "))
        .map(|line| line.rsplit_once(' ').unwrap().1)
        .collect();
    let shape: Vec<String> = listing
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| line.rsplit_once(" pid ").map_or(line, |(before, _)| before).to_owned())
        .collect();
    assert_eq!(shape, ["W1AW telnet node", "VK2DOT AX.25 node", "KZ2X telnet LIST"]);
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1]);
    assert!(calling.join().unwrap().contains("N7LEM > "));
}
