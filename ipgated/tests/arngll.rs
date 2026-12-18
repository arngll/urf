// SPDX-License-Identifier: ISC

use testkit::packetd::{Address, Bins, Ether, Packetd, Station};
use testkit::{log_dir, socket_at, write_file};

mod support;

fn station(call: &str, modem: &Address) -> Station {
    Station::new(call, modem).port_with(
        "vhf",
        "2m",
        "arngll {\n    ack-timeout \"1s\"\n    retries 2\n}",
    )
}

#[test]
#[ignore = "makes TUN devices in two user and network namespaces: tools/interop.sh"]
fn two_ipgated_ping_each_other_over_arngll_in_ipv4() {
    let dir = log_dir();
    let bins = Bins::from_env();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let (a_sessions, b_sessions) = (socket_at(&dir, "a.sock"), socket_at(&dir, "b.sock"));
    let _a =
        Packetd::start(&bins, &dir, "a", &station("N7LEM", &ether.at).sessions_at(&a_sessions));
    let _b =
        Packetd::start(&bins, &dir, "b", &station("VK2DOT", &ether.at).sessions_at(&b_sessions));
    let config_b =
        write_file(&dir, "ipgated-b.kdl", &support::arngll_config(&b_sessions, "vhf", "VK2DOT"));
    let _answering =
        support::Answering::start(&config_b, &dir.join("ipgated-b.log"), "ar4", "44.0.3.2/24");
    let config_a =
        write_file(&dir, "ipgated-a.kdl", &support::arngll_config(&a_sessions, "vhf", "N7LEM"));
    let ping = |size| support::Ping {
        device: "ar4",
        address: "44.0.3.1/24",
        route: "",
        target: "44.0.3.2",
        size,
        warm_up: 30,
    };
    let log = dir.join("ipgated-a.log");
    assert_eq!(support::ping(&config_a, &log, &ping(56)), (5, 5));
    assert_eq!(support::ping(&config_a, &log, &ping(0)), (5, 5));
}

fn station6(call: &str, modem: &Address) -> Station {
    Station::new(call, modem).port_with(
        "vhf",
        "2m",
        "max-frame-size 1500\narngll {\n    protocol 5\n    ack-timeout \"1s\"\n    retries 2\n}",
    )
}

#[test]
#[ignore = "makes TUN devices in two user and network namespaces: tools/interop.sh"]
fn two_ipgated_ping_each_other_over_arngll_in_ipv6() {
    let dir = log_dir();
    let bins = Bins::from_env();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let (a_sessions, b_sessions) = (socket_at(&dir, "a.sock"), socket_at(&dir, "b.sock"));
    let _a =
        Packetd::start(&bins, &dir, "a", &station6("N7LEM", &ether.at).sessions_at(&a_sessions));
    let _b =
        Packetd::start(&bins, &dir, "b", &station6("VK2DOT", &ether.at).sessions_at(&b_sessions));
    let config_b =
        write_file(&dir, "ipgated-b.kdl", &support::arngll6_config(&b_sessions, "vhf", "VK2DOT"));
    let _answering =
        support::Answering::start(&config_b, &dir.join("ipgated-b.log"), "ar6", "2001:db8:3::2/64");
    let config_a =
        write_file(&dir, "ipgated-a.kdl", &support::arngll6_config(&a_sessions, "vhf", "N7LEM"));
    let ping = |target| support::Ping {
        device: "ar6",
        address: "2001:db8:3::1/64",
        route: "",
        target,
        size: 56,
        warm_up: 30,
    };
    let log = dir.join("ipgated-a.log");
    assert_eq!(support::ping(&config_a, &log, &ping("2001:db8:3::2")), (5, 5));
    assert_eq!(support::ping(&config_a, &log, &ping("fe80::8b:55ff:fe1b:6c00%ar6")), (5, 5));
}

fn station_lowpan(call: &str, modem: &Address) -> Station {
    Station::new(call, modem).port_with(
        "vhf",
        "2m",
        "max-frame-size 256\narngll {\n    protocol 6\n    ack-timeout \"1s\"\n    retries 2\n}",
    )
}

