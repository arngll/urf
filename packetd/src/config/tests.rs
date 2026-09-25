// SPDX-License-Identifier: MIT

//! The config parser's worked examples: every stanza parsed from KDL text, and every refusal named.

use super::*;

#[test]
fn every_modulation_says_its_baud_rate_and_how_it_is_spelled() {
    for (modulation, baud, spelled) in [
        (Modulation::Afsk1200, 1200, "AFSK1200"),
        (Modulation::G3ruh9600, 9600, "G3RUH9600"),
        (Modulation::Qpsk, 9600, "QPSK"),
        (Modulation::Oqpsk, 9600, "OQPSK"),
    ] {
        assert_eq!(modulation.baud_rate().get(), baud, "{spelled}");
        assert_eq!(modulation.to_string(), spelled);
    }
}

#[test]
fn a_node_names_the_alias_it_is_known_by_and_has_none_unless_it_does() {
    let config = Config::parse(MINIMAL_CONFIG).expect("the minimal config parses");
    assert_eq!(
        config.node.alias,
        Alias::BLANK,
        "a node that names no alias advertises none"
    );

    let named = MINIMAL_CONFIG.replace(
        "    hamaddr \"VK3XX\"",
        "    hamaddr \"VK3XX\"\n    alias \"RELAY\"",
    );
    let config = Config::parse(&named).expect("an alias parses");
    assert_eq!(config.node.alias, Alias::new("RELAY").unwrap());
}

#[test]
fn an_alias_of_seven_characters_is_refused() {
    let named = MINIMAL_CONFIG.replace(
        "    hamaddr \"VK3XX\"",
        "    hamaddr \"VK3XX\"\n    alias \"TOOLONG\"",
    );
    let err = Config::parse(&named).expect_err("seven characters is too many");
    assert!(err.to_string().contains("alias"), "{err}");
}

const MINIMAL_CONFIG: &str = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;

const FULL_CONFIG: &str = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    callsign "VK3XX-1"
    modulation "AFSK1200"
    framing "HDLC"
    t1 3000
    t2 1000
    t3 30000
    n2 10
    max-frame-size 256
    window-size 7
    digipeat-aliases "RELAY" "WIDE1-1"
    netrom {
        quality 192
        normalize #true
    }
    arngll {
        ack-timeout 500
        retries 1
        beacon-interval 600
        protocol 90
        network-name "9AM-TALK"
        netid 4919
    }
}

port "uhf" {
    modem "tw"
    channel "70cm"
    callsign "VK3XX-2"
    hamaddr "VK3XX-2"
    modulation "G3RUH9600"
    framing "HDLC"
}

netrom {
    quality 200
    broadcast-interval 3600
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
    route "VK2RZA" port="vhf" quality=200
    route "VK3ABC" port="uhf" quality=150 inp3=#true
    inp3 {
        max-hops 3
        rtt-interval 30
    }
}

rose {
    address "2080931214"
    route "2080" via="VK2RZA" port="vhf"
    route "3020123456" mask=6 via="VK3ABC" port="uhf"
    t1 30
    idle 600
    window 4
}

"#;

// --- Modems ---

/// A station and two modems with `ports` written where they go.
fn on_modems(ports: &str) -> String {
    format!(
        r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    address tcp "127.0.0.1" 50052
}}
modem "tw" {{
    address url "http://127.0.0.1:50051"
}}
modem "udp" {{
    address url "http://[::1]:50061"
}}
{ports}
"#
    )
}

const VHF_ON_TW: &str = r#"
port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;

#[test]
fn a_port_is_on_a_channel_of_a_named_modem() {
    let cfg = Config::parse(&on_modems(&format!(
        "{VHF_ON_TW}
port \"axip\" {{
    modem \"udp\"
    channel \"vk2rza\"
    modulation \"AFSK1200\"
    framing \"HDLC\"
}}"
    )))
    .unwrap();
    assert_eq!(
        cfg.modems
            .values()
            .map(|m| (&*m.name, m.address.to_string()))
            .collect::<Vec<_>>(),
        [
            ("tw", "http://127.0.0.1:50051/".to_owned()),
            ("udp", "http://[::1]:50061/".to_owned()),
        ]
    );
    assert_eq!(
        cfg.ports
            .values()
            .map(|p| (&*p.name, &*p.modem, &*p.channel))
            .collect::<Vec<_>>(),
        [("axip", "udp", "vk2rza"), ("vhf", "tw", "2m")]
    );
}

#[test]
fn a_config_without_a_modem_is_refused() {
    let err = Config::parse(
        r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}
port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#,
    )
    .unwrap_err();
    assert_eq!(err.to_string(), "missing required node: modem");
}

#[test]
fn a_port_names_its_modem() {
    let err = Config::parse(&on_modems(
        r#"
port "vhf" {
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#,
    ))
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "missing required field 'modem' in node 'port \"vhf\"'"
    );
}

#[test]
fn a_port_on_a_modem_that_is_not_configured_is_refused() {
    let err = Config::parse(&on_modems(
        r#"
port "vhf" {
    modem "dw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
port "axip" {
    modem "udp"
    channel "vk2rza"
    modulation "AFSK1200"
    framing "HDLC"
}
"#,
    ))
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid value \"dw\" for 'modem' in node 'port \"vhf\"': no such modem; the modems are \"tw\", \"udp\""
    );
}

#[test]
fn a_modem_no_port_uses_is_refused() {
    let err = Config::parse(&on_modems(VHF_ON_TW)).unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid value \"udp\" for 'name' in node 'modem': no port is on it"
    );
}

