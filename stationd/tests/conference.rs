// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::{Duration, Instant};

use testkit::packetd::{Bins, Ether, Packetd, Station};
use testkit::{ChildGuard, Telnet, free_ports, wait_for_port, write_file};

mod support;

const WITHIN: Duration = Duration::from_secs(30);

struct Conference {
    dir: tempfile::TempDir,
    _children: Vec<ChildGuard>,
    vk2dot: String,
    telnet: u16,
}

fn conference() -> Conference {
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
    let [telnet] = free_ports::<1>();
    support::ubbnode();
    let config = write_file(
        dir.path(),
        "stationd.kdl",
        &format!(
            r#"{}tnc {{
    address {}
}}
services {{
    telnet {{
        address tcp "127.0.0.1" {telnet}
    }}
    chat {{
        welcome "Welcome to chat!"
        address ax25 "N7LEM-2"
    }}
    convers {{
        address ax25 "N7LEM-4"
    }}
}}
"#,
            support::station(&dir.path().join("data")),
            n7lem.sessions.kdl()
        ),
    );
    let stationd = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_stationd")),
        &[config.to_str().unwrap()],
        &dir.path().join("stationd.log"),
        &[],
    );
    stationd.says("stationd daemon up", WITHIN);
    wait_for_port("stationd", telnet, WITHIN);
    let url = vk2dot.sessions.url();
    Conference {
        dir,
        _children: vec![ether.child, n7lem.child, vk2dot.child, stationd],
        vk2dot: url,
        telnet,
    }
}

impl Conference {
    fn call(&self, called: &str, send: &str) -> std::thread::JoinHandle<String> {
        let (called, send, sessions) = (called.to_owned(), send.to_owned(), self.vk2dot.clone());
        std::thread::spawn(move || {
            let bins = Bins::from_env();
            let deadline = Instant::now() + WITHIN;
            loop {
                let (ok, stdout, stderr) = bins.place_call(&[
                    &called,
                    "--from",
                    "VK2DOT",
                    "--sessions",
                    &sessions,
                    "--send",
                    &send,
                    "--seconds",
                    "8",
                ]);
                if ok && !stdout.is_empty() {
                    return stdout.replace('\r', "\n");
                }
                assert!(Instant::now() < deadline, "no call to {called}: {stdout:?} {stderr}");
                std::thread::sleep(Duration::from_millis(500));
            }
        })
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("ubbnode.log")).unwrap_or_default()
    }
}

fn telnet(port: u16, command: &str) -> Telnet {
    let mut telnet = Telnet::connect(port, WITHIN);
    telnet.expect("user: ", WITHIN);
    telnet.say("W1AW");
    telnet.expect("N7LEM > ", WITHIN);
    telnet.say(command);
    telnet
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_telnet_user_and_an_ax25_user_chat_from_two_processes() {
    let conference = conference();
    let mut w1aw = telnet(conference.telnet, "CHAT");
    w1aw.expect("  W1AW\r\n", WITHIN);
    let vk2dot = conference.call("N7LEM-2", "hello from the air");
    let heard = w1aw.expect("hello from the air\r\n", WITHIN);
    w1aw.say("hello from telnet");
    w1aw.expect("hello from telnet\r\n", WITHIN);
    let air = vk2dot.join().unwrap();
    assert_eq!(
        (heard.as_str(), air.as_str()),
        (
            "*** VK2DOT has joined the chat\r\nVK2DOT: hello from the air\r\n",
            "Welcome to chat!\nHello VK2DOT, welcome to N7LEM-2 chat\nType /H for help\nUsers:\n  \
             VK2DOT\n  W1AW\nW1AW: hello from telnet\n"
        ),
        "{}",
        conference.log()
    );
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_telnet_user_and_an_ax25_user_talk_in_convers_from_two_processes() {
    let conference = conference();
    let mut w1aw = telnet(conference.telnet, "CONVERS");
    w1aw.expect("*** You are W1AW on channel 0.\r\n", WITHIN);
    let vk2dot = conference.call("N7LEM-4", "/name vk2dot\rhello from the air");
    let heard = w1aw.expect("hello from the air\r\n", WITHIN);
    w1aw.say("hello from telnet");
    w1aw.expect("hello from telnet\r\n", WITHIN);
    let air = vk2dot.join().unwrap();
    assert_eq!(
        (heard.as_str(), air.as_str()),
        (
            "*** vk2dot has joined channel 0.\r\n*** VK2DOT is now vk2dot.\r\n<vk2dot> hello from the air\r\n",
            "CONVERS.  Type /name <yours> before you speak, /? for help.\n*** You are vk2dot on \
             channel 0.\n<vk2dot> hello from the air\n<W1AW> hello from telnet\n"
        ),
        "{}",
        conference.log()
    );
}
