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