#[test]
fn a_modem_named_twice_is_refused() {
    let err = Config::parse(&format!(
        r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    address tcp "127.0.0.1" 50052
}}
modem "tw" {{
    address url "http://127.0.0.1:50051"
}}
modem "tw" {{
    address url "http://127.0.0.1:50052"
}}
{VHF_ON_TW}
"#
    ))
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid value \"tw\" for 'name' in node 'modem': duplicate modem name"
    );
}

#[test]
fn a_modem_address_is_a_uri() {
    let err = Config::parse(&format!(
        r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    address tcp "127.0.0.1" 50052
}}
modem "tw" {{
    address url "127.0.0.1 50051"
}}
{VHF_ON_TW}
"#
    ))
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid value \"127.0.0.1 50051\" for 'address url' in node 'modem \"tw\"': invalid uri character"
    );
}

#[test]
fn the_mqtt_stanza_names_the_broker_and_its_credentials() {
    let config = Config::parse(&format!(
        r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    address tcp "127.0.0.1" 50052
}}
modem "tw" {{
    address url "http://127.0.0.1:50051"
}}
{VHF_ON_TW}
mqtt {{
    address tcp "mqtt.example.net" 1883
    user "u"
    password "p"
}}
"#
    ))
    .unwrap();
    assert_eq!(
        config.mqtt,
        Some(MqttConfig {
            host: "mqtt.example.net".into(),
            port: 1883,
            user: "u".into(),
            password: "p".into(),
        })
    );
}

#[test]
fn a_broker_is_reached_over_tcp() {
    let err = Config::parse(&format!(
        r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    address tcp "127.0.0.1" 50052
}}
modem "tw" {{
    address url "http://127.0.0.1:50051"
}}
{VHF_ON_TW}
mqtt {{
    address unix "/run/mqtt.sock"
}}
"#
    ))
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid value \"unix\" for 'address' in node 'mqtt': a broker is reached over tcp"
    );
}

#[test]
fn an_address_names_its_kind() {
    let config = |sessions: &str, modem: &str| {
        format!(
            r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    {sessions}
}}
modem "tw" {{
    {modem}
}}
{VHF_ON_TW}
"#
        )
    };
    let tcp = "address tcp \"127.0.0.1\" 50052";
    let url = "address url \"http://127.0.0.1:50051\"";

    let cfg = Config::parse(&config("address tcp \"::1\" 60052", url)).unwrap();
    assert_eq!(
        cfg.sessions,
        ukza::listen::Listen::Tcp("[::1]:60052".parse().unwrap())
    );
    assert_eq!(
        cfg.modems["tw"].address,
        ModemAddress::Tcp("http://127.0.0.1:50051".parse().unwrap())
    );
    let cfg = Config::parse(&config(
        "address unix \"/run/ukza/sessions.sock\"",
        "address unix \"/run/timberwolf/modem.sock\"",
    ))
    .unwrap();
    assert_eq!(
        cfg.sessions,
        ukza::listen::Listen::Unix("/run/ukza/sessions.sock".into())
    );
    assert_eq!(
        cfg.modems["tw"].address,
        ModemAddress::Unix("/run/timberwolf/modem.sock".into())
    );

    let error = |sessions: &str, modem: &str| {
        Config::parse(&config(sessions, modem))
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        error("", url),
        "missing required field 'address' in node 'sessions'"
    );
    assert_eq!(
        error("tcp \"127.0.0.1\" 50052", url),
        "missing required field 'address' in node 'sessions'"
    );
    assert_eq!(
        error(tcp, ""),
        "missing required field 'address' in node 'modem \"tw\"'"
    );
    assert_eq!(
        error("address tpc \"::1\" 60052", url),
        "invalid value \"tpc\" for 'address' in node 'sessions': expected tcp or unix"
    );
    assert_eq!(
        error(tcp, "address \"unix:/run/timberwolf/modem.sock\""),
        "invalid value \"unix:/run/timberwolf/modem.sock\" for 'address' in node 'modem \"tw\"': expected unix or url"
    );
    assert_eq!(
        error(tcp, "address url \"127.0.0.1:50051\""),
        "invalid value \"127.0.0.1:50051\" for 'address url' in node 'modem \"tw\"': expected http://host:port or https://host:port"
    );
    assert_eq!(
        error("address tcp \"engine\" 60052", url),
        "invalid value \"engine\" for 'address tcp' in node 'sessions': expected an IP address"
    );
    assert_eq!(
        error(
            "address tcp \"127.0.0.1\" 50052\n    address unix \"/run/ukza/sessions.sock\"",
            url
        ),
        "invalid value \"unix\" for 'address' in node 'sessions': the session interface is served in one place"
    );
}

#[test]
fn one_port_per_channel_of_a_modem() {
    let err = Config::parse(&on_modems(&format!(
        "{VHF_ON_TW}
port \"axip\" {{
    modem \"udp\"
    channel \"vk2rza\"
    modulation \"AFSK1200\"
    framing \"HDLC\"
}}
port \"vhf-il2p\" {{
    modem \"tw\"
    channel \"2m\"
    modulation \"AFSK1200\"
    framing \"IL2P\"
}}"
    )))
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid value \"2m\" for 'channel' in node 'port \"vhf-il2p\"': already port \"vhf\" on modem \"tw\""
    );
}

// --- Minimal config ---

