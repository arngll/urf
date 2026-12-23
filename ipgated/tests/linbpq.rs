// SPDX-License-Identifier: ISC

use std::time::Duration;

use testkit::axinetd::Axinetd;
use testkit::linbpq::{self, Config, bpq_config, linbpq_bin};
use testkit::packetd::{Bins, Netrom, Packetd, Station};
use testkit::{free_ports, log_dir, socket_at, write_file};

mod support;

const LINBPQ: &str = "G8BPQ-1";

const ADAPTER: &str = "eth0";

const WIRED: [&str; 4] = [
    "link set lo up",
    "tuntap add dev eth0 mode tap",
    "addr add 192.0.2.1/24 dev eth0",
    "link set eth0 up",
];

fn wired(test: &str) -> bool {
    if !urf::test_util::netns::inside(test) {
        return false;
    }
    for command in WIRED {
        let status = std::process::Command::new("ip").args(command.split(' ')).status().unwrap();
        assert!(status.success(), "ip {command}: {status}");
    }
    true
}

fn ip_gateway(arp: &str) -> String {
    format!(
        "\nIPGATEWAY\nADAPTER {ADAPTER}\nIPAddr 44.140.0.3\nIPNetMask 255.255.255.0\nIPPorts 1\n{arp}****\n"
    )
}

const ON_A_LINK: &str = "ARP 44.0.0.1 KZ2X-7 1 V\n";

struct Rig {
    dir: testkit::LogDir,
    sessions: std::path::PathBuf,
    _children: Vec<testkit::ChildGuard>,
}

fn rig(arp: &str, netrom: bool) -> Rig {
    let bin = linbpq_bin();
    let dir = log_dir();
    let bins = Bins::from_env();
    let [bpq_udp, packetd_udp, telnet] = free_ports::<3>();
    let peers = [("N7LEM", packetd_udp), ("KZ2X-7", packetd_udp)];
    let bpq = bpq_config(&Config {
        nodecall: LINBPQ,
        alias: "BPQNOD",
        peers: &peers,
        udp: bpq_udp,
        telnet,
        ..Config::default()
    }) + &ip_gateway(arp);
    let linbpq = linbpq::start(&bin, &dir, &bpq, telnet, &dir.join("linbpq.log"), &[]);
    let (axinetd, modem) = Axinetd::serving()
        .bind(packetd_udp)
        .peer("2m", bpq_udp)
        .start(&bins, &dir.join("axinetd.log"));
    let sessions = socket_at(&dir, "sessions.sock");
    let station = Station::new("N7LEM", &modem).port("udp", "2m").sessions_at(&sessions);
    let station = if netrom {
        let route = format!("route \"{LINBPQ}\" port=\"udp\" quality=200");
        station.block(&Netrom::every(1).kdl()).netrom_route(&route)
    } else {
        station
    };
    let packetd = Packetd::start(&bins, &dir, "packetd", &station);
    Rig { dir, sessions, _children: vec![linbpq, axinetd, packetd.child] }
}

fn ping(rig: &Rig, neighbors: &[(&str, &str)]) -> (u32, u32) {
    pinged(rig, neighbors, false).0
}

fn pinged(rig: &Rig, neighbors: &[(&str, &str)], tap: bool) -> ((u32, u32), Vec<String>) {
    let arp = [("44.0.0.3", LINBPQ)];
    let interface = support::Interface { port: "udp", id: "KZ2X-7", neighbors, arp: &arp };
    let config = support::config(&rig.sessions, &interface);
    let config = if tap { support::tapped(&config) } else { config };
    let config = write_file(&rig.dir, "ipgated.kdl", &config);
    let log = rig.dir.join("ipgated.log");
    support::ping_seeing(
        &config,
        &log,
        &support::Ping::over_ax25("44.140.0.0/16 via 44.0.0.3", "44.140.0.3"),
    )
}

const LINBPQ_MAC: &str = "02:31:3a:66:ce:af";

#[test]
#[ignore = "stands LinBPQ up and makes a TUN device in a user and network namespace: tools/interop.sh"]
fn ipgated_pings_linbpqs_ip_gateway_through_a_gateway_in_ax25_ui_frames() {
    if !wired("ipgated_pings_linbpqs_ip_gateway_through_a_gateway_in_ax25_ui_frames") {
        return;
    }
    let rig = rig("", false);
    assert_eq!(ping(&rig, &[]), (5, 5));
}

