// SPDX-License-Identifier: ISC

use urf::packet::link::{Framing, Mode, Modulation};

use super::*;

#[test]
fn a_station_with_two_ports_is_numbered_in_order() {
    let modem = Address::Tcp("127.0.0.1:1234".parse().unwrap());
    let kdl = Station::new("N7LEM", &modem)
        .port("vhf", "2m")
        .port_with("uhf", "70cm", "t1 \"1s\"\nt2 \"300ms\"")
        .block("netrom {\n    quality 200\n}\n")
        .to_kdl(
            Path::new("/tmp/n7lem-control.sock"),
            Path::new("/tmp/n7lem.sock"),
            Path::new("/tmp/n7lem-descriptors.sock"),
        );
    assert_eq!(
        kdl,
        "node {\n    n2-restarts-on-progress #true\n}\n\ncontrol {\n    address unix \"/tmp/n7lem-control.sock\"\n}\n\nclients {\n    address unix \"/tmp/n7lem.sock\"\n    descriptors unix \"/tmp/n7lem-descriptors.sock\"\n}\n\nmodem \"tw\" {\n    address url \"http://127.0.0.1:1234\"\n}\n\nport \"vhf\" {\n    modem \"tw\"\n    channel \"2m\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n}\n\nport \"uhf\" {\n    modem \"tw\"\n    channel \"70cm\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n    t1 \"1s\"\n    t2 \"300ms\"\n}\nnetrom {\n    quality 200\n}\n"
    );
}

#[test]
fn a_port_given_a_mode_is_configured_with_its_modulation_framing_and_extra_lines() {
    let modem = Address::Unix(PathBuf::from("/tmp/timberwolf.sock"));
    let mode = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Fx25 };
    let station = Station::new("N7LEM", &modem).port_in("uhf", "70cm", mode, "t1 \"1s\"");
    assert_eq!(
        station.ports,
        [
            "port \"uhf\" {\n    modem \"tw\"\n    channel \"70cm\"\n    modulation \"G3RUH9600\"\n    framing \"FX25\"\n    t1 \"1s\"\n}\n"
        ]
    );
}

#[test]
fn a_station_names_the_three_sockets_it_is_given_in_their_own_blocks() {
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    let station = Station::new("N7LEM", &modem)
        .control_at(Path::new("/tmp/a-control.sock"))
        .client_at(Path::new("/tmp/a.sock"))
        .descriptors_at(Path::new("/tmp/a-descriptors.sock"));
    assert_eq!(station.descriptors.as_deref(), Some(Path::new("/tmp/a-descriptors.sock")));
    assert_eq!(station.control.as_deref(), Some(Path::new("/tmp/a-control.sock")));
    assert_eq!(station.client.as_deref(), Some(Path::new("/tmp/a.sock")));
    assert_eq!(
        station.to_kdl(
            Path::new("/tmp/a-control.sock"),
            Path::new("/tmp/a.sock"),
            Path::new("/tmp/a-descriptors.sock")
        ),
        "node {\n    n2-restarts-on-progress #true\n}\n\ncontrol {\n    address unix \"/tmp/a-control.sock\"\n}\n\nclients {\n    address unix \"/tmp/a.sock\"\n    descriptors unix \"/tmp/a-descriptors.sock\"\n}\n\nmodem \"tw\" {\n    address unix \"/tmp/ether.sock\"\n}\n\n"
    );
}