#[test]
fn parse_minimal_config() {
    let cfg = Config::parse(MINIMAL_CONFIG).unwrap();

    assert_eq!(cfg.node.callsign, Callsign::try_from("VK3XX").unwrap());
    assert_eq!(
        cfg.node.hamaddr,
        HamAddr::try_from_callsign("VK3XX").unwrap()
    );
    let vhf = cfg.ports.get("vhf").unwrap();
    assert_eq!(vhf.netrom, PortNetrom::default());

    assert_eq!(cfg.ports.len(), 1);
    let vhf = &cfg.ports["vhf"];
    assert_eq!(vhf.name, "vhf");
    assert_eq!(vhf.channel, "2m");
    assert_eq!(vhf.callsign, None);
    assert_eq!(defaults(vhf), (Modulation::Afsk1200, Framing::Hdlc));
    assert_eq!(vhf.ax25, Ax25Params::default());
    assert!(vhf.digipeat_aliases.is_empty());

    assert!(cfg.netrom.is_none());
}

// --- Full config ---

#[test]
fn a_rose_route_mask_past_the_ten_digits_of_an_address_is_refused() {
    let with = |mask: &str| {
        format!(
            "{MINIMAL_CONFIG}rose {{\n    address \"2080931214\"\n    route \"2080000000\" mask={mask} via=\"VK2RZA\" port=\"vhf\"\n}}\n"
        )
    };
    let routes = |cfg: Config| {
        cfg.rose
            .unwrap()
            .routes
            .into_iter()
            .map(|r| r.mask)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        routes(Config::parse(&with("10")).unwrap()),
        vec![Mask::new(10).unwrap()]
    );
    assert_eq!(
        routes(Config::parse(&with("0")).unwrap()),
        vec![Mask::new(0).unwrap()],
        "a route on no digits takes everything"
    );
    assert_eq!(
        Config::parse(&with("11")).unwrap_err().to_string(),
        "invalid value \"11\" for 'mask' in node 'rose route': 0 to 10 digits",
        "not clamped to ten"
    );
}

#[test]
fn the_rose_channel_limit_is_one_to_the_lci_fields_top() {
    let with = |limit: &str| {
        format!("{MINIMAL_CONFIG}rose {{\n    address \"2080931214\"\n    max-calls {limit}\n}}\n")
    };
    assert_eq!(
        Config::parse(&with("0")).unwrap_err().to_string(),
        "value 0 for 'max-calls' in node 'rose' out of range (1..=4095)"
    );
    assert_eq!(
        Config::parse(&with("4096")).unwrap_err().to_string(),
        "value 4096 for 'max-calls' in node 'rose' out of range (1..=4095)"
    );
    assert!(Config::parse(&with("50")).is_ok());
    assert!(Config::parse(&with("4095")).is_ok());
}