#[test]
#[ignore = "stands LinBPQ up and makes a TUN device in a user and network namespace: tools/interop.sh"]
fn ipgated_pings_linbpq_in_virtual_circuit_mode_beside_a_text_session() {
    if !wired("ipgated_pings_linbpq_in_virtual_circuit_mode_beside_a_text_session") {
        return;
    }
    let rig = rig(ON_A_LINK, false);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut text = runtime.block_on(support::Text::call(&rig.sessions, "udp", "KZ2X-7", LINBPQ));
    runtime.block_on(text.say("PORTS"));
    let ports = runtime.block_on(text.hear("Telnet", Duration::from_secs(20)));
    assert!(ports.contains("AXIP"), "{ports}");
    assert_eq!(ping(&rig, &[(LINBPQ, "vc")]), (5, 5));
    runtime.block_on(text.say("PORTS"));
    let ports = runtime.block_on(text.hear("Telnet", Duration::from_secs(20)));
    assert!(ports.contains("AXIP"), "{ports}");
}

#[test]
#[ignore = "stands LinBPQ up and makes a TUN device in a user and network namespace: tools/interop.sh"]
fn a_link_linbpq_opens_to_carry_ip_rings_no_node_here() {
    if !wired("a_link_linbpq_opens_to_carry_ip_rings_no_node_here") {
        return;
    }
    let rig = rig(ON_A_LINK, false);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut node = runtime.block_on(support::node(&rig.sessions, "udp", "KZ2X-7"));
    assert_eq!(ping(&rig, &[(LINBPQ, "datagram")]), (5, 5));
    assert!(!runtime.block_on(support::rang(&mut node)), "the node here was rung");
}

const AT_PACKETD: &str = "ARP 44.0.0.1 N7LEM 0 V\n";

#[test]
#[ignore = "stands LinBPQ up and makes a TUN device in a user and network namespace: tools/interop.sh"]
fn ipgated_pings_linbpqs_ip_gateway_across_netrom() {
    if !wired("ipgated_pings_linbpqs_ip_gateway_across_netrom") {
        return;
    }
    let rig = rig(AT_PACKETD, true);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(support::routed(&rig.sessions, LINBPQ));
    let config = support::netrom_config(&rig.sessions, "N7LEM", &[("44.0.0.3", LINBPQ)]);
    let config = write_file(&rig.dir, "ipgated.kdl", &config);
    let ping = support::Ping {
        device: "nr0",
        address: "44.0.0.1/24",
        route: "44.140.0.0/16 via 44.0.0.3",
        target: "44.140.0.3",
        size: 208,
        warm_up: 90,
    };
    assert_eq!(support::ping(&config, &rig.dir.join("ipgated.log"), &ping), (5, 5));
}

#[test]
#[ignore = "stands LinBPQ up and makes a TAP device in a user and network namespace: tools/interop.sh"]
fn ipgated_in_tap_mode_pings_linbpqs_ip_gateway_in_ax25_ui_frames() {
    if !wired("ipgated_in_tap_mode_pings_linbpqs_ip_gateway_in_ax25_ui_frames") {
        return;
    }
    let rig = rig("", false);
    let (pinged, neighbors) = pinged(&rig, &[], true);
    assert_eq!(pinged, (5, 5));
    assert_eq!(support::lladdr(&neighbors, "44.0.0.3").as_deref(), Some(LINBPQ_MAC));
}

#[test]
#[ignore = "stands LinBPQ up and makes a TAP device in a user and network namespace: tools/interop.sh"]
fn ipgated_in_tap_mode_pings_linbpq_in_virtual_circuit_mode() {
    if !wired("ipgated_in_tap_mode_pings_linbpq_in_virtual_circuit_mode") {
        return;
    }
    let rig = rig(ON_A_LINK, false);
    let (pinged, neighbors) = pinged(&rig, &[(LINBPQ, "vc")], true);
    assert_eq!(pinged, (5, 5));
    assert_eq!(support::lladdr(&neighbors, "44.0.0.3").as_deref(), Some(LINBPQ_MAC));
}

#[test]
#[ignore = "stands LinBPQ up and makes a TAP device in a user and network namespace: tools/interop.sh"]
fn ipgated_in_tap_mode_pings_linbpqs_ip_gateway_across_netrom() {
    if !wired("ipgated_in_tap_mode_pings_linbpqs_ip_gateway_across_netrom") {
        return;
    }
    let rig = rig(AT_PACKETD, true);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(support::routed(&rig.sessions, LINBPQ));
    let config = support::netrom_config(&rig.sessions, "N7LEM", &[("44.0.0.3", LINBPQ)]);
    let config = write_file(&rig.dir, "ipgated.kdl", &support::tapped(&config));
    let ping = support::Ping {
        device: "nr0",
        address: "44.0.0.1/24",
        route: "44.140.0.0/16 via 44.0.0.3",
        target: "44.140.0.3",
        size: 208,
        warm_up: 90,
    };
    let (pinged, neighbors) = support::ping_seeing(&config, &rig.dir.join("ipgated.log"), &ping);
    assert_eq!(pinged, (5, 5));
    assert_eq!(support::lladdr(&neighbors, "44.0.0.3").as_deref(), Some(LINBPQ_MAC));
}
