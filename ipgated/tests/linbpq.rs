// SPDX-License-Identifier: ISC

use testkit::axinetd::Axinetd;
use testkit::linbpq::{self, bpq_config, linbpq_bin};
use testkit::packetd::{Bins, Packetd, Station};
use testkit::{free_ports, log_dir, socket_at, write_file};

mod support;

const IP_GATEWAY: &str =
    "\nIPGATEWAY\nIPAddr 44.140.0.3\nIPNetMask 255.255.255.0\nNoDefaultRoute\nIPPorts 1\n****\n";

#[test]
#[ignore = "stands LinBPQ up and makes a TUN device in a user and network namespace: tools/interop.sh"]
fn ipgated_pings_linbpqs_ip_gateway_through_a_gateway_in_ax25_ui_frames() {
    let bin = linbpq_bin();
    let dir = log_dir();
    let bins = Bins::from_env();
    let [bpq_udp, packetd_udp, telnet] = free_ports::<3>();
    let peers = [("N7LEM", packetd_udp), ("KZ2X-7", packetd_udp)];
    let bpq = bpq_config("G8BPQ-1", "BPQNOD", &peers, bpq_udp, telnet, false, &[]) + IP_GATEWAY;
    let _linbpq = linbpq::start(&bin, &dir, &bpq, telnet, &dir.join("linbpq.log"), &[]);
    let (_axinetd, modem) = Axinetd::serving()
        .bind(packetd_udp)
        .peer("2m", bpq_udp)
        .start(&bins, &dir.join("axinetd.log"));
    let sessions = socket_at(&dir, "sessions.sock");
    let station = Station::new("N7LEM", &modem).port("udp", "2m").sessions_at(&sessions);
    let _packetd = Packetd::start(&bins, &dir, "packetd", &station);
    let config = support::config(&sessions, "udp", "KZ2X-7", &[("44.0.0.3", "G8BPQ-1")]);
    let config = write_file(&dir, "ipgated.kdl", &config);
    let log = dir.join("ipgated.log");
    assert_eq!(support::ping(&config, &log, "44.140.0.0/16 via 44.0.0.3", "44.140.0.3"), (5, 5));
}