#[test]
fn parse_full_config() {
    let cfg = Config::parse(FULL_CONFIG).unwrap();

    // Node identity.
    assert_eq!(cfg.node.callsign, Callsign::try_from("VK3XX").unwrap());
    assert_eq!(
        cfg.node.hamaddr,
        HamAddr::try_from_callsign("VK3XX").unwrap()
    );

    // Ports.
    assert_eq!(cfg.ports.len(), 2);

    let vhf = &cfg.ports["vhf"];
    assert_eq!(vhf.name, "vhf");
    assert_eq!(vhf.channel, "2m");
    assert_eq!(
        vhf.callsign,
        Some(station::Id::try_from("VK3XX-1").unwrap())
    );
    assert_eq!(defaults(vhf), (Modulation::Afsk1200, Framing::Hdlc));
    assert_eq!(vhf.ax25.link.t1, Duration::from_millis(3000));
    assert_eq!(vhf.ax25.link.t2, Duration::from_millis(1000));
    assert_eq!(vhf.ax25.link.t3, Duration::from_millis(30000));
    assert_eq!(vhf.ax25.link.n2.get(), 10);
    assert_eq!(vhf.ax25.link.max_info_len.get(), 256);
    assert_eq!(vhf.ax25.link.window_size.get(), 7);
    assert_eq!(
        vhf.digipeat_aliases,
        vec![
            station::Id::try_from("RELAY").unwrap(),
            station::Id::try_from("WIDE1-1").unwrap(),
        ]
    );

    let uhf = &cfg.ports["uhf"];
    assert_eq!(uhf.name, "uhf");
    assert_eq!(uhf.channel, "70cm");
    assert_eq!(
        uhf.callsign,
        Some(station::Id::try_from("VK3XX-2").unwrap())
    );
    assert_eq!(defaults(uhf), (Modulation::G3ruh9600, Framing::Hdlc));
    // UHF port uses defaults for AX.25 params.
    assert_eq!(uhf.ax25, Ax25Params::default());
    assert!(uhf.digipeat_aliases.is_empty());

    // NET/ROM.
    let netrom = cfg.netrom.as_ref().unwrap();
    assert_eq!(netrom.callsign, None, "the node's own, unless said");
    assert_eq!(netrom.quality, Quality::new(200).unwrap());
    assert_eq!(netrom.broadcast_interval, Duration::from_secs(3600));
    assert_eq!(netrom.ttl, 7);
    assert_eq!(netrom.min_quality, 10);
    assert_eq!(netrom.max_destinations.get(), 200);
    assert_eq!(netrom.obsolescence_init, 6);
    assert_eq!(netrom.window, Window::new(4).unwrap());
    assert_eq!(netrom.paclen.get(), 236);
    assert_eq!(netrom.n2, 5);
    assert_eq!(netrom.ack_delay, Duration::from_millis(1000));
    assert_eq!(
        netrom.routes,
        vec![
            StaticRoute {
                neighbor: station::Id::try_from("VK2RZA").unwrap(),
                port: port::num(1),
                quality: Quality::new(200).unwrap(),
                inp3: false,
            },
            StaticRoute {
                neighbor: station::Id::try_from("VK3ABC").unwrap(),
                port: port::num(2),
                quality: Quality::new(150).unwrap(),
                inp3: true,
            },
        ]
    );
    assert_eq!(
        netrom.inp3,
        Some(Inp3Config {
            max_hops: 3,
            rtt_interval: Duration::from_secs(30),
            ..Inp3Config::default()
        })
    );
    assert_eq!(
        vhf.netrom,
        PortNetrom {
            enabled: true,
            quality: Quality::new(192),
            normalize: true,
        }
    );
    assert_eq!(uhf.netrom, PortNetrom::default());
    assert_eq!(
        vhf.arngll,
        PortArngll {
            retry: protocol::arngll::retry::Policy {
                ack_timeout: Duration::from_millis(500),
                retries: 1,
            },
            beacon_interval: Some(Duration::from_secs(600)),
            protocol: 90,
            network_name: Some("9AM-TALK".into()),
            netid: Some(0x1337),
            security: None,
        }
    );
    assert_eq!(uhf.arngll, PortArngll::default());
    assert_eq!(vhf.hamaddr, None);
    assert_eq!(
        uhf.hamaddr,
        Some(HamAddr::try_from_callsign("VK3XX-2").unwrap())
    );

    // ROSE.
    let rose = cfg.rose.as_ref().unwrap();
    assert_eq!(rose.address, RoseAddress::parse_str("2080931214").unwrap());
    assert_eq!(defaults(vhf), (Modulation::Afsk1200, Framing::Hdlc));
    assert_eq!(vhf.ax25.link.t1, Duration::from_millis(3000));
    assert_eq!(vhf.ax25.link.t2, Duration::from_millis(1000));
    assert_eq!(vhf.ax25.link.t3, Duration::from_millis(30000));
    assert_eq!(vhf.ax25.link.n2.get(), 10);
    assert_eq!(vhf.ax25.link.max_info_len.get(), 256);
    assert_eq!(vhf.ax25.link.window_size.get(), 7);
    assert_eq!(
        vhf.digipeat_aliases,
        vec![
            station::Id::try_from("RELAY").unwrap(),
            station::Id::try_from("WIDE1-1").unwrap(),
        ]
    );

    let uhf = &cfg.ports["uhf"];
    assert_eq!(uhf.name, "uhf");
    assert_eq!(uhf.channel, "70cm");
    assert_eq!(
        uhf.callsign,
        Some(station::Id::try_from("VK3XX-2").unwrap())
    );
    assert_eq!(defaults(uhf), (Modulation::G3ruh9600, Framing::Hdlc));
    // UHF port uses defaults for AX.25 params.
    assert_eq!(uhf.ax25, Ax25Params::default());
    assert!(uhf.digipeat_aliases.is_empty());

    // NET/ROM.
    let netrom = cfg.netrom.as_ref().unwrap();
    assert_eq!(netrom.callsign, None, "the node's own, unless said");
    assert_eq!(netrom.quality, Quality::new(200).unwrap());
    assert_eq!(netrom.broadcast_interval, Duration::from_secs(3600));
    assert_eq!(netrom.ttl, 7);
    assert_eq!(netrom.min_quality, 10);
    assert_eq!(netrom.max_destinations.get(), 200);
    assert_eq!(netrom.obsolescence_init, 6);
    assert_eq!(netrom.window, Window::new(4).unwrap());
    assert_eq!(netrom.paclen.get(), 236);
    assert_eq!(netrom.n2, 5);
    assert_eq!(netrom.ack_delay, Duration::from_millis(1000));
    assert_eq!(
        netrom.routes,
        vec![
            StaticRoute {
                neighbor: station::Id::try_from("VK2RZA").unwrap(),
                port: port::num(1),
                quality: Quality::new(200).unwrap(),
                inp3: false,
            },
            StaticRoute {
                neighbor: station::Id::try_from("VK3ABC").unwrap(),
                port: port::num(2),
                quality: Quality::new(150).unwrap(),
                inp3: true,
            },
        ]
    );
    assert_eq!(
        netrom.inp3,
        Some(Inp3Config {
            max_hops: 3,
            rtt_interval: Duration::from_secs(30),
            ..Inp3Config::default()
        })
    );
    assert_eq!(
        vhf.netrom,
        PortNetrom {
            enabled: true,
            quality: Quality::new(192),
            normalize: true,
        }
    );
    assert_eq!(uhf.netrom, PortNetrom::default());
    assert_eq!(
        vhf.arngll,
        PortArngll {
            retry: protocol::arngll::retry::Policy {
                ack_timeout: Duration::from_millis(500),
                retries: 1,
            },
            beacon_interval: Some(Duration::from_secs(600)),
            protocol: 90,
            network_name: Some("9AM-TALK".into()),
            netid: Some(0x1337),
            security: None,
        }
    );
    assert_eq!(uhf.arngll, PortArngll::default());
    assert_eq!(vhf.hamaddr, None);
    assert_eq!(
        uhf.hamaddr,
        Some(HamAddr::try_from_callsign("VK3XX-2").unwrap())
    );

    // ROSE.
    let rose = cfg.rose.as_ref().unwrap();
    assert_eq!(rose.address, RoseAddress::parse_str("2080931214").unwrap());
    assert_eq!(
        rose.routes,
        vec![
            RoseRoute {
                prefix: RoseAddress::parse_str("2080000000").unwrap(),
                mask: Mask::new(4).unwrap(),
                neighbor: station::Id::try_from("VK2RZA").unwrap(),
                port: port::num(1),
            },
            RoseRoute {
                prefix: RoseAddress::parse_str("3020123456").unwrap(),
                mask: Mask::new(6).unwrap(),
                neighbor: station::Id::try_from("VK3ABC").unwrap(),
                port: port::num(2),
            },
        ]
    );
    assert_eq!(
        rose.params,
        protocol::rose::state::Params {
            t1: Duration::from_secs(30),
            idle: Some(Duration::from_secs(600)),
            window: protocol::rose::state::Window::new(4).unwrap(),
            ..protocol::rose::state::Params::default()
        }
    );
}

