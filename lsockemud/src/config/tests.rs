// SPDX-License-Identifier: ISC

use super::*;

fn stanza(text: &str) -> KdlDocument {
    text.parse().unwrap()
}

#[test]
fn the_control_socket_is_the_one_stationd_gives() {
    assert_eq!(
        control(&stanza("control unix \"/run/packetd-control/control.sock\"\n")),
        Ok("/run/packetd-control/control.sock".parse().unwrap())
    );
    let refused = |text: &str| control(&stanza(text)).unwrap_err().to_string();
    assert_eq!(refused(""), "missing control");
    assert_eq!(refused("control unix \"\"\n"), "control = \"unix\": expected unix \"/path\"");
}

#[test]
fn a_station_that_says_nothing_else_has_the_service_socket_where_the_library_looks() {
    let config = Config::parse(&KdlDocument::new()).unwrap();
    assert_eq!(config.socket, std::path::Path::new(rax25_wire::SOCKET_PATH));
}
