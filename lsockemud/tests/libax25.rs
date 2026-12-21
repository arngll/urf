// SPDX-License-Identifier: ISC

use std::process::Command;

mod support;

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_loads_the_axports_ports_whose_interfaces_lsockemud_serves_up_from_packetd() {
    let near = support::Lsockemud::start();

    let include = [near.libax25.join("include")];
    let libraries = [(near.libax25.join("lib"), "ax25"), (support::librax25(), "rax25")];
    let ports = support::compiled(&near.dir, "ports", &include, &libraries);
    let output = Command::new(ports)
        .env(rax25_wire::SOCKET_VARIABLE, &near.socket)
        .output()
        .expect("the program starts");
    assert!(
        output.status.success(),
        "{}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "ax25_config_load_ports: 2\nvhf KZ2X-1 ax0\nhf KZ2X-3 ax1\n"
    );
}