// --- Error: missing node callsign ---

#[test]
fn error_missing_node_callsign() {
    let input = r#"
node {
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;
    let err = Config::parse(input).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("callsign"),
        "error should mention callsign: {msg}"
    );
}

// --- Error: unknown modulation ---

#[test]
fn error_unknown_modulation() {
    let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "FOOBAR"
    framing "HDLC"
}
"#;
    let err = Config::parse(input).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("FOOBAR") && msg.contains("modulation"),
        "error should mention the bad value: {msg}"
    );
}

// --- Error: invalid callsign ---

#[test]
fn error_invalid_callsign() {
    let input = r#"
node {
    callsign "toolongcallsign"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;
    let err = Config::parse(input).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("callsign"),
        "error should mention callsign: {msg}"
    );
}

// --- Default AX.25 params ---

#[test]
fn ax25_params_default_values() {
    let params = Ax25Params::default();
    assert_eq!(params.link.t1, Duration::from_millis(3000));
    assert_eq!(params.link.t2, Duration::from_millis(1000));
    assert_eq!(params.link.t3, Duration::from_secs(30));
    assert_eq!(params.link.n2.get(), 10);
    assert_eq!(params.link.max_info_len.get(), 256);
    assert_eq!(params.link.window_size.get(), 7);
}

// --- Modulation FromStr ---

#[test]
fn modulation_from_str_valid() {
    assert_eq!("AFSK1200".parse::<Modulation>(), Ok(Modulation::Afsk1200));
    assert_eq!("G3RUH9600".parse::<Modulation>(), Ok(Modulation::G3ruh9600));
    assert_eq!("QPSK".parse::<Modulation>(), Ok(Modulation::Qpsk));
    assert_eq!("OQPSK".parse::<Modulation>(), Ok(Modulation::Oqpsk));
}

#[test]
fn modulation_from_str_invalid() {
    assert!("UNKNOWN".parse::<Modulation>().is_err());
}

// --- Framing FromStr ---

#[test]
fn framing_from_str_valid() {
    assert_eq!("HDLC".parse::<Framing>(), Ok(Framing::Hdlc));
    assert_eq!("FX25".parse::<Framing>(), Ok(Framing::Fx25));
    assert_eq!("IL2P".parse::<Framing>(), Ok(Framing::Il2p));
    assert_eq!("IEEE802154".parse::<Framing>(), Ok(Framing::Ieee802154));
}

#[test]
fn framing_from_str_invalid() {
    assert!("UNKNOWN".parse::<Framing>().is_err());
}

#[test]
fn a_framing_reads_its_dotted_spelling_too_and_writes_the_plain_one() {
    assert_eq!("FX.25".parse::<Framing>(), Ok(Framing::Fx25));
    assert_eq!("IEEE802.15.4".parse::<Framing>(), Ok(Framing::Ieee802154));
    assert_eq!(Framing::Fx25.to_string(), "FX25");
    assert_eq!(Framing::Ieee802154.to_string(), "IEEE802154");
    assert_eq!(Framing::Hdlc.to_string(), "HDLC");
    assert_eq!(Modulation::G3ruh9600.to_string(), "G3RUH9600");
    assert!(
        "fx25".parse::<Framing>().is_err(),
        "spelled as the modem names it"
    );
}

// --- Error: missing node block entirely ---

#[test]
fn error_missing_node_block() {
    let input = r#"
modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;
    let err = Config::parse(input).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("node"), "error should mention node: {msg}");
}

// --- Error: duplicate port names ---

#[test]
fn a_port_is_numbered_by_where_it_stands() {
    let config = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "uhf" {
    modem "tw"
    channel "70cm"
    modulation "G3RUH9600"
    framing "HDLC"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;
    let cfg = Config::parse(config).unwrap();
    assert_eq!(cfg.ports["uhf"].number, port::num(1), "written first");
    assert_eq!(cfg.ports["vhf"].number, port::num(2), "written second");
}

#[test]
fn ports_are_numbered_in_the_order_they_are_written() {
    let config = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

port "uhf" {
    modem "tw"
    channel "70cm"
    modulation "G3RUH9600"
    framing "HDLC"
}
"#;
    let cfg = Config::parse(config).unwrap();
    assert_eq!(
        cfg.ports["vhf"].number,
        port::num(1),
        "the first written is port 1"
    );
    assert_eq!(
        cfg.ports["uhf"].number,
        port::num(2),
        "the second is port 2"
    );
}

#[test]
fn error_duplicate_port_name() {
    let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

port "vhf" {
    modem "tw"
    channel "70cm"
    modulation "G3RUH9600"
    framing "HDLC"
}
"#;
    let err = Config::parse(input).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("duplicate") && msg.contains("vhf"),
        "error should mention duplicate port name: {msg}"
    );
}

// --- Multi-modulation/framing ---

#[test]
fn a_port_transmits_with_one_framing_and_a_second_is_refused() {
    let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC" "FX25" "IL2P"
}
"#;
    assert_eq!(
        Config::parse(input).unwrap_err().to_string(),
        "invalid value \"framing \"HDLC\" \"FX25\" \"IL2P\"\" for 'framing' in node 'port \"vhf\"': one value: a port transmits one way, and hears every way its modem does"
    );
}

#[test]
fn a_port_transmits_with_one_modulation_and_a_second_is_refused() {
    let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200" "G3RUH9600"
    framing "HDLC"
}
"#;
    assert!(
        Config::parse(input)
            .unwrap_err()
            .to_string()
            .contains("'modulation' in node 'port \"vhf\"': one value"),
    );
}

