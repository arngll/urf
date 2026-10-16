// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn a_station_with_two_ports_is_numbered_in_order() {
    let modem = Address::Tcp("127.0.0.1:1234".parse().unwrap());
    let kdl = Station::new("N7LEM", &modem)
        .port("vhf", "2m")
        .port_with("uhf", "70cm", "t1 1000\nt2 300")
        .block("netrom {\n    quality 200\n}\n")
        .to_kdl();
    assert_eq!(
        kdl,
        "sessions {\n    address tcp \"127.0.0.1\" 0\n}\n\nmodem \"tw\" {\n    address url \"http://127.0.0.1:1234\"\n}\n\nport \"vhf\" {\n    modem \"tw\"\n    channel \"2m\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n}\n\nport \"uhf\" {\n    modem \"tw\"\n    channel \"70cm\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n    t1 1000\n    t2 300\n}\nnetrom {\n    quality 200\n}\n"
    );
}

#[test]
fn a_station_serving_sessions_at_a_socket_says_so_in_its_sessions_block() {
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    let station = Station::new("N7LEM", &modem).sessions_at(Path::new("/tmp/a.sock"));
    assert_eq!(station.sessions.as_deref(), Some(Path::new("/tmp/a.sock")));
    assert_eq!(
        station.to_kdl(),
        "sessions {\n    address unix \"/tmp/a.sock\"\n}\n\nmodem \"tw\" {\n    address unix \"/tmp/ether.sock\"\n}\n\n"
    );
}

#[test]
fn an_address_is_spelled_for_a_config_a_client_and_a_listener() {
    let unix = Address::Unix(PathBuf::from("/tmp/s.sock"));
    assert_eq!(unix.kdl(), "unix \"/tmp/s.sock\"");
    assert_eq!(unix.url(), "unix:/tmp/s.sock");
    assert_eq!(unix.listen(), "/tmp/s.sock");
    let tcp = Address::Tcp("127.0.0.1:9100".parse().unwrap());
    assert_eq!(tcp.kdl(), "url \"http://127.0.0.1:9100\"");
    assert_eq!(tcp.url(), "http://127.0.0.1:9100");
    assert_eq!(tcp.listen(), "127.0.0.1:9100");
}

#[test]
fn a_station_says_its_callsign() {
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    assert_eq!(Station::new("N7LEM", &modem).callsign(), "N7LEM");
}

#[test]
#[should_panic(expected = "/nonexistent/packetd-bins holds no built packetd; run tools/interop.sh")]
fn binaries_that_are_not_built_are_refused() {
    let _ = Bins::at(PathBuf::from("/nonexistent/packetd-bins"));
}

#[test]
fn the_sessions_socket_is_read_from_the_sessions_block_alone() {
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    let at_socket = Station::new("N7LEM", &modem).sessions_at(Path::new("/tmp/a.sock"));
    assert_eq!(sessions_socket(&at_socket.to_kdl()), Some(PathBuf::from("/tmp/a.sock")));
    assert_eq!(sessions_socket(&Station::new("N7LEM", &modem).to_kdl()), None);
    assert_eq!(sessions_socket("node {\n}\n"), None);
}

#[test]
fn a_station_s_identity_and_routes_are_its_packetctl_file() {
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    let station = Station::new("N7LEM", &modem)
        .port("vhf", "2m")
        .port("uhf", "70cm")
        .block("netrom {\n    quality 200\n}\n")
        .netrom_route(r#"route "VK2DOT" port="vhf" quality=200 inp3=#true"#)
        .digipeat("vhf", "WIDE1-1");
    assert_eq!(
        station.to_packetctl(),
        "arngll \"N7LEM\"\n\nport \"vhf\" {\n    callsign \"N7LEM\"\n    digipeat \"WIDE1-1\"\n}\n\nport \"uhf\" {\n    callsign \"N7LEM\"\n}\n\nnetrom {\n    callsign \"N7LEM\"\n    route \"VK2DOT\" port=\"vhf\" quality=200 inp3=#true\n}\n"
    );
}

#[test]
fn a_rose_station_names_its_address_and_routes_to_packetctl() {
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    let station = Station::new("VK2DOT", &modem)
        .port("vhf", "2m")
        .rose("5050123456", r#"route "2043" via="N7LEM" port="vhf""#);
    assert_eq!(
        station.to_packetctl(),
        "arngll \"VK2DOT\"\n\nport \"vhf\" {\n    callsign \"VK2DOT\"\n}\n\nrose {\n    callsign \"VK2DOT\"\n    address \"5050123456\"\n    route \"2043\" via=\"N7LEM\" port=\"vhf\"\n}\n"
    );
}