#[test]
#[ignore = "makes TUN devices in two user and network namespaces: tools/interop.sh"]
fn two_ipgated_ping_each_other_over_arngll_under_protocol_6_in_fragments() {
    let dir = log_dir();
    let bins = Bins::from_env();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let (a_sessions, b_sessions) = (socket_at(&dir, "a.sock"), socket_at(&dir, "b.sock"));
    let a = station_lowpan("N7LEM", &ether.at).sessions_at(&a_sessions);
    let b = station_lowpan("VK2DOT", &ether.at).sessions_at(&b_sessions);
    let (_a, _b) = (Packetd::start(&bins, &dir, "a", &a), Packetd::start(&bins, &dir, "b", &b));
    let config_b =
        write_file(&dir, "ipgated-b.kdl", &support::arngll6_config(&b_sessions, "vhf", "VK2DOT"));
    let _answering =
        support::Answering::start(&config_b, &dir.join("ipgated-b.log"), "ar6", "2001:db8:3::2/64");
    let config_a =
        write_file(&dir, "ipgated-a.kdl", &support::arngll6_config(&a_sessions, "vhf", "N7LEM"));
    let ping = |target, size| support::Ping {
        device: "ar6",
        address: "2001:db8:3::1/64",
        route: "",
        target,
        size,
        warm_up: 30,
    };
    let log = dir.join("ipgated-a.log");
    for size in [56, 600, 0] {
        assert_eq!(support::ping(&config_a, &log, &ping("2001:db8:3::2", size)), (5, 5), "{size}");
    }
    let link_local = "fe80::8b:55ff:fe1b:6c00%ar6";
    assert_eq!(support::ping(&config_a, &log, &ping(link_local, 600)), (5, 5));
}

const VK2DOT_MAC: &str = "02:8b:55:1b:6c:00";

fn tap_to_tun(
    station: fn(&str, &Address) -> Station,
    family: &str,
) -> (std::path::PathBuf, Vec<Box<dyn std::any::Any>>, testkit::LogDir) {
    let dir = log_dir();
    let bins = Bins::from_env();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let (a_sessions, b_sessions) = (socket_at(&dir, "a.sock"), socket_at(&dir, "b.sock"));
    let a = Packetd::start(&bins, &dir, "a", &station("N7LEM", &ether.at).sessions_at(&a_sessions));
    let b =
        Packetd::start(&bins, &dir, "b", &station("VK2DOT", &ether.at).sessions_at(&b_sessions));
    let (config_b, device, address) = match family {
        "ipv4" => (support::arngll_config(&b_sessions, "vhf", "VK2DOT"), "ar4", "44.0.3.2/24"),
        _ => (support::arngll6_config(&b_sessions, "vhf", "VK2DOT"), "ar6", "2001:db8:3::2/64"),
    };
    let config_b = write_file(&dir, "ipgated-b.kdl", &config_b);
    let answering =
        support::Answering::start(&config_b, &dir.join("ipgated-b.log"), device, address);
    let config_a = match family {
        "ipv4" => support::arngll_config(&a_sessions, "vhf", "N7LEM"),
        _ => support::arngll6_config(&a_sessions, "vhf", "N7LEM"),
    };
    let config_a = write_file(&dir, "ipgated-a.kdl", &support::tapped(&config_a));
    let kept: Vec<Box<dyn std::any::Any>> =
        vec![Box::new(ether), Box::new(a), Box::new(b), Box::new(answering)];
    (config_a, kept, dir)
}

#[test]
#[ignore = "makes a TAP and a TUN device in two user and network namespaces: tools/interop.sh"]
fn ipgated_in_tap_mode_pings_one_in_tun_mode_over_arngll_in_ipv4() {
    let (config, _kept, dir) = tap_to_tun(station, "ipv4");
    let ping = support::Ping {
        device: "ar4",
        address: "44.0.3.1/24",
        route: "",
        target: "44.0.3.2",
        size: 56,
        warm_up: 30,
    };
    let (pinged, neighbors) = support::ping_seeing(&config, &dir.join("ipgated-a.log"), &ping);
    assert_eq!(pinged, (5, 5));
    assert_eq!(support::lladdr(&neighbors, "44.0.3.2").as_deref(), Some(VK2DOT_MAC));
}

#[test]
#[ignore = "makes a TAP and a TUN device in two user and network namespaces: tools/interop.sh"]
fn ipgated_in_tap_mode_pings_one_in_tun_mode_over_arngll_in_ipv6() {
    let (config, _kept, dir) = tap_to_tun(station6, "ipv6");
    let ping = |target| support::Ping {
        device: "ar6",
        address: "2001:db8:3::1/64",
        route: "",
        target,
        size: 56,
        warm_up: 30,
    };
    let log = dir.join("ipgated-a.log");
    let (pinged, neighbors) = support::ping_seeing(&config, &log, &ping("2001:db8:3::2"));
    assert_eq!(pinged, (5, 5));
    assert_eq!(support::lladdr(&neighbors, "2001:db8:3::2").as_deref(), Some(VK2DOT_MAC));
    assert_eq!(support::ping(&config, &log, &ping("fe80::8b:55ff:fe1b:6c00%ar6")), (5, 5));
}

#[test]
#[ignore = "makes a TAP and a TUN device in two user and network namespaces: tools/interop.sh"]
fn ipgated_in_tap_mode_pings_one_in_tun_mode_under_protocol_6() {
    let (config, _kept, dir) = tap_to_tun(station_lowpan, "ipv6");
    let ping = support::Ping {
        device: "ar6",
        address: "2001:db8:3::1/64",
        route: "",
        target: "2001:db8:3::2",
        size: 600,
        warm_up: 30,
    };
    assert_eq!(support::ping(&config, &dir.join("ipgated-a.log"), &ping), (5, 5));
}