// --- AX.25 param validation ---

/// Build a minimal config with a single port and custom AX.25 overrides.
/// A radio port's default modulation and framing.
fn defaults(port: &PortConfig) -> (Modulation, Framing) {
    let Medium::Radio {
        modulation,
        framing,
    } = port.medium
    else {
        panic!("{} is not a radio port", port.name);
    };
    (modulation, framing)
}

fn config_with_ax25(overrides: &str) -> String {
    format!(
        r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    address tcp "127.0.0.1" 50052
}}

modem "tw" {{
    address url "http://127.0.0.1:50051"
}}

port "vhf" {{
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
    {overrides}
}}
"#
    )
}

#[test]
fn error_window_size_zero() {
    let err = Config::parse(&config_with_ax25("window-size 0")).unwrap_err();
    assert_eq!(
        err.to_string(),
        "value 0 for 'window-size' in node 'port \"vhf\"' out of range (1..=7)"
    );
}

#[test]
fn error_window_size_exceeds_mod8() {
    let err = Config::parse(&config_with_ax25("window-size 8")).unwrap_err();
    assert_eq!(
        err.to_string(),
        "value 8 for 'window-size' in node 'port \"vhf\"' out of range (1..=7)"
    );
}

#[test]
fn error_n2_zero() {
    let err = Config::parse(&config_with_ax25("n2 0")).unwrap_err();
    assert_eq!(
        err.to_string(),
        "value 0 for 'n2' in node 'port \"vhf\"' out of range (1..=255)"
    );
}

#[test]
fn the_netrom_node_may_answer_on_a_callsign_of_its_own() {
    // A far end decides what an arriving link is for by the
    // callsign that sent it, so a node that is also to be reached
    // as a plain station keeps the two apart.  The callsign must
    // be one a port answers on, here the second port's own.
    let input = r#"
node {
    callsign "N7LEM"
    hamaddr "N7LEM"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

port "uhf" {
    callsign "N7LEM-7"
    modem "tw"
    channel "70cm"
    modulation "AFSK1200"
    framing "HDLC"
}

netrom {
    callsign "N7LEM-7"
    quality 200
    broadcast-interval 3600
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
}
"#;
    let cfg = Config::parse(input).unwrap();
    assert_eq!(
        cfg.netrom.as_ref().unwrap().callsign,
        Some(station::Id::try_from("N7LEM-7").unwrap())
    );
}

#[test]
fn a_netrom_callsign_no_port_answers_on_is_refused() {
    // Advertised to the network and unreachable is worse than
    // refused at start.
    let input = r#"
node {
    callsign "N7LEM"
    hamaddr "N7LEM"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

netrom {
    callsign "VK2DOT-3"
    quality 200
    broadcast-interval 3600
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
}
"#;
    let err = Config::parse(input).expect_err("no port answers on VK2DOT-3");
    let said = err.to_string();
    assert!(said.contains("VK2DOT-3"), "{said}");
    assert!(said.contains("no port answers on it"), "{said}");
    assert!(
        said.contains("N7LEM"),
        "it says what they do answer on: {said}"
    );
}

#[test]
fn error_max_frame_size_zero() {
    let err = Config::parse(&config_with_ax25("max-frame-size 0")).unwrap_err();
    assert_eq!(
        err.to_string(),
        "value 0 for 'max-frame-size' in node 'port \"vhf\"' out of range (1..=65535)"
    );
}

#[test]
fn error_t1_zero() {
    let err = Config::parse(&config_with_ax25("t1 0")).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("t1"), "error should mention field: {msg}");
}

#[test]
fn error_t2_not_less_than_t1() {
    // t2 must be strictly less than t1.
    let err = Config::parse(&config_with_ax25("t1 1000\nt2 1000")).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("t2"), "error should mention t2: {msg}");
}

#[test]
fn valid_ax25_boundary_values() {
    // window-size=1, n2=1, max-frame-size=1, t1=1, t2 < t1 (defaults)
    let cfg = Config::parse(&config_with_ax25("window-size 1\nn2 1\nmax-frame-size 1")).unwrap();
    assert_eq!(cfg.ports["vhf"].ax25.link.window_size.get(), 1);
    assert_eq!(cfg.ports["vhf"].ax25.link.n2.get(), 1);
    assert_eq!(cfg.ports["vhf"].ax25.link.max_info_len.get(), 1);
}

#[test]
fn valid_ax25_max_window() {
    // window-size=7 is the Mod8 maximum.
    let cfg = Config::parse(&config_with_ax25("window-size 7")).unwrap();
    assert_eq!(cfg.ports["vhf"].ax25.link.window_size.get(), 7);
}

#[test]
fn a_kill_timer_is_seconds_and_off_is_none() {
    let cfg = Config::parse(&config_with_ax25("")).unwrap();
    assert_eq!(
        cfg.ports["vhf"].ax25.kill_timeout,
        Some(Duration::from_secs(600))
    );
    let cfg = Config::parse(&config_with_ax25("kill-timeout 90")).unwrap();
    assert_eq!(
        cfg.ports["vhf"].ax25.kill_timeout,
        Some(Duration::from_secs(90))
    );
    for off in ["kill-timeout 0", "kill-timeout", "kill-timeout #null"] {
        let cfg = Config::parse(&config_with_ax25(off)).unwrap();
        assert_eq!(cfg.ports["vhf"].ax25.kill_timeout, None, "{off}");
    }
}

