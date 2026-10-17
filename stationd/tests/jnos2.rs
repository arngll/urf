// SPDX-License-Identifier: ISC

use std::time::Duration;

use testkit::jnos2::{FTPUSERS, JNOS2, autoexec, jnos2_bin, mailbox_banner};
use testkit::packetd::{Address, Bins, Packetd, Station};
use testkit::{ChildGuard, SerialLine, Telnet, free_ports, spawn, wait_for_port, write_file};

mod support;

const WITHIN: Duration = Duration::from_secs(30);

const CHAT: &str = r#"    chat {
        welcome "Welcome to chat!"
        address ax25 "N7LEM-2"
    }
"#;

struct Network {
    dir: tempfile::TempDir,
    telnet: u16,
    children: Vec<ChildGuard>,
    _line: SerialLine,
    _root: tempfile::TempDir,
}

impl Network {
    fn start() -> Self {
        let bins = Bins::from_env();
        let jnos2 = jnos2_bin();
        let dir = tempfile::tempdir().unwrap();
        let [kiss, modem, telnet] = free_ports::<3>();
        let mut children = Vec::new();

        children.push(spawn(
            &bins.bin("axinetd"),
            &[
                "--listen",
                &format!("127.0.0.1:{modem}"),
                "--kiss-listen",
                &format!("link=127.0.0.1:{kiss}"),
            ],
            &dir.path().join("axinetd.log"),
        ));
        wait_for_port("axinetd", modem, Duration::from_secs(10));
        let line = SerialLine::to_port(kiss, Duration::from_secs(10));

        let jnos = dir.path().join("jnos");
        std::fs::create_dir_all(&jnos).unwrap();
        let device = line.slave().strip_prefix("/dev/").unwrap().display().to_string();
        write_file(&jnos, "autoexec.nos", &autoexec(&[device], false));
        write_file(&jnos, "ftpusers", FTPUSERS);
        let root = tempfile::Builder::new().prefix("jnos2-").tempdir_in("/tmp").unwrap();
        let at = root.path().join("r");
        std::os::unix::fs::symlink(&jnos, &at).unwrap();
        children.push(spawn(&jnos2, &["-d", at.to_str().unwrap()], &dir.path().join("jnos.log")));

        let modem = Address::Tcp(std::net::SocketAddr::from(([127, 0, 0, 1], modem)));
        let station = Station::new("N7LEM", &modem).port("kiss", "link");
        let packetd = Packetd::start(&bins, dir.path(), "packetd", &station);
        let sessions = packetd.sessions.kdl();
        children.push(packetd.child);

        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let config = format!(
            r#"{}tnc {{
    address {sessions}
}}
services {{
    telnet {{
        address tcp "127.0.0.1" {telnet}
    }}
    bbs {{
        address ax25 "N7LEM-1"
    }}
{CHAT}}}
"#,
            support::station(&data)
        );
        children.push(support::stationd_up(dir.path(), &config, support::DEBUG));
        wait_for_port("stationd", telnet, Duration::from_secs(20));
        Self { dir, telnet, children, _line: line, _root: root }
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

    fn at_jnos2s_mailbox(&self) -> Telnet {
        let mut operator = Telnet::connect(self.telnet, Duration::from_secs(10));
        operator.expect("user: ", Duration::from_secs(10));
        operator.say("K1ABC");
        operator.expect("N7LEM > ", Duration::from_secs(10));
        operator.say(&format!("C 1 {JNOS2}"));
        operator
            .try_expect("Connected\r\n", WITHIN)
            .unwrap_or_else(|why| panic!("{why}\n{}", self.logs()));
        operator.say("");
        let heard = operator
            .try_expect(&mailbox_banner("k1abc").replace('\r', "\r\n"), WITHIN)
            .unwrap_or_else(|why| panic!("{why}\n{}", self.logs()));
        assert_eq!(heard, format!("\r\n{}", mailbox_banner("k1abc").replace('\r', "\r\n")));
        operator
    }
}

#[test]
#[ignore = "stands a real JNOS2 up: tools/interop.sh"]
fn jnos2_calls_our_node_bbs_and_chat_and_each_answers_in_a_process_of_its_own() {
    let network = Network::start();
    let gateway = |call: &str| {
        format!(
            "C kiss0 {call}\r\nTrying...  The escape character is: CTRL-T\r\n*** connected to {call}\r\n"
        )
    };
    let version = env!("CARGO_PKG_VERSION");
    for (call, answer, heard) in [
        ("N7LEM", "N7LEM > ", "N7LEM > ".to_owned()),
        (
            "N7LEM-1",
            "BBS> ",
            format!(
                "[ubb-{version}-FHB$]\r\nWelcome to the BBS, K1ABC.\r\n0 messages, 0 new for you.\r\nK1ABC BBS> "
            ),
        ),
        ("N7LEM-2", "Welcome to chat!", "Welcome to chat!".to_owned()),
    ] {
        let mut operator = network.at_jnos2s_mailbox();
        operator.say(&format!("C kiss0 {call}"));
        let said = operator
            .try_expect(answer, WITHIN)
            .unwrap_or_else(|why| panic!("{why}\n{}", network.logs()));
        assert_eq!(said, gateway(call) + &heard, "{}", network.logs());
    }
}
