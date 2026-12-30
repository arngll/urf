// SPDX-License-Identifier: ISC

use std::process::Command;

use interop::packetd as support;
use support::{Packetd, Station, bins, ipmodemd, log_dir};

const ONE_CHANNEL: &str = r#"
socket "udp0" bind udp "127.0.0.1" 0
channel "inet" {
    route "*" udp "udp0" "*"
}
"#;

#[test]
fn packetctl_ports_prints_the_sizes_of_a_port_that_has_sent_nothing_and_of_the_loopback() {
    let dir = log_dir();
    let bins = bins();
    let (_ipmodemd, modem) =
        ipmodemd::Config::start_with_file(&bins, &dir.join("ipmodemd.log"), ONE_CHANNEL);
    let station = Station::new("N7LEM", &modem).port_with("inet", "inet", "paclen 64 160");
    let packetd = Packetd::start(&bins, &dir, "packetd", &station);

    let output = Command::new(bins.packetctl())
        .arg("--control")
        .arg(&packetd.control)
        .arg("ports")
        .output()
        .expect("run packetctl");

    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "inet: paclen 160, streams cut at 160\nLOCAL: paclen 65535\n"
    );
    assert!(output.status.success());
}