#[test]
fn a_kill_timer_that_is_not_seconds_is_refused() {
    let refused = |bad: &str| {
        Config::parse(&config_with_ax25(bad))
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        refused("kill-timeout \"soon\""),
        "invalid value \"soon\" for 'kill-timeout' in node 'port \"vhf\"': failed to parse input in the \"friendly\" duration format: expected duration to start with a unit value (a decimal integer) after an optional sign, but no integer was found"
    );
    for bad in ["kill-timeout #true", "kill-timeout 1.5"] {
        assert_eq!(
            refused(bad),
            "field 'kill-timeout' in node 'port \"vhf\"' must be an integer, or a duration with units such as \"10m\"",
            "{bad}"
        );
    }
    let cfg = Config::parse(&config_with_ax25("kill-timeout 65536")).unwrap();
    assert_eq!(
        cfg.ports["vhf"].ax25.kill_timeout,
        Some(Duration::from_secs(65536)),
        "a kill timer is no longer bounded to a u16 of seconds"
    );
}
#[test]
fn a_port_says_whether_it_is_a_dama_slave() {
    let cfg = Config::parse(&config_with_ax25("dama-slave #true")).unwrap();
    assert!(cfg.ports["vhf"].ax25.dama_slave);
    let cfg = Config::parse(&config_with_ax25("")).unwrap();
    assert!(
        !cfg.ports["vhf"].ax25.dama_slave,
        "a channel with no master"
    );
}

#[test]
fn a_port_says_how_long_its_medium_may_hold_a_copy_of_a_frame() {
    let cfg = Config::parse(&config_with_ax25("frame-lifetime 250")).unwrap();
    assert_eq!(
        cfg.ports["vhf"].ax25.frame_lifetime,
        Some(Duration::from_millis(250))
    );
    let cfg = Config::parse(&config_with_ax25("")).unwrap();
    assert_eq!(
        cfg.ports["vhf"].ax25.frame_lifetime, None,
        "a radio does not hold copies"
    );
    let err = Config::parse(&config_with_ax25("frame-lifetime 0")).unwrap_err();
    assert!(err.to_string().contains("frame-lifetime"), "{err}");
}

fn port_with(body: &str) -> String {
    format!(
        r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    address tcp "127.0.0.1" 50052
}}

modem "udp" {{
    address url "http://127.0.0.1:50051"
}}

port "axip" {{
    modem "udp"
    channel "vk2rza"
    {body}
}}
"#
    )
}

#[test]
fn a_port_on_a_wire_has_a_rate_and_nothing_modulated() {
    let cfg = Config::parse(&port_with("rate 64000")).unwrap();
    assert_eq!(
        cfg.ports["axip"].medium,
        Medium::Wire {
            rate: NonZeroU32::new(64000).unwrap()
        }
    );
    let err = Config::parse(&port_with("rate 0")).unwrap_err();
    assert!(err.to_string().contains("rate"), "{err}");
}

#[test]
fn a_port_is_a_radio_or_a_wire_and_says_which() {
    let both = port_with("rate 64000\n    modulation \"AFSK1200\"\n    framing \"HDLC\"");
    let err = Config::parse(&both).unwrap_err();
    assert!(err.to_string().contains("rate"), "{err}");
    let neither = Config::parse(&port_with("")).unwrap_err();
    assert!(neither.to_string().contains("modulation"), "{neither}");
}

#[test]
fn a_ports_arngll_security_names_its_keys_counter_and_mic() {
    let input = port_with(
        r#"modulation "AFSK1200"
    framing "HDLC"
    arngll {
        security {
            mic 12
            counter-file "/var/lib/ukza/axip.counter"
            key peer="N7LEM" "000102030405060708090a0b0c0d0e0f"
            key index=1 "ffeeddccbbaa99887766554433221100"
            send-index 1
        }
    }"#,
    );
    let cfg = Config::parse(&input).unwrap();
    let key = |octets: [u8; 16]| protocol::arngll::security::Key::new(octets);
    assert_eq!(
        cfg.ports["axip"].arngll.security,
        Some(ArngllSecurity {
            mic: protocol::arngll::MicLen::Octets12,
            counter_file: "/var/lib/ukza/axip.counter".into(),
            pair_keys: [(
                HamAddr::try_from_callsign("N7LEM").unwrap(),
                key([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]),
            )]
            .into(),
            index_keys: [(
                1,
                key([
                    0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33,
                    0x22, 0x11, 0x00,
                ]),
            )]
            .into(),
            send_key: Some((
                1,
                key([
                    0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33,
                    0x22, 0x11, 0x00,
                ]),
            )),
        })
    );
}

