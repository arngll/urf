// SPDX-License-Identifier: ISC

use super::*;

fn control_in(text: &str) -> Result<Option<SocketPath>, Error> {
    let stanza: KdlDocument = text.parse().unwrap();
    control(&stanza, &Config::parse(&stanza)?)
}

#[test]
fn the_control_socket_is_the_one_stationd_gives() {
    assert_eq!(
        control_in("control unix \"/run/packetd-control/control.sock\"\n"),
        Ok(Some("/run/packetd-control/control.sock".parse().unwrap()))
    );
    let refused = |text: &str| control_in(text).unwrap_err().to_string();
    assert_eq!(refused(""), "missing control");
    assert_eq!(refused("control unix \"\"\n"), "control = \"unix\": expected unix \"/path\"");
}

#[test]
fn lsockemud_has_no_control_socket_when_routing_updates_are_forbidden() {
    let control = "control unix \"/run/packetd-control/control.sock\"\n";
    assert_eq!(control_in(&format!("{control}allow_routing_updates #false\n")), Ok(None));
    assert_eq!(
        control_in(&format!("{control}allow_routing_updates #true\n")),
        Ok(Some("/run/packetd-control/control.sock".parse().unwrap()))
    );
}

#[test]
fn a_station_that_says_nothing_else_has_the_service_socket_where_the_library_looks() {
    let config = Config::parse(&KdlDocument::new()).unwrap();
    assert_eq!(config.socket, std::path::Path::new(rax25_wire::SOCKET_PATH));
}
