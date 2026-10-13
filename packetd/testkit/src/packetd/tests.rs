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
        "node {\n    callsign \"N7LEM\"\n    hamaddr \"N7LEM\"\n}\n\nsessions {\n    address tcp \"127.0.0.1\" 0\n}\n\nmodem \"tw\" {\n    address url \"http://127.0.0.1:1234\"\n}\n\nport \"vhf\" {\n    number 1\n    modem \"tw\"\n    channel \"2m\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n}\n\nport \"uhf\" {\n    number 2\n    modem \"tw\"\n    channel \"70cm\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n    t1 1000\n    t2 300\n}\nnetrom {\n    quality 200\n}\n"
    );
}

#[test]
fn a_station_serving_sessions_at_a_socket_says_so_in_its_sessions_block() {
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    let station = Station::new("N7LEM", &modem).sessions_at(Path::new("/tmp/a.sock"));
    assert_eq!(station.sessions.as_deref(), Some(Path::new("/tmp/a.sock")));
    assert_eq!(
        station.to_kdl(),
        "node {\n    callsign \"N7LEM\"\n    hamaddr \"N7LEM\"\n}\n\nsessions {\n    address unix \"/tmp/a.sock\"\n}\n\nmodem \"tw\" {\n    address unix \"/tmp/ether.sock\"\n}\n\n"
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
    assert_eq!(
        sessions_socket(&at_socket.to_kdl()),
        Some(PathBuf::from("/tmp/a.sock"))
    );
    assert_eq!(
        sessions_socket(&Station::new("N7LEM", &modem).to_kdl()),
        None
    );
    assert_eq!(sessions_socket("node {\n}\n"), None);
}
