// SPDX-License-Identifier: ISC

use testkit::packetd::{Address, Bins, Ether, Packetd, Station};
use testkit::{log_dir, socket_at, write_file};

use interop::ipgated as support;

fn paired(call: &str, modem: &Address, address: &str, other: &str, other_address: &str) -> Station {
    let route = format!("    route \"{other_address}\" via=\"{other}\" port=\"vhf\"");
    Station::new(call, modem)
        .port_with("vhf", "2m", "t1 \"2s\"\nt2 \"500ms\"\nt3 \"2s\"\nn2 3")
        .block("rose {\n}\n")
        .rose(address, &route)
}

#[test]
fn two_ipgated_ping_each_other_over_rose_through_tun_and_tap_devices() {
    let dir = log_dir();
    let bins = Bins::from_env();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let (a_client_socket, b_client_socket) = (socket_at(&dir, "a.sock"), socket_at(&dir, "b.sock"));
    let a = paired("N7LEM", &ether.at, "2080000001", "VK2DOT", "2080000002")
        .client_at(&a_client_socket);
    let b = paired("VK2DOT", &ether.at, "2080000002", "N7LEM", "2080000001")
        .client_at(&b_client_socket);
    let _a = Packetd::start(&bins, &dir, "a", &a);
    let _b = Packetd::start(&bins, &dir, "b", &b);
    let config_b =
        support::rose_config(&b_client_socket, "2080000002", &[("44.0.2.1", "2080000001")]);
    let config_b = write_file(&dir, "ipgated-b.kdl", &config_b);
    let _answering =
        support::Answering::start(&config_b, &dir.join("ipgated-b.log"), "rs0", "44.0.2.2/24");
    let config_a =
        support::rose_config(&a_client_socket, "2080000001", &[("44.0.2.2", "2080000002")]);
    for (tap, name) in [(false, "ipgated-a.kdl"), (true, "ipgated-a-tap.kdl")] {
        let config = if tap { support::tapped(&config_a) } else { config_a.clone() };
        let config = write_file(&dir, name, &config);
        let ping = support::Ping {
            device: "rs0",
            address: "44.0.2.1/24",
            route: "",
            target: "44.0.2.2",
            size: 56,
            warm_up: 60,
        };
        let (pinged, neighbors) = support::ping_seeing(&config, &dir.join("ipgated-a.log"), &ping);
        assert_eq!(pinged, (5, 5), "tap {tap}");
        let seen = support::lladdr(&neighbors, "44.0.2.2");
        assert_eq!(seen.as_deref(), tap.then_some("06:00:00:00:00:02"), "tap {tap}");
    }
}