#[test]
fn arngll_security_without_a_counter_file_or_with_a_bad_key_is_refused() {
    let with = |body: &str| {
        Config::parse(&port_with(&format!(
            "modulation \"AFSK1200\"\n    framing \"HDLC\"\n    arngll {{ security {{ {body} }} }}"
        )))
    };
    let missing = with(r#"key index=1 "000102030405060708090a0b0c0d0e0f""#).unwrap_err();
    assert!(missing.to_string().contains("counter-file"), "{missing}");
    let short = with(r#"counter-file "c"; key index=1 "0001""#).unwrap_err();
    assert!(
        short.to_string().contains("32 hexadecimal digits"),
        "{short}"
    );
    let unnamed = with(r#"counter-file "c"; send-index 3"#).unwrap_err();
    assert!(unnamed.to_string().contains("send-index"), "{unnamed}");
}

// --- Telemetry config ---

#[test]
fn telemetry_defaults_off() {
    let cfg = Config::parse(MINIMAL_CONFIG).unwrap();
    assert!(!cfg.node.telemetry);
}

#[test]
fn telemetry_enabled() {
    let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
    telemetry #true
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;
    let cfg = Config::parse(input).unwrap();
    assert!(cfg.node.telemetry);
}

// --- max-links config ---

#[test]
fn max_links_defaults_to_1024() {
    let cfg = Config::parse(MINIMAL_CONFIG).unwrap();
    assert_eq!(cfg.node.max_links, 1024);
}

#[test]
fn max_links_explicit() {
    let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
    max-links 256
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;
    let cfg = Config::parse(input).unwrap();
    assert_eq!(cfg.node.max_links, 256);
}

// --- Peer overrides ---

#[test]
fn peers_default_empty() {
    let cfg = Config::parse(MINIMAL_CONFIG).unwrap();
    assert!(cfg.peers.is_empty());
}

#[test]
fn peers_parsed() {
    let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

peers {
    N7LEM "v20"
    NJ7P "v20+"
    "VK2DOT-3" "v22"
}
"#;
    let cfg = Config::parse(input).unwrap();
    use protocol::ax25::Version;
    assert_eq!(
        cfg.peers[&station::Id::try_from("N7LEM").unwrap()],
        Version::V20
    );
    assert_eq!(
        cfg.peers[&station::Id::try_from("NJ7P").unwrap()],
        Version::V20Plus
    );
    // The quoted form the doc shows, which a callsign with an SSID
    // wants: the name is what is inside the quotes.
    assert_eq!(
        cfg.peers[&station::Id::try_from("VK2DOT-3").unwrap()],
        Version::V22
    );
}

// --- Zero-port config ---

#[test]
fn zero_ports_rejected() {
    let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}
modem "tw" {
    address url "http://127.0.0.1:50051"
}
"#;
    let err = Config::parse(input).unwrap_err();
    assert_eq!(err.to_string(), "missing required node: port");
}

#[test]
fn peers_invalid_mode() {
    let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

peers {
    N7LEM "bogus"
}
"#;
    let err = Config::parse(input).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("v20, v20+, v22, or auto"),
        "error should list valid modes: {msg}"
    );
}

#[test]
fn a_timer_takes_a_bare_integer_in_its_unit_or_a_duration_with_units() {
    let cfg = Config::parse(&config_with_ax25(
        "t1 \"2s\"\nt2 \"250ms\"\nt3 \"1m\"\nkill-timeout \"10m\"\nframe-lifetime \"1500ms\"",
    ))
    .unwrap();
    let ax25 = &cfg.ports["vhf"].ax25;
    assert_eq!(
        (
            ax25.link.t1,
            ax25.link.t2,
            ax25.link.t3,
            ax25.kill_timeout,
            ax25.frame_lifetime
        ),
        (
            Duration::from_secs(2),
            Duration::from_millis(250),
            Duration::from_secs(60),
            Some(Duration::from_secs(600)),
            Some(Duration::from_millis(1500)),
        )
    );
}

#[test]
fn the_netrom_rose_and_inp3_timers_take_units_too() {
    let text = FULL_CONFIG
        .replace(
            "    broadcast-interval 3600\n",
            "    broadcast-interval \"1h\"\n",
        )
        .replace("    ttl 7\n", "    ttl 7\n    ack-delay \"250ms\"\n")
        .replace("        rtt-interval 30\n", "        rtt-interval \"4m\"\n")
        .replace(
            "    t1 30\n    idle 600\n",
            "    t1 \"3m\"\n    idle \"1h\"\n",
        );
    let cfg = Config::parse(&text).unwrap();
    let netrom = cfg.netrom.as_ref().unwrap();
    assert_eq!(
        (netrom.broadcast_interval, netrom.ack_delay),
        (Duration::from_secs(3600), Duration::from_millis(250))
    );
    assert_eq!(
        netrom.inp3.as_ref().unwrap().rtt_interval,
        Duration::from_secs(240)
    );
    let rose = cfg.rose.as_ref().unwrap();
    assert_eq!(
        (rose.params.t1, rose.params.idle),
        (Duration::from_secs(180), Some(Duration::from_secs(3600)))
    );
}

#[test]
fn a_duration_that_is_not_one_is_refused_by_name() {
    let refused = |overrides: &str| {
        Config::parse(&config_with_ax25(overrides))
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        [
            refused("t1 \"soon\""),
            refused("t1 \"-2s\""),
            refused("t1 #true"),
            refused("kill-timeout \"10 fortnights\""),
        ],
        [
            "invalid value \"soon\" for 't1' in node 'port \"vhf\"': failed to parse input in the \"friendly\" duration format: expected duration to start with a unit value (a decimal integer) after an optional sign, but no integer was found",
            "invalid value \"-2s\" for 't1' in node 'port \"vhf\"': must not be negative",
            "field 't1' in node 'port \"vhf\"' must be an integer, or a duration with units such as \"10m\"",
            "invalid value \"10 fortnights\" for 'kill-timeout' in node 'port \"vhf\"': failed to parse input in the \"friendly\" duration format: expected to find unit designator suffix (e.g., `years` or `secs`) after parsing integer"
        ]
    );
}

mod properties {
    use proptest::prelude::*;

    use super::*;

    /// Text shaped like a configuration: nodes, arguments, properties
    /// and blocks in any order, with random text between.
    fn kdl_ish() -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop_oneof![
                "[a-z-]{1,12}",
                "\"[ -~]{0,12}\"",
                "[a-z-]{1,8}=[0-9]{1,6}",
                "[0-9]{1,8}",
                Just("{".to_owned()),
                Just("}".to_owned()),
                Just("\n".to_owned()),
                Just(" ".to_owned()),
                ".{0,4}",
            ],
            0..40,
        )
        .prop_map(|pieces| pieces.concat())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn any_text_is_a_configuration_or_is_refused(text in kdl_ish()) {
            let _ = Config::parse(&text);
        }
    }
}
