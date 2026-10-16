// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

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
