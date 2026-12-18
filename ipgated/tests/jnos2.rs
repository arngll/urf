// SPDX-License-Identifier: ISC

use std::time::Duration;

use testkit::axinetd::Axinetd;
use testkit::jnos2::{FTPUSERS, JNOS2, autoexec, jnos2_bin, mailbox_banner, mailbox_prompt};
use testkit::packetd::{Bins, Netrom, Packetd, Station};
use testkit::{SerialLine, log_dir, socket_at, spawn, write_file};

mod support;

const ADDRESSED: &str = "ifconfig kiss0 ipaddress 44.0.0.2\nifconfig kiss0 netmask 0xffffff00\n";

const VC: &str = "mode kiss0 vc\n";

struct Rig {
    dir: testkit::LogDir,
    sessions: std::path::PathBuf,
    _root: tempfile::TempDir,
    _line: SerialLine,
    _children: Vec<testkit::ChildGuard>,
}

fn rig(netrom: bool, extra: &str) -> Rig {
    let bin = jnos2_bin();
    let dir = log_dir();
    let bins = Bins::from_env();
    let (mut axinetd, modem) =
        Axinetd::serving().kiss_listen("link", 0).start(&bins, &dir.join("axinetd.log"));
    let kiss = axinetd.bound("channel.link", Duration::from_secs(10)).port();
    let line = SerialLine::to_port(kiss, Duration::from_secs(10));
    let jnos = dir.join("jnos");
    std::fs::create_dir_all(&jnos).unwrap();
    let device = line.slave().strip_prefix("/dev/").unwrap().display().to_string();
    write_file(&jnos, "autoexec.nos", &(autoexec(&[device], netrom) + ADDRESSED + extra));
    write_file(&jnos, "ftpusers", FTPUSERS);
    let root = tempfile::Builder::new().prefix("jnos2-").tempdir_in("/tmp").unwrap();
    let at = root.path().join("r");
    std::os::unix::fs::symlink(&jnos, &at).unwrap();
    let jnos = spawn(&bin, &["-d", at.to_str().unwrap()], &dir.join("jnos.log"));
    let sessions = socket_at(&dir, "sessions.sock");
    let station = Station::new("N7LEM", &modem).port("kiss", "link").sessions_at(&sessions);
    let station = if netrom {
        let route = format!("route \"{JNOS2}\" port=\"kiss\" quality=200");
        station.block(&Netrom::every(1).kdl()).netrom_route(&route)
    } else {
        station
    };
    let packetd = Packetd::start(&bins, &dir, "packetd", &station);
    Rig { dir, sessions, _root: root, _line: line, _children: vec![axinetd, jnos, packetd.child] }
}

fn ping(rig: &Rig, neighbors: &[(&str, &str)]) -> (u32, u32) {
    let interface = support::Interface { port: "kiss", id: "KZ2X-7", neighbors, arp: &[] };
    let config = write_file(&rig.dir, "ipgated.kdl", &support::config(&rig.sessions, &interface));
    let log = rig.dir.join("ipgated.log");
    support::ping(
        &config,
        &log,
        &support::Ping::over_ax25("44.128.0.0/16 via 44.0.0.2", "44.128.0.1"),
    )
}

#[test]
#[ignore = "stands JNOS2 up and makes a TUN device in a user and network namespace: tools/interop.sh"]
fn ipgated_pings_jnos2_through_a_gateway_in_ax25_ui_frames() {
    let rig = rig(false, "");
    assert_eq!(ping(&rig, &[]), (5, 5));
}

#[test]
#[ignore = "stands JNOS2 up and makes a TUN device in a user and network namespace: tools/interop.sh"]
fn ipgated_pings_jnos2_in_virtual_circuit_mode_beside_a_text_session() {
    let rig = rig(false, VC);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut text = runtime.block_on(support::Text::call(&rig.sessions, "kiss", "KZ2X-7", JNOS2));
    runtime.block_on(text.say(""));
    let banner = runtime.block_on(text.hear(">\r", Duration::from_secs(20)));
    assert_eq!(banner, mailbox_banner("kz2x"));
    assert_eq!(ping(&rig, &[(JNOS2, "vc")]), (5, 5));
    runtime.block_on(text.say(""));
    let prompt = runtime.block_on(text.hear(">\r", Duration::from_secs(20)));
    assert_eq!(prompt, mailbox_prompt("kz2x"));
}

const OVER_NETROM: &str = "route add 44.0.0.1/32 netrom\narp add 44.0.0.1 netrom N7LEM\n";

#[test]
#[ignore = "stands JNOS2 up and makes a TUN device in a user and network namespace: tools/interop.sh"]
fn ipgated_pings_jnos2_across_netrom() {
    let rig = rig(true, OVER_NETROM);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(support::routed(&rig.sessions, JNOS2));
    let config = support::netrom_config(&rig.sessions, "N7LEM", &[("44.0.0.2", JNOS2)]);
    let config = write_file(&rig.dir, "ipgated.kdl", &config);
    let ping = support::Ping {
        device: "nr0",
        address: "44.0.0.1/24",
        route: "44.128.0.0/16 via 44.0.0.2",
        target: "44.128.0.1",
        size: 208,
        warm_up: 90,
    };
    assert_eq!(support::ping(&config, &rig.dir.join("ipgated.log"), &ping), (5, 5));
}