#[test]
fn a_station_counting_retries_as_the_sdl_does_has_no_node_block() {
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    let station = Station::new("N7LEM", &modem).counting_retries_as_the_sdl_does();
    assert_eq!(
        station.to_kdl(
            Path::new("/tmp/a-control.sock"),
            Path::new("/tmp/a.sock"),
            Path::new("/tmp/a-descriptors.sock")
        ),
        "control {\n    address unix \"/tmp/a-control.sock\"\n}\n\nclients {\n    address unix \"/tmp/a.sock\"\n    descriptors unix \"/tmp/a-descriptors.sock\"\n}\n\nmodem \"tw\" {\n    address unix \"/tmp/ether.sock\"\n}\n\n"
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
fn a_stationds_tnc_stanza_names_the_three_sockets() {
    let client = Address::Unix(PathBuf::from("/tmp/a.sock"));
    assert_eq!(
        tnc(Path::new("/tmp/a-control.sock"), &client, Path::new("/tmp/a-descriptors.sock")),
        "tnc {\n    control unix \"/tmp/a-control.sock\"\n    address unix \"/tmp/a.sock\"\n    descriptors unix \"/tmp/a-descriptors.sock\"\n}\n"
    );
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
fn a_station_s_identity_and_routes_are_its_packetctl_file() {
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    let station = Station::new("N7LEM", &modem)
        .port("vhf", "2m")
        .port("uhf", "70cm")
        .block("netrom {\n    quality 200\n}\n")
        .netrom_route(r#"route "VK2DOT" port="vhf" quality=200 inp3=#true"#)
        .netrom_alias("LEMNOD")
        .digipeat("vhf", "WIDE1-1");
    assert_eq!(
        station.to_packetctl(),
        "arngll {\n    address \"N7LEM\"\n}\n\nport \"vhf\" {\n    address \"N7LEM\"\n    digipeat \"WIDE1-1\"\n}\n\nport \"uhf\" {\n    address \"N7LEM\"\n}\n\nnetrom {\n    id \"N7LEM\"\n    alias \"LEMNOD\"\n    route \"VK2DOT\" port=\"vhf\" quality=200 inp3=#true\n}\n"
    );
}

#[test]
fn a_station_with_a_netrom_block_reserves_addresses_for_other_programs() {
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    let station = Station::new("N7LEM", &modem).reserve_netrom("N7LEM-2").reserve_netrom("N7LEM-5");
    assert_eq!(station.to_packetctl(), "arngll {\n    address \"N7LEM\"\n}\n");
    assert_eq!(
        station.block(&Netrom::every(5).kdl()).to_packetctl(),
        "arngll {\n    address \"N7LEM\"\n}\n\nnetrom {\n    id \"N7LEM\"\n}\n\nreserve {\n    address netrom \"N7LEM-2\"\n    address netrom \"N7LEM-5\"\n}\n"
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
        "arngll {\n    address \"VK2DOT\"\n}\n\nport \"vhf\" {\n    address \"VK2DOT\"\n}\n\nrose {\n    ax25 \"VK2DOT\"\n    address \"5050123456\"\n    route \"2043\" via=\"N7LEM\" port=\"vhf\"\n}\n"
    );
}

#[test]
fn a_flexnet_station_names_its_node_and_highest_ssid_to_packetctl() {
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    assert_eq!(
        Station::new("KZ2X", &modem).flexnet_node(9).to_packetctl(),
        "arngll {\n    address \"KZ2X\"\n}\n\nflexnet {\n    id \"KZ2X\"\n    highest_ssid 9\n}\n"
    );
}

#[test]
fn a_flexnet_station_names_its_neighbors_to_packetctl() {
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    let station = Station::new("KZ2X", &modem)
        .flexnet_node(9)
        .flexnet_neighbor(r#"neighbor "DB0FHN" port="vhf""#)
        .flexnet_neighbor(r#"neighbor "N7LEM-2" port="udp0" passive=#true"#);
    assert_eq!(
        station.to_packetctl(),
        "arngll {\n    address \"KZ2X\"\n}\n\nflexnet {\n    id \"KZ2X\"\n    highest_ssid 9\n    neighbor \"DB0FHN\" port=\"vhf\"\n    neighbor \"N7LEM-2\" port=\"udp0\" passive=#true\n}\n"
    );
}

#[test]
fn a_netrom_block_spells_its_intervals() {
    assert_eq!(
        Netrom::every(5).forgetting_after(30).kdl(),
        "netrom {\n    quality 200\n    broadcast-interval 5\n    ttl 7\n    min-quality 10\n    max-destinations 200\n    obsolescence-init 30\n    window-size 4\n}\n"
    );
}

#[test]
fn a_netrom_block_with_inp3_spells_its_timers() {
    assert_eq!(
        Netrom::every(3600).inp3(Inp3::FAST).kdl(),
        "netrom {\n    quality 200\n    broadcast-interval 3600\n    ttl 7\n    min-quality 10\n    max-destinations 200\n    obsolescence-init 6\n    window-size 4\n    inp3 {\n        max-hops 4\n        max-rtt 90\n        rtt-interval 2\n        rtt-timeout 2\n        rtt-retries 1\n        negative-delay 2\n        positive-delay 30\n    }\n}\n"
    );
}

#[test]
fn a_neighbors_limit_and_options_go_in_its_ports_block_and_the_rose_node_may_have_its_own_callsign()
{
    let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
    let station = Station::new("N7LEM", &modem)
        .port("vhf", "2m")
        .neighbor("vhf", "W2XYZ", 254, &["nointerrupts", "long-info-fields"])
        .rose("3100123456", "route \"2080\" via=\"W2XYZ\" port=\"vhf\"")
        .rose_node("N7LEM-4");
    assert_eq!(
        station.to_packetctl(),
        "arngll {\n    address \"N7LEM\"\n}\n\nport \"vhf\" {\n    address \"N7LEM\"\n    neighbor \"W2XYZ\" max-calls=254 {\n        options {\n            nointerrupts\n            long-info-fields\n        }\n    }\n}\n\nrose {\n    ax25 \"N7LEM-4\"\n    address \"3100123456\"\n    route \"2080\" via=\"W2XYZ\" port=\"vhf\"\n}\n"
    );
}
