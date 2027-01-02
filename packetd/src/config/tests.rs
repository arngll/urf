// SPDX-License-Identifier: ISC

//! The config parser's worked examples: every stanza parsed from KDL text, and every refusal named.

use super::*;

use protocol::ax25::Version;
use urf::arngll::testing::ham;
use urf::packet::link::Modulation;
use urf::station::testing::id;

impl PortConfig {
    pub(crate) fn for_tests(name: &str) -> Self {
        PortConfig {
            switch: None,
            bound: Vec::new(),
            digipeat: Digipeat::On,
            digipeat_n_n: Vec::new(),
            digipeat_preempt: None,
            name: name.parse::<port::Name>().unwrap(),
            number: port::Num::new(1).unwrap(),
            modem: "tw".into(),
            channel: "ch".into(),
            medium: Medium::Radio(Mode {
                modulation: Modulation::Afsk1200,
                framing: Framing::Hdlc,
            }),
            ax25: Ax25Params::default(),
            netrom: Some(PortNetrom::default()),
            find_flexnet_neighbors: false,
            arngll: PortArngll::default(),
            long_info_fields: false,
        }
    }
}

impl ArngllSecurity {
    /// Security with its counter in `counter_file`, an 8-octet MIC and
    /// no keys (for tests).
    pub(crate) fn keyless(counter_file: std::path::PathBuf) -> Self {
        if !counter_file.exists() {
            std::fs::write(&counter_file, "0\n").unwrap();
        }
        Self {
            mic: protocol::arngll::MicLen::Octets8,
            counter_file,
            pair_keys: std::collections::HashMap::new(),
            index_keys: BTreeMap::new(),
            send_key: None,
        }
    }

    /// The same, with MICs of `mic` octets (for tests).
    pub(crate) fn with_mic(mut self, mic: protocol::arngll::MicLen) -> Self {
        self.mic = mic;
        self
    }

    /// The same, sharing `key` with `peer` (for tests).
    pub(crate) fn sharing(mut self, peer: &str, key: protocol::arngll::security::Key) -> Self {
        self.pair_keys.insert(HamAddr::try_from_callsign(peer).unwrap(), key);
        self
    }

    /// The same, holding `key` as index `index` (for tests).
    pub(crate) fn indexing(mut self, index: u8, key: protocol::arngll::security::Key) -> Self {
        self.index_keys.insert(index, key);
        self
    }

    /// The same, holding `key` as index `index` and sealing with it
    /// what has no pair key (for tests).
    pub(crate) fn sending_by(self, index: u8, key: protocol::arngll::security::Key) -> Self {
        let mut security = self.indexing(index, key.clone());
        security.send_key = Some((index, key));
        security
    }
}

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

const MINIMAL_CONFIG: &str = r#"
node {
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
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
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
    t1 "3s"
    t2 "1s"
    t3 "30s"
    n2 10
    max_frame_size 256
    window_size 7
    netrom {
        quality 192
        normalize #true
        broadcast "own"
    }
    arngll {
        ack_timeout "500ms"
        retries 1
        beacon_interval 600
        protocol 90
        network_name "9AM-TALK"
        netid 4919
    }
}

port "uhf" {
    modem "tw"
    channel "70cm"
    modulation "G3RUH9600"
    framing "HDLC"
}

netrom {
    quality 200
    broadcast_interval 3600
    ttl 7
    min_quality 10
    max_destinations 200
    obsolescence_init 6
    window_size 4
    inp3 {
        max_hops 3
        rtt_interval 30
    }
}

rose {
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
}}
clients {{
    address tcp "127.0.0.1" 50052
}}
control {{
    address unix "/run/packetd-control/control.sock"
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
        cfg.modems.values().map(|m| (&*m.name, m.address.to_string())).collect::<Vec<_>>(),
        [("tw", "http://127.0.0.1:50051".to_owned()), ("udp", "http://[::1]:50061".to_owned()),]
    );
    assert_eq!(
        cfg.ports.values().map(|p| (&*p.name, &*p.modem, &*p.channel)).collect::<Vec<_>>(),
        [("axip", "udp", "vk2rza"), ("vhf", "tw", "2m")]
    );
}

#[test]
fn a_config_without_a_modem_is_refused() {
    let err = Config::parse(
        r#"
node {
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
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
    assert_eq!(err.to_string(), "missing modem");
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
    assert_eq!(err.to_string(), "missing port \"vhf\" modem");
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
        "port \"vhf\" modem = \"dw\": no such modem; the modems are \"tw\", \"udp\""
    );
}

#[test]
fn a_modem_no_port_uses_is_refused() {
    let err = Config::parse(&on_modems(VHF_ON_TW)).unwrap_err();
    assert_eq!(err.to_string(), "modem = \"udp\": no port is on it");
}

#[test]
fn a_modem_named_twice_is_refused() {
    let err = Config::parse(&format!(
        r#"
node {{
}}
clients {{
    address tcp "127.0.0.1" 50052
}}
control {{
    address unix "/run/packetd-control/control.sock"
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
    assert_eq!(err.to_string(), "modem = \"tw\": duplicate modem name");
}

#[test]
fn a_modem_address_is_a_uri() {
    let err = Config::parse(&format!(
        r#"
node {{
}}
clients {{
    address tcp "127.0.0.1" 50052
}}
control {{
    address unix "/run/packetd-control/control.sock"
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
        "modem \"tw\" address = \"127.0.0.1 50051\": invalid uri character"
    );
}

#[test]
fn the_mqtt_stanza_names_the_broker_and_its_credentials() {
    let config = Config::parse(&format!(
        r#"
node {{
}}
clients {{
    address tcp "127.0.0.1" 50052
}}
control {{
    address unix "/run/packetd-control/control.sock"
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
    let err = unaudited(&format!(
        r#"
node {{
}}
clients {{
    address tcp "127.0.0.1" 50052
}}
control {{
    address unix "/run/packetd-control/control.sock"
}}
modem "tw" {{
    address url "http://127.0.0.1:50051"
}}
{VHF_ON_TW}
mqtt {{
    address unix "/run/mqtt.sock"
}}
"#
    ));
    assert_eq!(err, "mqtt address = \"unix\": a broker is reached over tcp");
}

const CLIENT_TCP: &str = "address tcp \"127.0.0.1\" 50052";
const MODEM_URL: &str = "address url \"http://127.0.0.1:50051\"";

fn with_addresses(client: &str, modem: &str) -> String {
    format!(
        r#"
node {{
}}
clients {{
    {client}
}}
control {{
    address unix "/run/packetd-control/control.sock"
}}
modem "tw" {{
    {modem}
}}
{VHF_ON_TW}
"#
    )
}

fn addressed(client: &str, modem: &str) -> Config {
    Config::parse(&with_addresses(client, modem)).unwrap()
}

fn address_error(client: &str, modem: &str) -> String {
    Config::parse(&with_addresses(client, modem)).unwrap_err().to_string()
}

fn unaudited_address(client: &str, modem: &str) -> String {
    unaudited(&with_addresses(client, modem))
}

#[test]
fn an_address_names_its_kind() {
    let cfg = addressed("address tcp \"::1\" 60052", MODEM_URL);
    let address = urf::listen::Listen::Tcp("[::1]:60052".parse().unwrap());
    assert_eq!(cfg.client, Some(Client { address, descriptors: None }));
    assert_eq!(
        cfg.modems["tw"].address,
        "http://127.0.0.1:50051".parse::<urf::dial::Address>().unwrap()
    );
    let cfg = addressed(
        "address unix \"/run/packetd/client.sock\"",
        "address unix \"/run/timberwolf/modem.sock\"",
    );
    let address = urf::listen::Listen::Unix("/run/packetd/client.sock".into());
    assert_eq!(cfg.client, Some(Client { address, descriptors: None }));
    assert_eq!(
        cfg.modems["tw"].address,
        urf::dial::Address::Unix("/run/timberwolf/modem.sock".into())
    );

    assert_eq!(address_error("", MODEM_URL), "missing clients address");
    assert_eq!(unaudited_address("tcp \"127.0.0.1\" 50052", MODEM_URL), "missing clients address");
    assert_eq!(address_error(CLIENT_TCP, ""), "missing modem \"tw\" address");
    assert_eq!(
        unaudited_address("address tpc \"::1\" 60052", MODEM_URL),
        "clients address = \"tpc\": expected tcp or unix"
    );
    assert_eq!(
        unaudited_address(CLIENT_TCP, "address \"unix:/run/timberwolf/modem.sock\""),
        "modem \"tw\" address = \"unix:/run/timberwolf/modem.sock\": expected unix \"/path\" or url \"http://host:port\""
    );
    assert_eq!(
        address_error(CLIENT_TCP, "address url \"127.0.0.1:50051\""),
        "modem \"tw\" address = \"127.0.0.1:50051\": expected http://host:port or unix:/path"
    );
    assert_eq!(
        address_error("address tcp \"engine\" 60052", MODEM_URL),
        "clients address tcp = \"engine\": expected an IP address"
    );
    assert_eq!(
        address_error(
            "address tcp \"127.0.0.1\" 50052\n    address unix \"/run/packetd/client.sock\"",
            MODEM_URL
        ),
        "clients address = \"unix\": the session interface is served in one place"
    );
}

const CONTROL: &str = "control {\n    address unix \"/run/packetd-control/control.sock\"\n}\n";
const CLIENT: &str = "clients {\n    address tcp \"127.0.0.1\" 50052\n}\n";

#[test]
fn the_control_socket_is_a_unix_socket_and_is_required() {
    let controlled = |control: &str| MINIMAL_CONFIG.replace(CONTROL, control);
    assert_eq!(
        Config::parse(MINIMAL_CONFIG).unwrap().control,
        "/run/packetd-control/control.sock".parse::<urf::dial::SocketPath>().unwrap()
    );
    assert_eq!(refusal(&controlled("")), "missing control");
    assert_eq!(refusal(&controlled("control {\n}\n")), "missing control address");
    assert_eq!(
        refusal(&controlled("control {\n    address tcp \"127.0.0.1\" 50053\n}\n")),
        "configuration does not match the schema:\n  \
         line 8: unknown address kind \"tcp\" in control; a control address is unix"
    );
    assert_eq!(
        unaudited(&controlled("control {\n    address tcp \"127.0.0.1\" 50053\n}\n")),
        "control address = \"tcp\": expected unix \"/path\""
    );
    assert_eq!(
        unaudited(&controlled("control {\n    address unix \"\"\n}\n")),
        "control address = \"unix\": expected unix \"/path\""
    );
    let twice = "control {\n    address unix \"/a.sock\"\n    address unix \"/b.sock\"\n}\n";
    assert_eq!(
        unaudited(&controlled(twice)),
        "control address = \"unix\": the control socket is in one place"
    );
}

#[test]
fn a_station_with_no_clients_names_no_client_socket() {
    let config = Config::parse(&MINIMAL_CONFIG.replace(CLIENT, "")).unwrap();
    assert_eq!(config.client, None);
    assert_eq!(
        config.summary(),
        [
            "node: max_links 1024, disconnects within 30s",
            "control: unix /run/packetd-control/control.sock",
            "clients: not served",
            "modem tw: http://127.0.0.1:50051",
            "port 1 vhf: modem tw channel 2m, AFSK1200 HDLC, max_frame_size 256",
        ]
    );
}

#[test]
fn a_station_may_name_the_socket_descriptors_are_passed_on() {
    let named = |descriptors: &str| format!("{CLIENT_TCP}\n    {descriptors}");
    let socket = "descriptors unix \"/run/packetd/descriptors.sock\"";
    let config = addressed(&named(socket), MODEM_URL);
    let client = config.client.as_ref().unwrap();
    assert_eq!(client.descriptors, "/run/packetd/descriptors.sock".parse().ok());
    assert_eq!(
        config.summary()[2..4],
        ["clients: tcp 127.0.0.1:50052", "descriptors: unix /run/packetd/descriptors.sock"]
    );
    assert_eq!(
        unaudited_address(&named("descriptors tcp \"127.0.0.1\" 50053"), MODEM_URL),
        "clients descriptors = \"tcp\": expected unix \"/path\""
    );
    assert_eq!(
        unaudited_address(&named(&format!("{socket}\n    {socket}")), MODEM_URL),
        "clients descriptors = \"unix\": descriptors are passed on one socket"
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
        "port \"vhf-il2p\" channel = \"2m\": already port \"vhf\" on modem \"tw\""
    );
}

// --- Minimal config ---

#[test]
fn parse_minimal_config() {
    let cfg = Config::parse(MINIMAL_CONFIG).unwrap();

    let vhf = cfg.ports.get("vhf").unwrap();
    assert_eq!(vhf.netrom, Some(PortNetrom::default()));

    assert_eq!(cfg.ports.len(), 1);
    let vhf = &cfg.ports["vhf"];
    assert_eq!(vhf.name, "vhf");
    assert_eq!(vhf.channel, "2m");
    assert_eq!(defaults(vhf), (Modulation::Afsk1200, Framing::Hdlc));
    assert_eq!(vhf.ax25, Ax25Params::default());

    assert!(cfg.netrom.is_none());
}

// --- Full config ---

#[test]
fn a_rose_block_with_max_calls_is_refused() {
    assert_eq!(
        refusal(&format!("{MINIMAL_CONFIG}rose {{\n    max_calls 254\n}}\n")),
        "configuration does not match the schema:\n  line 22: unknown key \"max_calls\" in rose"
    );
}

#[test]
fn a_flexnet_block_switches_flexnet_on_and_holds_no_key_of_the_identity() {
    let with = |block: &str| format!("{MINIMAL_CONFIG}{block}");
    assert_eq!(Config::parse(MINIMAL_CONFIG).unwrap().flexnet, None);
    let on = Config::parse(&with("flexnet {}\n")).unwrap();
    assert_eq!(on.flexnet, Some(FlexnetConfig { version: None }));
    assert_eq!(on.summary().last().unwrap(), "flexnet");
    assert_eq!(
        refusal(&with("flexnet {\n    highest_ssid 3\n}\n")),
        "configuration does not match the schema:\n  \
         line 22: unknown key \"highest_ssid\" in flexnet"
    );
}

#[test]
fn a_flexnet_block_names_the_version_its_neighbors_speak_in_the_words_of_peers() {
    let with = |word: &str| format!("{MINIMAL_CONFIG}flexnet {{\n    version \"{word}\"\n}}\n");
    let read = |word: &str| Config::parse(&with(word)).unwrap().flexnet;
    assert_eq!(read("v20"), Some(FlexnetConfig { version: Some(Version::V20) }));
    assert_eq!(read("v22-"), Some(FlexnetConfig { version: Some(Version::V22Minus) }));
    assert_eq!(read("auto"), Some(FlexnetConfig { version: Some(Version::Auto) }));
    assert_eq!(
        refusal(&with("v21")),
        "flexnet version = \"v21\": expected v20, v20+, v22, v22-, or auto"
    );
}

#[test]
fn a_port_finds_flexnet_neighbors_when_its_flexnet_block_says_so() {
    let with = |block: &str| {
        let text = format!("{}flexnet {{}}\n", config_with_ax25(block));
        Config::parse(&text).unwrap()
    };
    let finds = |block: &str| with(block).ports["vhf"].find_flexnet_neighbors;
    assert!(finds("flexnet { find_neighbors #true; }"));
    assert!(!finds("flexnet { find_neighbors #false; }"));
    assert!(!finds("flexnet"));
    assert!(!finds("flexnet {}"));
    assert!(!finds(""));

    let summary = |block: &str| with(block).summary();
    assert_eq!(
        summary("flexnet { find_neighbors #true; }")[5..],
        ["flexnet", "flexnet on port 1 vhf: announces the node to FLXNET and finds neighbors"]
    );
    assert_eq!(summary("")[5..], ["flexnet"]);
}

#[test]
fn a_port_that_finds_flexnet_neighbors_is_refused_in_a_file_without_a_flexnet_block() {
    assert_eq!(
        refusal(&config_with_ax25("flexnet { find_neighbors #true; }")),
        "port \"vhf\" flexnet find_neighbors = \"#true\": \
         the file has no flexnet block, so packetd does no FlexNet"
    );
    assert!(Config::parse(&config_with_ax25("flexnet { find_neighbors #false; }")).is_ok());
}

#[test]
fn a_ports_flexnet_block_holds_no_other_key_and_its_key_is_a_boolean() {
    let refused = |line: &str| refusal(&format!("{}flexnet {{}}\n", config_with_ax25(line)));
    assert_eq!(
        refused("flexnet { find_neighbors \"yes\"; }"),
        "port \"vhf\" flexnet find_neighbors = \"yes\": expected #true or #false"
    );
    assert_eq!(
        refused("flexnet { passive #true; }"),
        "configuration does not match the schema:\n  \
         line 20: unknown key \"passive\" in port > flexnet"
    );
}

#[test]
fn the_rose_block_sets_the_paclen_of_a_call_whose_client_sets_none() {
    let rose = |lines: &str| format!("{MINIMAL_CONFIG}rose {{\n{lines}}}\n");
    let paclen = |lines: &str| Config::parse(&rose(lines)).unwrap().rose.unwrap().params.paclen;
    let refused = |lines: &str| Config::parse(&rose(lines)).unwrap_err().to_string();
    assert_eq!(paclen("").get(), 253);
    assert_eq!(paclen("    paclen 1000\n").get(), 1000);
    assert_eq!(paclen("    paclen 32639\n").get(), 32_639);
    assert_eq!(paclen("    paclen 1\n").get(), 1);
    assert_eq!(
        refused("    paclen 0\n"),
        "rose paclen = \"0\": expected an integer from 1 to 32639"
    );
    assert_eq!(
        refused("    paclen 32640\n"),
        "rose paclen = \"32640\": expected an integer from 1 to 32639"
    );
}

#[test]
fn a_rose_call_is_reset_without_limit_unless_the_rose_block_sets_one() {
    let rose = |lines: &str| format!("{MINIMAL_CONFIG}rose {{\n{lines}}}\n");
    let limit = |lines: &str| Config::parse(&rose(lines)).unwrap().rose.unwrap().params.reset_limit;
    assert_eq!(limit(""), None);
    assert_eq!(limit("    reset_limit 3\n"), NonZeroU8::new(3));
    assert_eq!(
        Config::parse(&rose("    reset_limit 0\n")).unwrap_err().to_string(),
        "rose reset_limit = \"0\": expected an integer from 1 to 255"
    );
}

#[test]
fn a_rose_neighbor_is_out_of_order_for_one_to_ten_minutes() {
    let rose = |lines: &str| format!("{MINIMAL_CONFIG}rose {{\n{lines}}}\n");
    let period = |lines: &str| Config::parse(&rose(lines)).unwrap().rose.unwrap().out_of_order;
    let refused = |lines: &str| Config::parse(&rose(lines)).unwrap_err().to_string();
    assert_eq!(period(""), Duration::from_secs(120), "Linux's ftimer");
    assert_eq!(period("    out_of_order 60\n"), Duration::from_secs(60));
    assert_eq!(period("    out_of_order \"10m\"\n"), Duration::from_secs(600));
    assert_eq!(
        refused("    out_of_order 59\n"),
        "rose out_of_order = \"59s\": expected 60 to 600 seconds"
    );
    assert_eq!(
        refused("    out_of_order 601\n"),
        "rose out_of_order = \"601s\": expected 60 to 600 seconds"
    );
}

fn assert_full_vhf(vhf: &PortConfig) {
    assert_eq!(vhf.name, "vhf");
    assert_eq!(vhf.channel, "2m");
    assert_eq!(defaults(vhf), (Modulation::Afsk1200, Framing::Hdlc));
    assert_eq!(vhf.ax25.link.t1.get(), Duration::from_millis(3000));
    assert_eq!(vhf.ax25.link.t2, Duration::from_millis(1000));
    assert_eq!(vhf.ax25.link.t3, Duration::from_millis(30000));
    assert_eq!(vhf.ax25.link.n2.get().get(), 10);
    assert_eq!(vhf.ax25.link.max_info_len.get(), 256);
    assert_eq!(vhf.ax25.link.window_size.get(), 7);
}

fn assert_full_uhf(uhf: &PortConfig) {
    assert_eq!(uhf.name, "uhf");
    assert_eq!(uhf.channel, "70cm");
    assert_eq!(defaults(uhf), (Modulation::G3ruh9600, Framing::Hdlc));
    // UHF port uses defaults for AX.25 params.
    assert_eq!(uhf.ax25, Ax25Params::default());
}

fn assert_full_netrom(netrom: &NetromConfig) {
    assert_eq!(netrom.quality, Quality::new(200).unwrap());
    assert_eq!(netrom.broadcast_interval, Duration::from_secs(3600));
    assert_eq!(netrom.ttl, 7);
    assert_eq!(netrom.min_quality, 10);
    assert_eq!(netrom.max_destinations.get(), 200);
    assert_eq!(netrom.obsolescence_init.get(), 6);
    assert_eq!(netrom.window, Window::new(4).unwrap());
    assert_eq!(netrom.paclen.get(), 236);
    assert_eq!(netrom.n2, 5);
    assert_eq!(netrom.ack_delay, Duration::from_millis(1000));
    assert_eq!(
        netrom.inp3,
        Some(Inp3Config {
            max_hops: 3,
            rtt_interval: Duration::from_secs(30),
            ..Inp3Config::default()
        })
    );
}

fn assert_full_port_policies(vhf: &PortConfig, uhf: &PortConfig) {
    assert_eq!(
        vhf.netrom,
        Some(PortNetrom {
            quality: Quality::new(192),
            normalize: true,
            broadcast: Broadcast::Own,
            broadcast_interval: None,
        })
    );
    assert_eq!(uhf.netrom, Some(PortNetrom::default()));
    assert_eq!(
        vhf.arngll,
        PortArngll {
            retry: protocol::arngll::retry::Policy {
                ack_timeout: Duration::from_millis(500),
                retries: 1,
            },
            beacon_interval: Some(Duration::from_secs(600)),
            protocol: 90,
            network_name: protocol::arngll::beacon::NetworkName::new("9AM-TALK"),
            netid: protocol::arngll::NetworkId::new(0x1337),
            security: None,
            largest_packet: NonZeroU16::new(256).unwrap(),
        }
    );
    assert_eq!(uhf.arngll, PortArngll::default());
}

fn assert_full_rose(rose: &RoseConfig) {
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

#[test]
fn parse_full_config() {
    let cfg = Config::parse(FULL_CONFIG).unwrap();

    // Ports.
    assert_eq!(cfg.ports.len(), 2);

    let vhf = &cfg.ports["vhf"];
    assert_full_vhf(vhf);

    let uhf = &cfg.ports["uhf"];
    assert_full_uhf(uhf);

    // NET/ROM.
    assert_full_netrom(cfg.netrom.as_ref().unwrap());
    assert_full_port_policies(vhf, uhf);

    // ROSE.
    assert_full_rose(cfg.rose.as_ref().unwrap());
}

// --- Error: missing node callsign ---

// --- Error: unknown modulation ---

#[test]
fn error_unknown_modulation() {
    let input = r#"
node {
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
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

// --- Default AX.25 params ---

#[test]
fn ax25_params_default_values() {
    let params = Ax25Params::default();
    assert_eq!(params.link.t1.get(), Duration::from_millis(3000));
    assert_eq!(params.link.t2, Duration::from_millis(1000));
    assert_eq!(params.link.t3, Duration::from_secs(30));
    assert_eq!(params.link.n2.get().get(), 10);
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
    assert_eq!("IL2PC".parse::<Framing>(), Ok(Framing::Il2pc));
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
    assert!("fx25".parse::<Framing>().is_err(), "spelled as the modem names it");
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
    assert_eq!(Config::parse(input).unwrap_err().to_string(), "missing control");
}

// --- Error: duplicate port names ---

#[test]
fn a_port_is_numbered_by_where_it_stands() {
    let config = r#"
node {
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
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
    assert_eq!(cfg.ports["uhf"].number, port::Num::new(1).unwrap(), "written first");
    assert_eq!(cfg.ports["vhf"].number, port::Num::new(2).unwrap(), "written second");
}

#[test]
fn ports_are_numbered_in_the_order_they_are_written() {
    let config = r#"
node {
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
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
    assert_eq!(cfg.ports["vhf"].number, port::Num::new(1).unwrap(), "the first written is port 1");
    assert_eq!(cfg.ports["uhf"].number, port::Num::new(2).unwrap(), "the second is port 2");
}

#[test]
fn error_duplicate_port_name() {
    let input = r#"
node {
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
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
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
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
        "port \"vhf\" framing = \"framing \\\"HDLC\\\" \\\"FX25\\\" \\\"IL2P\\\"\": one value: a port transmits one way, and hears every way its modem does"
    );
}

#[test]
fn a_port_transmits_with_one_modulation_and_a_second_is_refused() {
    let input = r#"
node {
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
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
    assert!(Config::parse(input).unwrap_err().to_string().contains(
        "port \"vhf\" modulation = \"modulation \\\"AFSK1200\\\" \\\"G3RUH9600\\\"\": one value"
    ),);
}

// --- AX.25 param validation ---

/// Build a minimal config with a single port and custom AX.25 overrides.
/// A radio port's default modulation and framing.
fn defaults(port: &PortConfig) -> (Modulation, Framing) {
    let Medium::Radio(Mode { modulation, framing }) = port.medium else {
        panic!("{} is not a radio port", port.name);
    };
    (modulation, framing)
}

fn config_with_ax25(overrides: &str) -> String {
    format!(
        r#"
node {{
}}
clients {{
    address tcp "127.0.0.1" 50052
}}
control {{
    address unix "/run/packetd-control/control.sock"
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
    let err = Config::parse(&config_with_ax25("window_size 0")).unwrap_err();
    assert_eq!(
        err.to_string(),
        "port \"vhf\" window_size = \"0\": expected an integer from 1 to 7"
    );
}

#[test]
fn error_window_size_exceeds_mod8() {
    let err = Config::parse(&config_with_ax25("window_size 8")).unwrap_err();
    assert_eq!(
        err.to_string(),
        "port \"vhf\" window_size = \"8\": expected an integer from 1 to 7"
    );
}

#[test]
fn a_ports_n2_is_1_to_31_as_the_session_interface_has_it() {
    let n2 = |n: u16| {
        Config::parse(&config_with_ax25(&format!("n2 {n}")))
            .map(|cfg| cfg.ports["vhf"].ax25.link.n2.get().get())
            .map_err(|err| err.to_string())
    };
    assert_eq!([n2(1), n2(31)], [Ok(1), Ok(31)]);
    for n in [0, 32, 255, 257] {
        let why = format!("port \"vhf\" n2 = \"{n}\": expected an integer from 1 to 31");
        assert_eq!(n2(n), Err(why));
    }
}

#[test]
fn an_obsolescence_init_of_zero_is_refused() {
    let zero = FULL_CONFIG.replace("obsolescence_init 6", "obsolescence_init 0");
    let err = Config::parse(&zero).unwrap_err();
    assert_eq!(
        err.to_string(),
        "netrom obsolescence_init = \"0\": expected an integer from 1 to 255"
    );
}

#[test]
fn the_example_in_the_architecture_document_is_a_configuration() {
    let document = include_str!("../../../docs/packetd/design/ax25-netrom-architecture.md");
    let section = document.split("\n#### `config`\n").nth(1).unwrap();
    let example = section.split("```kdl\n").nth(1).and_then(|r| r.split("```").next()).unwrap();
    let config = Config::parse(example).unwrap();
    let ports: Vec<_> =
        config.ports.values().map(|port| (port.number.get(), port.name.to_string())).collect();
    assert_eq!(ports, [(3, "axip".to_owned()), (2, "uhf".to_owned()), (1, "vhf".to_owned())]);
}

#[test]
fn error_max_frame_size_zero() {
    let err = Config::parse(&config_with_ax25("max_frame_size 0")).unwrap_err();
    assert_eq!(
        err.to_string(),
        "port \"vhf\" max_frame_size = \"0\": expected an integer from 1 to 65535"
    );
}

fn ax25_params(modulation: Modulation, framing: Framing, line: &str) -> Result<Ax25Params, String> {
    let radio = format!("modulation \"{modulation}\"\n    framing \"{framing}\"");
    let written =
        config_with_ax25(line).replace("modulation \"AFSK1200\"\n    framing \"HDLC\"", &radio);
    Config::parse(&written).map(|cfg| cfg.ports["vhf"].ax25.clone()).map_err(|err| err.to_string())
}

fn max_info_len(modulation: Modulation, framing: Framing, line: &str) -> Result<u16, String> {
    ax25_params(modulation, framing, line).map(|params| params.link.max_info_len.get())
}

fn paclen(modulation: Modulation, framing: Framing, line: &str) -> Result<(u16, u16), String> {
    let ends = |paclen: Range| (paclen.floor().get(), paclen.ceiling().get());
    ax25_params(modulation, framing, line).map(|params| ends(params.paclen))
}

#[test]
fn a_max_frame_size_longer_than_a_ports_framing_can_send_is_refused() {
    let cases = [
        (
            Modulation::Afsk1200,
            Framing::Il2p,
            1006,
            "port \"vhf\" max_frame_size = \"1007\": IL2P framing is sure to carry at most 1006 octets of information",
        ),
        (
            Modulation::Afsk1200,
            Framing::Il2pc,
            1006,
            "port \"vhf\" max_frame_size = \"1007\": IL2PC framing is sure to carry at most 1006 octets of information",
        ),
        (
            Modulation::Oqpsk,
            Framing::Ieee802154,
            108,
            "port \"vhf\" max_frame_size = \"109\": IEEE802154 framing is sure to carry at most 108 octets of information",
        ),
    ];
    for (modulation, framing, most, refusal) in cases {
        let sized =
            |size: u16| max_info_len(modulation, framing, &format!("max_frame_size {size}"));
        assert_eq!(sized(most), Ok(most));
        assert_eq!(sized(most + 1), Err(refusal.to_owned()));
    }
    let longest = "max_frame_size 65535";
    assert_eq!(max_info_len(Modulation::Afsk1200, Framing::Hdlc, longest), Ok(65_535));
    assert_eq!(max_info_len(Modulation::Afsk1200, Framing::Fx25, longest), Ok(65_535));
}

#[test]
fn a_port_with_no_max_frame_size_has_256_or_the_most_its_framing_can_send() {
    let unset = |modulation, framing| max_info_len(modulation, framing, "");
    assert_eq!(unset(Modulation::Afsk1200, Framing::Hdlc), Ok(256));
    assert_eq!(unset(Modulation::Afsk1200, Framing::Fx25), Ok(256));
    assert_eq!(unset(Modulation::Afsk1200, Framing::Il2p), Ok(256));
    assert_eq!(unset(Modulation::Afsk1200, Framing::Il2pc), Ok(256));
    assert_eq!(unset(Modulation::Oqpsk, Framing::Ieee802154), Ok(108));
}

#[test]
fn a_ports_largest_arngll_packet_is_its_max_frame_size_or_256_and_no_framing_bounds_it() {
    let largest = |modulation, framing, line: &str| {
        let radio = format!("modulation \"{modulation}\"\n    framing \"{framing}\"");
        let written =
            config_with_ax25(line).replace("modulation \"AFSK1200\"\n    framing \"HDLC\"", &radio);
        Config::parse(&written).unwrap().ports["vhf"].arngll.largest_packet.get()
    };
    assert_eq!(largest(Modulation::Afsk1200, Framing::Hdlc, ""), 256);
    assert_eq!(largest(Modulation::Afsk1200, Framing::Il2p, ""), 256);
    assert_eq!(largest(Modulation::Oqpsk, Framing::Ieee802154, ""), 256);
    assert_eq!(largest(Modulation::Afsk1200, Framing::Hdlc, "max_frame_size 1500"), 1500);
    assert_eq!(largest(Modulation::Afsk1200, Framing::Il2p, "max_frame_size 1006"), 1006);
    assert_eq!(largest(Modulation::Oqpsk, Framing::Ieee802154, "max_frame_size 100"), 100);
    let with_a_block = "max_frame_size 1500\narngll {\n    protocol 5\n}";
    assert_eq!(largest(Modulation::Afsk1200, Framing::Hdlc, with_a_block), 1500);
}

fn largest_arngll_packet(medium: &str, arngll: &str) -> Result<u16, String> {
    let written = config_with_ax25(&format!("max_frame_size 200\narngll {{\n{arngll}\n}}"))
        .replace("modulation \"AFSK1200\"\n    framing \"HDLC\"", medium);
    Config::parse(&written)
        .map(|cfg| cfg.ports["vhf"].arngll.largest_packet.get())
        .map_err(|err| err.to_string())
}

#[test]
fn an_arngll_max_frame_size_is_the_ports_largest_arngll_packet_whatever_its_framing_carries() {
    let il2p = "modulation \"G3RUH9600\"\n    framing \"IL2P\"";
    assert_eq!(largest_arngll_packet(il2p, "max_frame_size 1280"), Ok(1280));
    assert_eq!(largest_arngll_packet(il2p, "max_frame_size 100"), Ok(100));
    let dsss = "modulation \"OQPSK\"\n    framing \"IEEE802154\"";
    let written = config_with_ax25("arngll { max_frame_size 1280; }")
        .replace("modulation \"AFSK1200\"\n    framing \"HDLC\"", dsss);
    let port = &Config::parse(&written).unwrap().ports["vhf"];
    assert_eq!((port.ax25.link.max_info_len.get(), port.arngll.largest_packet.get()), (108, 1280));
}

#[test]
fn an_arngll_max_frame_size_above_what_the_port_can_send_in_hdlc_is_refused() {
    let refused = |size: &str, why: &str| {
        Err(format!("port \"vhf\" arngll max_frame_size = \"{size}\": {why}"))
    };
    let afsk = "modulation \"AFSK1200\"\n    framing \"IL2P\"";
    assert_eq!(largest_arngll_packet(afsk, "max_frame_size 643"), Ok(643));
    assert_eq!(
        largest_arngll_packet(afsk, "max_frame_size 644"),
        refused("644", "an ARNGLL frame on this port carries at most 643 octets")
    );
    let g3ruh = "modulation \"G3RUH9600\"\n    framing \"IL2P\"";
    assert_eq!(largest_arngll_packet(g3ruh, "max_frame_size 5368"), Ok(5368));
    assert_eq!(
        largest_arngll_packet(g3ruh, "max_frame_size 5369"),
        refused("5369", "an ARNGLL frame on this port carries at most 5368 octets")
    );
    let qpsk = "modulation \"QPSK\"\n    framing \"HDLC\"";
    assert_eq!(largest_arngll_packet(qpsk, "max_frame_size 8160"), Ok(8160));
    assert_eq!(
        largest_arngll_packet(qpsk, "max_frame_size 8161"),
        refused("8161", "an ARNGLL frame on this port carries at most 8160 octets")
    );
    assert_eq!(largest_arngll_packet("rate 64000", "max_frame_size 65507"), Ok(65_507));
    assert_eq!(
        largest_arngll_packet("rate 64000", "max_frame_size 65508"),
        refused("65508", "an ARNGLL frame on this port carries at most 65507 octets")
    );
    assert_eq!(
        largest_arngll_packet("rate 64000", "max_frame_size 65536"),
        refused("65536", "expected an integer from 1 to 65535")
    );
}

#[test]
fn a_secured_ports_arngll_max_frame_size_leaves_room_for_the_security_fields() {
    let g3ruh = "modulation \"G3RUH9600\"\n    framing \"HDLC\"";
    let secured = |size: u16| {
        let security = "security {\n    counter_file \"/tmp/vhf.counter\"\n}";
        largest_arngll_packet(g3ruh, &format!("max_frame_size {size}\n{security}"))
    };
    assert_eq!(secured(5354), Ok(5354));
    let why = "port \"vhf\" arngll max_frame_size = \"5355\": an ARNGLL frame on this port \
               carries at most 5354 octets";
    assert_eq!(secured(5355), Err(why.to_owned()));
}

#[test]
fn a_port_with_no_paclen_has_64_to_its_max_frame_size_or_what_its_framing_is_sure_to_carry() {
    let afsk = |framing, line: &str| paclen(Modulation::Afsk1200, framing, line);
    assert_eq!(afsk(Framing::Hdlc, ""), Ok((64, 256)));
    assert_eq!(afsk(Framing::Hdlc, "max_frame_size 1500"), Ok((64, 1500)));
    assert_eq!(afsk(Framing::Hdlc, "max_frame_size 50"), Ok((50, 50)));
    assert_eq!(afsk(Framing::Fx25, ""), Ok((64, 178)));
    assert_eq!(afsk(Framing::Fx25, "max_frame_size 1500"), Ok((64, 178)));
    assert_eq!(afsk(Framing::Fx25, "max_frame_size 128"), Ok((64, 128)));
    assert_eq!(afsk(Framing::Il2p, ""), Ok((64, 256)));
    assert_eq!(afsk(Framing::Il2p, "max_frame_size 1006"), Ok((64, 1006)));
    assert_eq!(paclen(Modulation::Oqpsk, Framing::Ieee802154, ""), Ok((64, 108)));
}

#[test]
fn a_paclen_of_two_sizes_is_a_floor_and_a_ceiling_and_one_of_one_size_is_both() {
    let hdlc = |line: &str| paclen(Modulation::Afsk1200, Framing::Hdlc, line);
    assert_eq!(hdlc("paclen 160"), Ok((160, 160)));
    assert_eq!(hdlc("paclen 64 236"), Ok((64, 236)));
    assert_eq!(hdlc("paclen 32 32"), Ok((32, 32)));
}

#[test]
fn a_paclen_with_its_floor_above_its_ceiling_is_refused() {
    let hdlc = |line: &str| paclen(Modulation::Afsk1200, Framing::Hdlc, line);
    let refusal = "port \"vhf\" paclen = \"236 64\": the floor, 236, is above the ceiling, 64";
    assert_eq!(hdlc("paclen 236 64"), Err(refusal.to_owned()));
}

#[test]
fn a_paclen_of_three_sizes_is_refused() {
    let hdlc = |line: &str| paclen(Modulation::Afsk1200, Framing::Hdlc, line);
    let refusal =
        "port \"vhf\" paclen = \"32 64 236\": expected one size, or a floor and a ceiling";
    assert_eq!(hdlc("paclen 32 64 236"), Err(refusal.to_owned()));
}

#[test]
fn either_size_of_a_paclen_is_held_to_what_one_size_is() {
    let refused = |framing, line: &str| paclen(Modulation::Afsk1200, framing, line).unwrap_err();
    assert_eq!(
        refused(Framing::Hdlc, "paclen 64 257"),
        "port \"vhf\" paclen = \"257\": must be no more than max_frame_size (256)"
    );
    assert_eq!(
        refused(Framing::Fx25, "paclen 64 179"),
        "port \"vhf\" paclen = \"179\": FX25 framing is sure to carry at most 178 octets of information"
    );
    assert_eq!(
        refused(Framing::Hdlc, "paclen 0 236"),
        "port \"vhf\" paclen = \"0\": expected an integer from 1 to 65535"
    );
}

#[test]
fn a_paclen_leaves_the_max_frame_size_as_it_is() {
    let port = ax25_params(Modulation::Afsk1200, Framing::Fx25, "paclen 160").unwrap();
    assert_eq!((port.link.max_info_len.get(), port.paclen.ceiling().get()), (256, 160));
}

#[test]
fn a_paclen_that_a_ports_framing_is_not_sure_to_carry_is_refused() {
    let fx25 = |line: &str| paclen(Modulation::Afsk1200, Framing::Fx25, line);
    assert_eq!(fx25("paclen 178"), Ok((178, 178)));
    let refusal = "port \"vhf\" paclen = \"179\": FX25 framing is sure to carry at most 178 octets of information";
    assert_eq!(fx25("paclen 179"), Err(refusal.to_owned()));
}

#[test]
fn a_paclen_over_the_ports_max_frame_size_is_refused() {
    let hdlc = |line: &str| paclen(Modulation::Afsk1200, Framing::Hdlc, line);
    assert_eq!(hdlc("paclen 256"), Ok((256, 256)));
    let unset = "port \"vhf\" paclen = \"257\": must be no more than max_frame_size (256)";
    assert_eq!(hdlc("paclen 257"), Err(unset.to_owned()));
    let set = "port \"vhf\" paclen = \"129\": must be no more than max_frame_size (128)";
    assert_eq!(hdlc("max_frame_size 128\npaclen 129"), Err(set.to_owned()));
}

#[test]
fn a_paclen_of_zero_is_refused() {
    let refusal = "port \"vhf\" paclen = \"0\": expected an integer from 1 to 65535";
    let zero = paclen(Modulation::Afsk1200, Framing::Hdlc, "paclen 0");
    assert_eq!(zero, Err(refusal.to_owned()));
}

#[test]
fn the_summary_says_what_a_netrom_port_whose_frames_are_short_of_netroms_longest_carries() {
    let summary = |port: &str, netrom: &str| {
        let written = format!("{}\n{netrom}\n", config_with_ax25(port));
        Config::parse(&written).unwrap().summary().split_off(5)
    };
    let said = |circuits: u16, size: u16| {
        format!(
            "netrom on port 1 vhf: on a link that does not segment, a circuit sends at most \
             {circuits} octets of data in a frame, and a frame passed on for another node is \
             dropped if it is longer than {size}"
        )
    };
    let netrom_with = |more: &str| {
        format!(
            "netrom {{\n    quality 200\n    broadcast_interval 3600\n    ttl 7\n    \
             min_quality 10\n    max_destinations 200\n    obsolescence_init 6\n    \
             window_size 4\n{more}}}"
        )
    };
    let netrom = &netrom_with("");
    assert_eq!(summary("max_frame_size 256", netrom), ["netrom"]);
    assert_eq!(summary("max_frame_size 255", netrom), ["netrom".to_owned(), said(235, 255)]);
    assert_eq!(summary("max_frame_size 178", netrom), ["netrom".to_owned(), said(158, 178)]);
    let short = &netrom_with("    paclen 100\n");
    assert_eq!(summary("max_frame_size 178", short), ["netrom".to_owned(), said(100, 178)]);
    let off = "max_frame_size 178\nnetrom {\n    enabled #false\n}";
    assert_eq!(summary(off, netrom), ["netrom"]);
    assert_eq!(summary("max_frame_size 178", ""), Vec::<String>::new());
}

#[test]
fn the_summary_says_a_paclen_that_differs_from_the_max_frame_size_and_what_it_leaves_a_circuit() {
    let netrom = "netrom {\n    quality 200\n    broadcast_interval 3600\n    ttl 7\n    \
                  min_quality 10\n    max_destinations 200\n    obsolescence_init 6\n    \
                  window_size 4\n}";
    let summary = |port: &str| {
        let written = format!("{}\n{netrom}\n", config_with_ax25(port));
        Config::parse(&written).unwrap().summary().split_off(4)
    };
    assert_eq!(
        summary("max_frame_size 256\npaclen 160"),
        [
            "port 1 vhf: modem tw channel 2m, AFSK1200 HDLC, max_frame_size 256, paclen 160",
            "netrom",
            "netrom on port 1 vhf: on a link that does not segment, a circuit sends at most 140 \
             octets of data in a frame",
        ]
    );
    assert_eq!(
        summary("max_frame_size 200\npaclen 160"),
        [
            "port 1 vhf: modem tw channel 2m, AFSK1200 HDLC, max_frame_size 200, paclen 160",
            "netrom",
            "netrom on port 1 vhf: on a link that does not segment, a circuit sends at most 140 \
             octets of data in a frame, and a frame passed on for another node is dropped if it \
             is longer than 200",
        ]
    );
}

#[test]
fn the_summary_says_a_paclen_unless_it_is_64_to_the_max_frame_size() {
    let said = |line: &str| {
        let summary = Config::parse(&config_with_ax25(line)).unwrap().summary().split_off(4);
        summary[0].split_once("max_frame_size ").unwrap().1.to_owned()
    };
    assert_eq!(said(""), "256");
    assert_eq!(said("paclen 64 256"), "256");
    assert_eq!(said("paclen 64 236"), "256, paclen 64 to 236");
    assert_eq!(said("paclen 128 256"), "256, paclen 128 to 256");
    assert_eq!(said("paclen 256"), "256, paclen 256");
}

#[test]
fn the_summary_says_a_ports_broadcast_interval_where_it_differs_from_the_nodes() {
    let summary = |port: &str| {
        let written = FULL_CONFIG.replace("        broadcast \"own\"\n", port);
        let summary = Config::parse(&written).unwrap().summary();
        summary.into_iter().filter(|line| line.starts_with("netrom")).collect::<Vec<_>>()
    };
    let own = "netrom on port 1 vhf: NODES goes out every 5m, and not at the node's interval of 1h";
    assert_eq!(summary("        broadcast_interval \"5m\"\n"), ["netrom", own]);
    assert_eq!(summary("        broadcast_interval \"1h\"\n"), ["netrom"]);
    assert_eq!(summary(""), ["netrom"]);
}

#[test]
fn a_port_on_a_wire_has_any_max_frame_size_and_256_with_none() {
    let on_a_wire = |line: &str| {
        let wire = config_with_ax25(line)
            .replace("modulation \"AFSK1200\"\n    framing \"HDLC\"", "rate 64000");
        Config::parse(&wire).unwrap().summary().pop().unwrap()
    };
    assert_eq!(
        on_a_wire(""),
        "port 1 vhf: modem tw channel 2m, wire at 64000 bit/s, max_frame_size 256"
    );
    assert_eq!(
        on_a_wire("max_frame_size 65535"),
        "port 1 vhf: modem tw channel 2m, wire at 64000 bit/s, max_frame_size 65535"
    );
}

#[test]
fn a_ports_t1_is_1_to_300_seconds_as_the_session_interface_has_it() {
    let t1 = |text: &str| {
        Config::parse(&config_with_ax25(&format!("t1 {text}\nt2 \"250ms\"")))
            .map(|cfg| cfg.ports["vhf"].ax25.link.t1.get())
            .map_err(|err| err.to_string())
    };
    assert_eq!(t1("\"1s\""), Ok(Duration::from_secs(1)));
    assert_eq!(t1("300"), Ok(Duration::from_secs(300)));
    for (text, shown) in [
        ("0", "0ns"),
        ("\"999ms\"", "999ms"),
        ("301", "301s"),
        ("\"300001ms\"", "300.001s"),
        ("\"10m\"", "600s"),
    ] {
        let why = format!("port \"vhf\" t1 = \"{shown}\": expected 1s to 300s");
        assert_eq!(t1(text), Err(why));
    }
}

#[test]
fn error_t2_not_less_than_t1() {
    // t2 must be strictly less than t1.
    let err = Config::parse(&config_with_ax25("t1 \"1s\"\nt2 \"1s\"")).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("t2"), "error should mention t2: {msg}");
}

#[test]
fn valid_ax25_boundary_values() {
    // window_size=1, n2=1, max_frame_size=1, t1=1, t2 < t1 (defaults)
    let cfg = Config::parse(&config_with_ax25("window_size 1\nn2 1\nmax_frame_size 1")).unwrap();
    assert_eq!(cfg.ports["vhf"].ax25.link.window_size.get(), 1);
    assert_eq!(cfg.ports["vhf"].ax25.link.n2.get().get(), 1);
    assert_eq!(cfg.ports["vhf"].ax25.link.max_info_len.get(), 1);
}

#[test]
fn valid_ax25_max_window() {
    // window_size=7 is the Mod8 maximum.
    let cfg = Config::parse(&config_with_ax25("window_size 7")).unwrap();
    assert_eq!(cfg.ports["vhf"].ax25.link.window_size.get(), 7);
}

#[test]
fn a_kill_timer_is_seconds_and_off_is_none() {
    let cfg = Config::parse(&config_with_ax25("")).unwrap();
    assert_eq!(cfg.ports["vhf"].ax25.kill_timeout, Some(Duration::from_secs(600)));
    let cfg = Config::parse(&config_with_ax25("kill_timeout 90")).unwrap();
    assert_eq!(cfg.ports["vhf"].ax25.kill_timeout, Some(Duration::from_secs(90)));
    for off in ["kill_timeout 0", "kill_timeout", "kill_timeout #null"] {
        let cfg = Config::parse(&config_with_ax25(off)).unwrap();
        assert_eq!(cfg.ports["vhf"].ax25.kill_timeout, None, "{off}");
    }
}

#[test]
fn a_kill_timer_that_is_not_seconds_is_refused() {
    let refused = |bad: &str| Config::parse(&config_with_ax25(bad)).unwrap_err().to_string();
    assert_eq!(
        refused("kill_timeout \"soon\""),
        "port \"vhf\" kill_timeout = \"soon\": not a duration such as \"24h\" or \"90m\""
    );
    assert_eq!(
        refused("kill_timeout #true"),
        "port \"vhf\" kill_timeout = \"#true\": expected a duration"
    );
    assert_eq!(
        refused("kill_timeout 1.5"),
        "port \"vhf\" kill_timeout = \"1.5\": expected a duration"
    );
    let cfg = Config::parse(&config_with_ax25("kill_timeout 65536")).unwrap();
    assert_eq!(
        cfg.ports["vhf"].ax25.kill_timeout,
        Some(Duration::from_secs(65536)),
        "a kill timer is no longer bounded to a u16 of seconds"
    );
}
fn dama_slave(body: &str) -> Result<Option<DamaSlave>, String> {
    let config = Config::parse(&config_with_ax25(body)).map_err(|e| e.to_string())?;
    Ok(config.ports["vhf"].ax25.dama_slave)
}

fn waiting_for(seconds: u64) -> DamaSlave {
    DamaSlave { master_silence: Duration::from_secs(seconds) }
}

#[test]
fn a_port_with_a_dama_slave_block_is_a_slave_and_one_without_has_no_master() {
    assert_eq!(dama_slave("dama_slave {\n    }"), Ok(Some(waiting_for(180))));
    assert_eq!(dama_slave(""), Ok(None));
}

#[test]
fn a_dama_slave_says_how_long_its_master_may_be_silent() {
    let slave = |silence: &str| dama_slave(&format!("dama_slave {{\n    {silence}\n}}"));
    assert_eq!(slave("master_silence \"5m\""), Ok(Some(waiting_for(300))));
    assert_eq!(slave("master_silence 90"), Ok(Some(waiting_for(90))));
    let zero = "port \"vhf\" dama_slave master_silence = \"0\": must be greater than zero";
    assert_eq!(slave("master_silence \"0s\""), Err(zero.to_owned()));
}

#[test]
fn a_dama_slave_is_a_block_and_takes_no_value() {
    for body in ["dama_slave #true", "dama_slave #false"] {
        let refusal = "configuration does not match the schema:\n  \
                       line 20: \"dama_slave\" in port takes no values, got 1\n  \
                       line 20: \"dama_slave\" in port takes a block";
        assert_eq!(dama_slave(body), Err(refusal.to_owned()), "{body}");
    }
}

#[test]
fn a_masters_silence_is_a_key_of_the_dama_slave_block_and_not_of_the_port() {
    let refusal = "configuration does not match the schema:\n  \
                   line 20: unknown key \"dama_master_silence\" in port";
    assert_eq!(dama_slave("dama_master_silence \"3m\""), Err(refusal.to_owned()));
}

/// A port offers LinBPQ's compression in its XIDs only when it says so.
#[test]
fn a_port_says_whether_it_offers_compression() {
    let cfg = Config::parse(&config_with_ax25("compression #true")).unwrap();
    assert!(cfg.ports["vhf"].ax25.link.compression);
    let cfg = Config::parse(&config_with_ax25("")).unwrap();
    assert!(!cfg.ports["vhf"].ax25.link.compression, "none by default");
}

#[test]
fn a_ports_options_say_whether_its_stations_may_send_long_info_fields() {
    let long =
        |body: &str| Config::parse(&config_with_ax25(body)).unwrap().ports["vhf"].long_info_fields;
    assert!(long("options {\n        long_info_fields\n    }"));
    assert!(!long("options {\n    }"));
    assert!(!long(""));
}

#[test]
fn an_option_a_port_cannot_have_is_refused_saying_why() {
    let refused = |options: &str| {
        let body = format!("options {{ {options}; }}");
        Config::parse(&config_with_ax25(&body)).unwrap_err().to_string()
    };
    assert_eq!(refused("keep_link_up"), "port \"vhf\" options = \"keep_link_up\": no such option");
    let twice = "long_info_fields; long_info_fields";
    assert_eq!(refused(twice), "port \"vhf\" options = \"long_info_fields\": listed twice");
    for option in [
        "segment_unnegotiated",
        "nointerrupts",
        "nodiagnostics",
        "dce_when_restarts_cross",
        "calls_survive_link_reset",
    ] {
        assert_eq!(
            refused(option),
            format!("port \"vhf\" options = \"{option}\": a neighbor's option, not a port's")
        );
    }
}

#[test]
fn a_port_says_how_long_its_medium_may_hold_a_copy_of_a_frame() {
    let cfg = Config::parse(&config_with_ax25("frame_lifetime \"250ms\"")).unwrap();
    assert_eq!(cfg.ports["vhf"].ax25.frame_lifetime, Some(Duration::from_millis(250)));
    let cfg = Config::parse(&config_with_ax25("")).unwrap();
    assert_eq!(cfg.ports["vhf"].ax25.frame_lifetime, None, "a radio does not hold copies");
    let err = Config::parse(&config_with_ax25("frame_lifetime 0")).unwrap_err();
    assert!(err.to_string().contains("frame_lifetime"), "{err}");
}

fn port_with(body: &str) -> String {
    format!(
        r#"
node {{
}}
clients {{
    address tcp "127.0.0.1" 50052
}}
control {{
    address unix "/run/packetd-control/control.sock"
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
    assert_eq!(cfg.ports["axip"].medium, Medium::Wire { rate: NonZeroU32::new(64000).unwrap() });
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
            counter_file "/var/lib/packetd/axip.counter"
            key peer="N7LEM" "000102030405060708090a0b0c0d0e0f"
            key index=1 "ffeeddccbbaa99887766554433221100"
            send_index 1
        }
    }"#,
    );
    let cfg = Config::parse(&input).unwrap();
    let key = |octets: [u8; 16]| protocol::arngll::security::Key::new(octets);
    assert_eq!(
        cfg.ports["axip"].arngll.security,
        Some(ArngllSecurity {
            mic: protocol::arngll::MicLen::Octets12,
            counter_file: "/var/lib/packetd/axip.counter".into(),
            pair_keys: [(
                ham("N7LEM"),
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
    assert!(missing.to_string().contains("counter_file"), "{missing}");
    let short = with(r#"counter_file "c"; key index=1 "0001""#).unwrap_err();
    assert!(short.to_string().contains("32 hexadecimal digits"), "{short}");
    let unnamed = with(r#"counter_file "c"; send_index 3"#).unwrap_err();
    assert!(unnamed.to_string().contains("send_index"), "{unnamed}");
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
    telemetry #true
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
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

// --- max_links config ---

#[test]
fn max_links_defaults_to_1024() {
    let cfg = Config::parse(MINIMAL_CONFIG).unwrap();
    assert_eq!(cfg.node.max_links, 1024);
    assert_eq!(cfg.node.disconnect_within, Duration::from_secs(30));
    assert_eq!(cfg.node.remember_link, Duration::from_secs(3600));
}

#[test]
fn max_links_explicit() {
    let input = r#"
node {
    max_links 256
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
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

fn with_node(keys: &str) -> String {
    FULL_CONFIG.replace("node {\n}", &format!("node {{\n    {keys}\n}}"))
}

#[test]
fn a_stopping_node_gives_its_links_as_long_to_disconnect_as_it_says_and_30_seconds_unless_it_does()
{
    let within = |keys: &str| Config::parse(&with_node(keys)).unwrap().node.disconnect_within;
    assert_eq!(within("max_links 256"), Duration::from_secs(30));
    assert_eq!(within("disconnect_within \"2m\""), Duration::from_secs(120));
    assert_eq!(within("disconnect_within 0"), Duration::ZERO);
    assert_eq!(
        Config::parse(&with_node("disconnect_within \"soon\"")).unwrap_err().to_string(),
        "node disconnect_within = \"soon\": not a duration such as \"24h\" or \"90m\""
    );
    let summary = Config::parse(&with_node("disconnect_within \"2m\"")).unwrap().summary();
    assert_eq!(summary[0], "node: max_links 1024, disconnects within 2m");
}

#[test]
fn how_a_link_opened_is_remembered_for_as_long_as_the_node_says_and_an_hour_unless_it_does() {
    let remembered_for = |keys: &str| Config::parse(&with_node(keys)).unwrap().node.remember_link;
    assert_eq!(remembered_for("max_links 256"), Duration::from_secs(3600));
    assert_eq!(remembered_for("remember_link \"10m\""), Duration::from_secs(600));
    assert_eq!(remembered_for("remember_link 0"), Duration::ZERO);
    assert_eq!(
        Config::parse(&with_node("remember_link \"soon\"")).unwrap_err().to_string(),
        "node remember_link = \"soon\": not a duration such as \"24h\" or \"90m\""
    );
}

fn retries_restarts(config: &str) -> Vec<RetriesRestart> {
    let cfg = Config::parse(config).unwrap();
    cfg.ports.values().map(|port| port.ax25.link.retries_restart).collect()
}

#[test]
fn a_links_retry_count_restarts_only_when_it_recovers_unless_the_node_says_otherwise() {
    assert_eq!(retries_restarts(FULL_CONFIG), [RetriesRestart::WhenRecovered; 2]);
    let off = with_node("n2_restarts_on_progress #false");
    assert_eq!(retries_restarts(&off), [RetriesRestart::WhenRecovered; 2]);
}

#[test]
fn a_node_whose_retry_counts_restart_on_progress_has_them_do_so_on_every_port() {
    let on = with_node("n2_restarts_on_progress #true");
    assert_eq!(retries_restarts(&on), [RetriesRestart::OnProgress; 2]);
}

#[test]
fn each_example_station_restarts_its_retry_counts_on_progress() {
    let kz2x = include_str!("../../../docs/stationd/stations/kz2x/packetd.kdl");
    assert_eq!(retries_restarts(kz2x), [RetriesRestart::OnProgress; 4]);
    let n7lem = include_str!("../../../docs/packetd/stations/n7lem-1/packetd.kdl");
    assert_eq!(retries_restarts(n7lem), [RetriesRestart::OnProgress; 1]);
}

fn missing_frame_limits(config: &str) -> Vec<Option<u8>> {
    let cfg = Config::parse(config).unwrap();
    let limit = |port: &PortConfig| port.ax25.link.missing_frame_limit.map(NonZeroU8::get);
    cfg.ports.values().map(limit).collect()
}

#[test]
fn a_node_says_for_every_port_how_many_polls_a_missing_frame_may_take() {
    assert_eq!(missing_frame_limits(FULL_CONFIG), [None; 2]);
    assert_eq!(missing_frame_limits(&with_node("missing_frame_limit 5")), [Some(5); 2]);
    assert_eq!(
        refusal(&with_node("missing_frame_limit 0")),
        "node missing_frame_limit = \"0\": expected an integer from 1 to 255"
    );
}

#[test]
fn each_example_station_gives_a_link_up_after_20_polls_with_a_frame_missing() {
    let kz2x = include_str!("../../../docs/stationd/stations/kz2x/packetd.kdl");
    assert_eq!(missing_frame_limits(kz2x), [Some(20); 4]);
    let n7lem = include_str!("../../../docs/packetd/stations/n7lem-1/packetd.kdl");
    assert_eq!(missing_frame_limits(n7lem), [Some(20); 1]);
}

#[test]
fn what_restarts_the_retry_count_is_true_or_false_and_not_a_ports_to_say() {
    assert_eq!(
        refusal(&with_node("n2_restarts_on_progress 1")),
        "node n2_restarts_on_progress = \"1\": expected #true or #false"
    );
    assert_eq!(
        refusal(&config_with_ax25("n2_restarts_on_progress #true")),
        "configuration does not match the schema:\n  \
         line 20: unknown key \"n2_restarts_on_progress\" in port (did you mean \"n2\"?)"
    );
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
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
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
    "DW1LNK" "v22-"
}
"#;
    let cfg = Config::parse(input).unwrap();
    assert_eq!(cfg.peers[&id("N7LEM")], Version::V20);
    assert_eq!(cfg.peers[&id("NJ7P")], Version::V20Plus);
    // The quoted form the doc shows, which a callsign with an SSID
    // wants: the name is what is inside the quotes.
    assert_eq!(cfg.peers[&id("VK2DOT-3")], Version::V22);
    assert_eq!(cfg.peers[&id("DW1LNK")], Version::V22Minus);
}

// --- Zero-port config ---

#[test]
fn zero_ports_rejected() {
    let input = r#"
node {
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
}
modem "tw" {
    address url "http://127.0.0.1:50051"
}
"#;
    let err = Config::parse(input).unwrap_err();
    assert_eq!(err.to_string(), "missing port");
}

#[test]
fn peers_invalid_mode() {
    let input = r#"
node {
}
clients {
    address tcp "127.0.0.1" 50052
}
control {
    address unix "/run/packetd-control/control.sock"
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
    assert_eq!(err.to_string(), "peers N7LEM = \"bogus\": expected v20, v20+, v22, v22-, or auto");
}

#[test]
fn a_timer_takes_a_bare_integer_in_its_unit_or_a_duration_with_units() {
    let cfg = Config::parse(&config_with_ax25(
        "t1 \"2s\"\nt2 \"250ms\"\nt3 \"1m\"\nkill_timeout \"10m\"\nframe_lifetime \"1500ms\"",
    ))
    .unwrap();
    let ax25 = &cfg.ports["vhf"].ax25;
    assert_eq!(
        (ax25.link.t1.get(), ax25.link.t2, ax25.link.t3, ax25.kill_timeout, ax25.frame_lifetime),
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
        .replace("    broadcast_interval 3600\n", "    broadcast_interval \"1h\"\n")
        .replace("    ttl 7\n", "    ttl 7\n    ack_delay \"250ms\"\n")
        .replace("        rtt_interval 30\n", "        rtt_interval \"4m\"\n")
        .replace("    t1 30\n    idle 600\n", "    t1 \"3m\"\n    idle \"1h\"\n");
    let cfg = Config::parse(&text).unwrap();
    let netrom = cfg.netrom.as_ref().unwrap();
    assert_eq!(
        (netrom.broadcast_interval, netrom.ack_delay),
        (Duration::from_secs(3600), Duration::from_millis(250))
    );
    assert_eq!(netrom.inp3.as_ref().unwrap().rtt_interval, Duration::from_secs(240));
    let rose = cfg.rose.as_ref().unwrap();
    assert_eq!(
        (rose.params.t1, rose.params.idle),
        (Duration::from_secs(180), Some(Duration::from_secs(3600)))
    );
}

#[test]
fn a_duration_that_is_not_one_is_refused_by_name() {
    let refused =
        |overrides: &str| Config::parse(&config_with_ax25(overrides)).unwrap_err().to_string();
    assert_eq!(
        [
            refused("t1 \"soon\""),
            refused("t1 \"-2s\""),
            refused("t1 #true"),
            refused("kill_timeout \"10 fortnights\""),
        ],
        [
            "port \"vhf\" t1 = \"soon\": not a duration such as \"24h\" or \"90m\"",
            "port \"vhf\" t1 = \"-2s\": not a duration such as \"24h\" or \"90m\"",
            "port \"vhf\" t1 = \"#true\": expected a duration",
            "port \"vhf\" kill_timeout = \"10 fortnights\": not a duration such as \"24h\" or \"90m\"",
        ]
    );
}

/// The error `text` is refused with, as the operator reads it.
fn refusal(text: &str) -> String {
    Config::parse(text).unwrap_err().to_string()
}

fn unaudited(text: &str) -> String {
    Config::from_kdl(&text.parse().unwrap()).unwrap_err().to_string()
}

#[test]
fn a_stanza_without_its_block_or_its_name_is_refused() {
    assert_eq!(
        unaudited(
            &MINIMAL_CONFIG.replace("clients {\n    address tcp \"127.0.0.1\" 50052\n}", "clients")
        ),
        "clients = \"\": expected a block"
    );
    assert_eq!(
        unaudited(&MINIMAL_CONFIG.replace("port \"vhf\" {", "port {")),
        "port = \"\": expected a value"
    );
}

#[test]
fn an_address_without_its_host_or_port_is_refused() {
    assert_eq!(
        unaudited(&MINIMAL_CONFIG.replace("address tcp \"127.0.0.1\" 50052", "address tcp")),
        "clients address tcp = \"\": expected a host and a port"
    );
    assert_eq!(
        unaudited(
            &MINIMAL_CONFIG.replace("address tcp \"127.0.0.1\" 50052", "address tcp \"127.0.0.1\"")
        ),
        "clients address tcp = \"\": expected a host and a port"
    );
    assert_eq!(
        unaudited(&format!("{MINIMAL_CONFIG}mqtt {{\n    address tcp \"127.0.0.1\"\n}}\n")),
        "mqtt address tcp = \"\": expected a host and a port"
    );
}

#[test]
fn a_port_with_a_bad_modulation_or_timer_is_refused() {
    assert_eq!(
        refusal(&MINIMAL_CONFIG.replace("modulation \"AFSK1200\"", "modulation 1200")),
        "port \"vhf\" modulation = \"1200\": expected a string"
    );
    assert_eq!(
        refusal(&config_with_ax25("t1 -1")),
        "port \"vhf\" t1 = \"-1\": expected an integer from 0 to 18446744073709551615"
    );
}

fn with_uhf(vhf: &str, uhf: &str) -> String {
    let vhf = config_with_ax25(vhf);
    format!(
        "{vhf}
port \"uhf\" {{
    modem \"tw\"
    channel \"70cm\"
    modulation \"G3RUH9600\"
    framing \"HDLC\"
    {uhf}
}}
"
    )
}

#[test]
fn ports_that_name_the_same_switch_are_joined_and_the_summary_lists_them() {
    let config = Config::parse(&with_uhf("switch \"lan\"", "switch \"lan\"")).unwrap();
    assert_eq!(config.ports["vhf"].switch, Some("lan".into()));
    assert_eq!(config.ports["uhf"].switch, Some("lan".into()));
    assert_eq!(config.summary().last().unwrap(), "switch lan: ports vhf, uhf");

    let apart = Config::parse(&with_uhf("", "")).unwrap();
    assert_eq!(apart.ports["vhf"].switch, None);
    assert!(!apart.summary().iter().any(|line| line.starts_with("switch")));
}

#[test]
fn a_port_may_name_a_switch_that_no_other_port_names() {
    let config = Config::parse(&with_uhf("switch \"lan\"", "")).unwrap();
    assert_eq!(config.ports["vhf"].switch, Some("lan".into()));
    assert_eq!(config.ports["uhf"].switch, None);
    assert_eq!(config.summary().last().unwrap(), "switch lan: ports vhf");
}

#[test]
fn a_port_block_has_no_digipeat_to_key() {
    assert_eq!(
        refusal(&with_uhf("", "digipeat_to 1")),
        "configuration does not match the schema:\n  line 28: unknown key \"digipeat_to\" in port \
         (did you mean \"digipeat\"?)"
    );
}

fn both_addresses(text: &str) -> [Hop; 2] {
    [Hop::Ax25(id(text)), Hop::Arngll(Address::parse(text).unwrap())]
}

#[test]
fn a_port_binds_stations_by_their_ax25_and_arngll_addresses() {
    let bound = |keys: &str| Config::parse(&with_uhf("", keys)).unwrap().ports["uhf"].bound.clone();
    assert_eq!(bound(""), []);
    assert_eq!(
        bound("bind \"k1mal-7\" \"W1AW\""),
        [both_addresses("K1MAL-7"), both_addresses("W1AW")].concat()
    );
    assert_eq!(bound("bind \"KZ2X/P\""), [Hop::Arngll(Address::parse("KZ2X/P").unwrap())]);
}

#[test]
fn a_port_binds_only_what_is_an_address() {
    assert_eq!(
        refusal(&with_uhf("", "bind \"K1MAL\" \"W1_AW\"")),
        "port \"uhf\" bind = \"W1_AW\": HAM-64 address has a character outside its alphabet: '_'"
    );
}

#[test]
fn a_station_bound_on_two_ports_of_one_switch_is_refused() {
    assert_eq!(
        refusal(&with_uhf(
            "switch \"lan\"\n    bind \"W1AW\" \"K1MAL-7\"",
            "switch \"lan\"\n    bind \"K1MAL-7\""
        )),
        "port \"vhf\" bind = \"K1MAL-7\": port \"uhf\" of switch \"lan\" binds it too, and a \
         station is bound on one port of a switch"
    );
}

#[test]
fn a_station_may_be_bound_on_two_ports_that_share_no_switch() {
    let ports = |vhf: &str, uhf: &str| {
        let bind = "bind \"K1MAL-7\"";
        Config::parse(&with_uhf(&format!("{vhf}\n    {bind}"), &format!("{uhf}\n    {bind}")))
            .unwrap()
            .ports
    };
    for (vhf, uhf) in [("", ""), ("switch \"lan\"", ""), ("switch \"lan\"", "switch \"hills\"")] {
        let ports = ports(vhf, uhf);
        assert_eq!(ports["vhf"].bound, both_addresses("K1MAL-7"));
        assert_eq!(ports["uhf"].bound, both_addresses("K1MAL-7"));
    }
}

fn with_a_switch_block(keys: &str) -> String {
    let ports = with_uhf("switch \"lan\"", "switch \"lan\"");
    format!("{ports}switch \"lan\" {{\n{keys}\n}}\n")
}

fn tree_of(keys: &str) -> Option<SpanningTree> {
    Config::parse(&with_a_switch_block(keys)).unwrap().spanning_trees.get("lan").copied()
}

#[test]
fn a_switch_keeps_a_spanning_tree_only_when_its_block_turns_the_tree_on() {
    let ports = with_uhf("switch \"lan\"", "switch \"lan\"");
    assert!(Config::parse(&ports).unwrap().spanning_trees.is_empty());
    assert_eq!(tree_of(""), None);
    assert_eq!(tree_of("spanning_tree #false"), None);
    assert_eq!(tree_of("priority 1"), None);
}

#[test]
fn a_spanning_tree_has_priority_128_unless_the_block_says() {
    assert_eq!(tree_of("spanning_tree #true"), Some(SpanningTree { priority: 128 }));
    assert_eq!(tree_of("spanning_tree #true\npriority 0"), Some(SpanningTree { priority: 0 }));
}

#[test]
fn the_summary_says_the_priority_of_a_switch_whose_tree_is_on() {
    let last =
        |keys| Config::parse(&with_a_switch_block(keys)).unwrap().summary().last().unwrap().clone();
    assert_eq!(last("priority 1"), "switch lan: ports vhf, uhf");
    assert_eq!(
        last("spanning_tree #true"),
        "switch lan: ports vhf, uhf; spanning tree, priority 128"
    );
}

#[test]
fn a_switch_block_with_a_hello_key_is_refused() {
    assert_eq!(
        refusal(&with_a_switch_block("hello \"1m\"")),
        "configuration does not match the schema:\n  line 31: unknown key \"hello\" in switch"
    );
}

#[test]
fn a_priority_that_is_not_from_0_to_255_is_refused() {
    assert_eq!(
        refusal(&with_a_switch_block("priority 256")),
        "switch \"lan\" priority = \"256\": expected an integer from 0 to 255"
    );
}

#[test]
fn a_switch_block_that_no_port_names_or_that_comes_twice_is_refused() {
    let one = with_a_switch_block("");
    assert_eq!(
        refusal(&format!("{one}switch \"wan\" {{\n}}\n")),
        "switch = \"wan\": no port names this switch"
    );
    assert_eq!(
        refusal(&format!("{one}switch \"lan\" {{\n}}\n")),
        "switch = \"lan\": duplicate switch name"
    );
}

fn on_network(netid: u16) -> String {
    format!("switch \"lan\"\n    arngll {{\n        netid {netid}\n    }}")
}

#[test]
fn ports_of_one_switch_on_different_arngll_networks_are_refused() {
    assert_eq!(
        refusal(&with_uhf(&on_network(4919), &on_network(7))),
        "port \"uhf\" arngll netid = \"7\": port \"vhf\" of switch \"lan\" has netid 4919, \
         and the ports of a switch are on one network"
    );
    assert_eq!(
        refusal(&with_uhf(&on_network(4919), "switch \"lan\"")),
        "port \"uhf\" arngll netid = \"0\": port \"vhf\" of switch \"lan\" has netid 4919, \
         and the ports of a switch are on one network"
    );
}

#[test]
fn ports_of_one_switch_on_the_same_arngll_network_are_joined() {
    let config = Config::parse(&with_uhf(&on_network(7), &on_network(7))).unwrap();
    let seven = protocol::arngll::NetworkId::new(7);
    assert_eq!(config.ports["vhf"].arngll.netid, seven);
    assert_eq!(config.ports["uhf"].arngll.netid, seven);
}

#[test]
fn ports_that_share_no_switch_may_be_on_different_arngll_networks() {
    let apart = |netid: u16| format!("arngll {{\n        netid {netid}\n    }}");
    let config = Config::parse(&with_uhf(&apart(4919), &apart(7))).unwrap();
    assert_eq!(config.ports["vhf"].arngll.netid, protocol::arngll::NetworkId::new(4919));
    assert_eq!(config.ports["uhf"].arngll.netid, protocol::arngll::NetworkId::new(7));
}

#[test]
fn a_port_repeats_every_frame_ui_frames_only_or_none() {
    let digipeat =
        |line: &str| Config::parse(&config_with_ax25(line)).unwrap().ports["vhf"].digipeat;
    assert_eq!(digipeat(""), Digipeat::On);
    assert_eq!(digipeat("digipeat \"on\""), Digipeat::On);
    assert_eq!(digipeat("digipeat \"ui_only\""), Digipeat::UiOnly);
    assert_eq!(digipeat("digipeat \"off\""), Digipeat::Off);
    assert_eq!(
        refusal(&config_with_ax25("digipeat \"sometimes\"")),
        "port \"vhf\" digipeat = \"sometimes\": unknown value"
    );
    assert_eq!(
        refusal(&config_with_ax25("digipeat #false")),
        "port \"vhf\" digipeat = \"#false\": expected a string"
    );
}

#[test]
fn a_port_preempts_as_it_says_and_not_unless_it_says() {
    use protocol::ax25::preempt::Preempt;
    for (line, want) in [
        ("digipeat_preempt \"mark\"", Some(Preempt::Mark)),
        ("digipeat_preempt \"drop\"", Some(Preempt::Drop)),
        ("", None),
    ] {
        let cfg = Config::parse(&config_with_ax25(line)).unwrap();
        assert_eq!(cfg.ports["vhf"].digipeat_preempt, want, "{line}");
    }
}

#[test]
fn a_port_names_its_n_n_aliases_and_the_hops_it_honors() {
    use protocol::ax25::n_n::{Alias, Kind};
    let cfg = Config::parse(&config_with_ax25(
        "digipeat_trace \"WIDE\" hops=2\n    digipeat_flood \"temp\" hops=3\n    digipeat_trace \"TRACE\" hops=7",
    ))
    .unwrap();
    assert_eq!(
        cfg.ports["vhf"].digipeat_n_n,
        vec![
            Alias::new("WIDE", 2, Kind::Trace).unwrap(),
            Alias::new("TEMP", 3, Kind::Flood).unwrap(),
            Alias::new("TRACE", 7, Kind::Trace).unwrap(),
        ]
    );
    assert_eq!(Config::parse(&config_with_ax25("")).unwrap().ports["vhf"].digipeat_n_n, vec![]);
}

#[test]
fn a_bad_n_n_alias_is_refused() {
    assert_eq!(
        unaudited(&config_with_ax25("digipeat_trace hops=2")),
        "port \"vhf\" digipeat_trace = \"\": expected a value"
    );
    for (line, refused) in [
        ("digipeat_trace \"WIDE\"", "port \"vhf\" digipeat_trace hops = \"\": expected hops=1..=7"),
        (
            "digipeat_flood \"TEMP\" hops=\"2\"",
            "port \"vhf\" digipeat_flood hops = \"2\": expected an integer",
        ),
        (
            "digipeat_trace \"WIDE\" hops=8",
            "port \"vhf\" digipeat_trace hops = \"8\": expected an integer from 1 to 7",
        ),
        (
            "digipeat_trace \"WIDE\" hops=300",
            "port \"vhf\" digipeat_trace hops = \"300\": expected an integer from 1 to 7",
        ),
        (
            "digipeat_flood \"WIDEST\" hops=2",
            "port \"vhf\" digipeat_flood = \"WIDEST\": WIDEST leaves no room for n: an n-N alias is at most 5 characters",
        ),
        (
            "digipeat_trace \"WIDE\" hops=2\n    digipeat_flood \"wide\" hops=1",
            "port \"vhf\" digipeat_flood = \"wide\": WIDE is named twice",
        ),
    ] {
        assert_eq!(refusal(&config_with_ax25(line)), refused, "{line}");
    }
}

#[test]
fn a_port_sets_its_xid_retries() {
    let cfg = Config::parse(&config_with_ax25("xid_retries 4")).unwrap();
    assert_eq!(cfg.ports["vhf"].ax25.link.xid_retries, 4);
}

#[test]
fn a_port_broadcasts_every_node_or_the_stations_own() {
    let broadcast = |line: &str| {
        let cfg = Config::parse(&config_with_ax25(&format!("netrom {{ {line}; }}"))).unwrap();
        cfg.ports["vhf"].netrom.as_ref().expect("NET/ROM is on").broadcast
    };
    assert_eq!(broadcast("enabled #true"), Broadcast::All);
    assert_eq!(broadcast("broadcast \"all\""), Broadcast::All);
    assert_eq!(broadcast("broadcast \"own\""), Broadcast::Own);
    assert_eq!(
        refusal(&config_with_ax25("netrom { broadcast \"none\"; }")),
        "port \"vhf\" netrom broadcast = \"none\": expected \"all\" or \"own\""
    );
}

#[test]
fn a_ports_netrom_and_arngll_blocks_may_be_empty_or_turn_netrom_off() {
    let cfg = Config::parse(&config_with_ax25("netrom\n    arngll")).unwrap();
    assert_eq!(cfg.ports["vhf"].netrom, Some(PortNetrom::default()));
    assert_eq!(cfg.ports["vhf"].arngll, PortArngll::default());

    let cfg = Config::parse(&config_with_ax25("netrom { enabled #false; }")).unwrap();
    assert_eq!(cfg.ports["vhf"].netrom, None);
    assert_eq!(
        refusal(&config_with_ax25("arngll { network_name \"SEVENTEEN-LETTERS\"; }")),
        "port \"vhf\" arngll network_name = \"SEVENTEEN-LETTERS\": at most 16 bytes"
    );
}

#[test]
fn arngll_security_takes_every_mic_length_and_refuses_others() {
    let mic = |length: &str| {
        Config::parse(&port_with(&format!(
            "modulation \"AFSK1200\"\n    framing \"HDLC\"\n    arngll {{ security {{ mic {length}; counter_file \"c\" }} }}"
        )))
    };
    let length = |length: &str| mic(length).unwrap().ports["axip"].arngll.security.clone().unwrap();
    assert_eq!(length("4").mic, protocol::arngll::MicLen::Octets4);
    assert_eq!(length("16").mic, protocol::arngll::MicLen::Octets16);
    assert_eq!(length("16").send_key, None);
    assert_eq!(
        mic("5").unwrap_err().to_string(),
        "port \"axip\" arngll security mic = \"5\": expected 4, 8, 12 or 16 octets"
    );
}

#[test]
fn an_arngll_key_names_a_good_peer_or_index_and_not_both() {
    let with = |key: &str| {
        refusal(&port_with(&format!(
            "modulation \"AFSK1200\"\n    framing \"HDLC\"\n    arngll {{ security {{ counter_file \"c\"; {key} }} }}"
        )))
    };
    assert_eq!(
        with(r#"key peer="VK3XX-1-TOOLONG" "000102030405060708090a0b0c0d0e0f""#),
        "port \"axip\" arngll security key peer = \"VK3XX-1-TOOLONG\": callsign exceeds 12 ARNCE characters"
    );
    assert_eq!(
        with(r#"key index=256 "000102030405060708090a0b0c0d0e0f""#),
        "port \"axip\" arngll security key index = \"256\": expected an integer from 0 to 255"
    );
}

#[test]
fn a_peers_block_may_be_empty_and_names_good_addresses() {
    let cfg = Config::parse(&format!("{MINIMAL_CONFIG}peers\n")).unwrap();
    assert_eq!(cfg.peers, BTreeMap::new());
    assert_eq!(
        refusal(&format!("{MINIMAL_CONFIG}peers {{\n    \"TOOLONG7\" \"v22\"\n}}\n")),
        "peers address = \"TOOLONG7\": callsign base too long (max 6 characters): TOOLONG7"
    );
}

#[test]
fn a_rose_stanza_with_a_bad_window_is_refused() {
    let rose = |body: &str| refusal(&format!("{MINIMAL_CONFIG}rose {{\n    {body}\n}}\n"));
    assert_eq!(rose("window 8"), "rose window = \"8\": expected an integer from 1 to 7");
}

#[test]
fn the_netrom_stanza_sets_its_paclen_and_n2() {
    let cfg =
        Config::parse(&FULL_CONFIG.replace("    ttl 7\n", "    ttl 7\n    paclen 200\n    n2 8\n"))
            .unwrap();
    let netrom = cfg.netrom.unwrap();
    assert_eq!((netrom.paclen.get(), netrom.n2), (200, 8));
}

#[test]
fn a_netrom_stanza_with_a_bad_quality_is_refused() {
    let with = |from: &str, to: &str| refusal(&FULL_CONFIG.replace(from, to));
    assert_eq!(with("    quality 200\n", ""), "missing netrom quality");
    assert_eq!(
        with("    quality 200\n", "    quality \"high\"\n"),
        "netrom quality = \"high\": expected an integer"
    );
    assert_eq!(with("    broadcast_interval 3600\n", ""), "missing netrom broadcast_interval");
    assert_eq!(
        unaudited(
            &FULL_CONFIG.replace("    broadcast_interval 3600\n", "    broadcast_interval\n")
        ),
        "netrom broadcast_interval = \"\": expected a duration"
    );
}

#[test]
fn a_port_may_have_a_broadcast_interval_of_its_own() {
    let interval = |line: &str| {
        let cfg = Config::parse(&config_with_ax25(&format!("netrom {{ {line}; }}"))).unwrap();
        cfg.ports["vhf"].netrom.as_ref().expect("NET/ROM is on").broadcast_interval
    };
    assert_eq!(interval("quality 10"), None);
    assert_eq!(interval("broadcast_interval 90"), Some(Duration::from_secs(90)));
    assert_eq!(interval("broadcast_interval \"5m\""), Some(Duration::from_secs(300)));
}

#[test]
fn a_ports_broadcast_interval_that_is_zero_or_no_duration_is_refused_as_the_nodes_is() {
    for (value, why) in [
        ("0", "\"0\": must be greater than zero"),
        ("\"0s\"", "\"0\": must be greater than zero"),
        ("\"soon\"", "\"soon\": not a duration such as \"24h\" or \"90m\""),
        ("#true", "\"#true\": expected a duration"),
    ] {
        let of_the_node = refusal(&with_interval("broadcast_interval", value));
        assert_eq!(of_the_node, format!("netrom broadcast_interval = {why}"));
        let line = format!("netrom {{ broadcast_interval {value}; }}");
        let of_the_port = refusal(&config_with_ax25(&line));
        assert_eq!(of_the_port, format!("port \"vhf\" netrom broadcast_interval = {why}"));
    }
}

#[test]
fn an_inp3_block_may_be_empty_and_sets_its_rtt_retries() {
    let with = |inp3: &str| {
        Config::parse(
            &FULL_CONFIG
                .replace("    inp3 {\n        max_hops 3\n        rtt_interval 30\n    }\n", inp3),
        )
        .unwrap()
        .netrom
        .unwrap()
        .inp3
        .unwrap()
    };
    assert_eq!(with("    inp3\n"), Inp3Config::default());
    assert_eq!(
        with("    inp3 {\n        rtt_retries 5\n    }\n"),
        Inp3Config { rtt_retries: 5, ..Inp3Config::default() }
    );
}

fn with_interval(key: &str, value: &str) -> String {
    let (line, stated) = match key {
        "broadcast_interval" => ("    broadcast_interval 3600\n", format!("    {key} {value}\n")),
        _ => ("        max_hops 3\n", format!("        max_hops 3\n        {key} {value}\n")),
    };
    assert!(FULL_CONFIG.contains(line));
    FULL_CONFIG.replace(line, &stated)
}

#[test]
fn a_netrom_or_inp3_interval_of_zero_is_refused() {
    for (key, refused) in [
        ("broadcast_interval", "netrom broadcast_interval = \"0\": must be greater than zero"),
        ("negative_delay", "netrom inp3 negative_delay = \"0\": must be greater than zero"),
        ("positive_delay", "netrom inp3 positive_delay = \"0\": must be greater than zero"),
        ("rif_interval", "netrom inp3 rif_interval = \"0\": must be greater than zero"),
    ] {
        for zero in ["0", "\"0s\""] {
            assert_eq!(refusal(&with_interval(key, zero)), refused);
        }
    }
}

#[test]
fn a_netrom_or_inp3_interval_may_be_as_short_as_a_nanosecond() {
    let intervals = |key| {
        let netrom = Config::parse(&with_interval(key, "\"1ns\"")).unwrap().netrom.unwrap();
        let inp3 = netrom.inp3.unwrap();
        [netrom.broadcast_interval, inp3.negative_delay, inp3.positive_delay, inp3.rif_interval]
    };
    let shortest = Duration::from_nanos(1);
    let [hour, ten, five_minutes] = [3600, 10, 300].map(Duration::from_secs);
    assert_eq!(intervals("broadcast_interval"), [shortest, ten, five_minutes, hour]);
    assert_eq!(intervals("negative_delay"), [hour, shortest, five_minutes, hour]);
    assert_eq!(intervals("positive_delay"), [hour, ten, shortest, hour]);
    assert_eq!(intervals("rif_interval"), [hour, ten, five_minutes, shortest]);
}

#[test]
fn a_refused_node_is_quoted_as_written_without_the_text_around_it() {
    assert_eq!(
        refusal(&config_with_ax25("netrom { enabled \"no\"; }")),
        "port \"vhf\" netrom enabled = \"no\": expected #true or #false"
    );
    assert_eq!(
        refusal(&port_with(
            "modulation \"AFSK1200\"\n    framing \"HDLC\"\n    arngll { security { counter_file \"c\"; key \"000102030405060708090a0b0c0d0e0f\"; } }"
        )),
        "port \"axip\" arngll security key = \"key \\\"000102030405060708090a0b0c0d0e0f\\\"\": a key names a peer= or an index=, and not both"
    );
    assert_eq!(
        refusal(&MINIMAL_CONFIG.replace("framing \"HDLC\"\n}", "framing \"HDLC\" \"FX25\"; }")),
        "port \"vhf\" framing = \"framing \\\"HDLC\\\" \\\"FX25\\\"\": one value: a port transmits one way, and hears every way its modem does"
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

/// The port a ROSE switch puts calls through to its users on (W2VY,
/// USERPORT), named as the ports are; none when unset.
#[test]
fn a_rose_switch_puts_calls_through_to_users_on_the_port_it_names() {
    let rose = |lines: &str| format!("{MINIMAL_CONFIG}rose {{\n{lines}}}\n");
    let user_access = |lines: &str| Config::parse(&rose(lines)).unwrap().rose.unwrap().user_access;
    assert_eq!(user_access(""), Some(UserAccess { port: None, link_resets: true }));
    assert_eq!(
        user_access("    user_port \"vhf\"\n"),
        Some(UserAccess { port: Some(port::Num::new(1).unwrap()), link_resets: true })
    );
    assert_eq!(
        Config::parse(&rose("    user_port \"uhf\"\n")).unwrap_err().to_string(),
        "rose user_port = \"uhf\": no such port; the ports are \"vhf\""
    );
}

#[test]
fn a_rose_switch_gives_users_access_unless_its_configuration_leaves_that_to_a_client() {
    let rose = |lines: &str| format!("{MINIMAL_CONFIG}rose {{\n{lines}}}\n");
    let user_access = |lines: &str| Config::parse(&rose(lines)).unwrap().rose.unwrap().user_access;
    assert_eq!(user_access(""), Some(UserAccess { port: None, link_resets: true }));
    assert_eq!(
        user_access("    user_access #true\n"),
        Some(UserAccess { port: None, link_resets: true })
    );
    assert_eq!(user_access("    user_access #false\n"), None);
}

#[test]
fn a_rose_switch_resets_its_users_links_unless_its_configuration_says_not_to() {
    let rose = |lines: &str| format!("{MINIMAL_CONFIG}rose {{\n{lines}}}\n");
    let user_access = |lines: &str| Config::parse(&rose(lines)).unwrap().rose.unwrap().user_access;
    let access = |link_resets| Some(UserAccess { port: None, link_resets });
    assert_eq!(user_access("    user_link_resets #true\n"), access(true));
    assert_eq!(user_access("    user_link_resets #false\n"), access(false));
}

#[test]
fn a_user_link_resets_with_user_access_left_to_a_client_is_refused() {
    let both = "rose {\n    user_access #false\n    user_link_resets #false\n}\n";
    assert_eq!(
        refusal(&format!("{MINIMAL_CONFIG}{both}")),
        "rose user_link_resets = \"#false\": user_access #false leaves ROSE users to a client, \
         and packetd resets no link of theirs"
    );
}

#[test]
fn a_user_access_that_is_not_true_or_false_is_refused() {
    assert_eq!(
        refusal(&format!("{MINIMAL_CONFIG}rose {{\n    user_access \"no\"\n}}\n")),
        "rose user_access = \"no\": expected #true or #false"
    );
}

#[test]
fn a_user_port_with_user_access_left_to_a_client_is_refused() {
    let both = "rose {\n    user_access #false\n    user_port \"vhf\"\n}\n";
    assert_eq!(
        refusal(&format!("{MINIMAL_CONFIG}{both}")),
        "rose user_port = \"vhf\": user_access #false leaves ROSE users to a client, \
         and packetd puts no call through to one"
    );
}

#[test]
fn kz2x_is_a_configuration() {
    let config =
        Config::parse(include_str!("../../../docs/stationd/stations/kz2x/packetd.kdl")).unwrap();
    assert_eq!(config.modems.keys().collect::<Vec<_>>(), ["ipmodemd", "tw"]);
    assert_eq!(
        config.ports.keys().map(ToString::to_string).collect::<Vec<_>>(),
        ["inet", "loopback", "vhf0", "vhf1"]
    );
}

#[test]
fn a_port_whose_name_is_not_one_is_refused() {
    for (name, why) in [
        ("v hf", "a port name has a character outside A-Z, a-z, 0-9, - and _: ' '"),
        ("vhf$", "a port name has a character outside A-Z, a-z, 0-9, - and _: '$'"),
        ("", "a port name is empty"),
    ] {
        let err = Config::parse(&on_modems(&format!(
            r#"
port "{name}" {{
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}}
"#
        )))
        .unwrap_err();
        assert_eq!(err.to_string(), format!("port = \"{name}\": {why}"));
    }
}

#[test]
fn the_schema_refuses_a_file_before_the_parser_reads_it() {
    let mismatch = |problem: &str| format!("configuration does not match the schema:\n  {problem}");
    assert_eq!(
        refusal(&config_with_ax25("dama_slave note=\"x\" {\n    }")),
        mismatch("line 20: \"dama_slave\" in port takes no properties, got \"note\"")
    );
    assert_eq!(
        refusal(
            &MINIMAL_CONFIG.replace("clients {\n    address tcp \"127.0.0.1\" 50052\n}", "clients")
        ),
        mismatch("line 4: \"clients\" at the top level takes a block")
    );
    assert_eq!(
        refusal(&MINIMAL_CONFIG.replace("port \"vhf\" {", "port {")),
        mismatch("line 15: \"port\" at the top level takes 1 value, got 0")
    );
    assert_eq!(
        refusal(&format!("{MINIMAL_CONFIG}mqtt {{\n    address unix \"/run/mqtt.sock\"\n}}\n")),
        mismatch("line 22: unknown address kind \"unix\" in mqtt; a mqtt address is tcp")
    );
    assert_eq!(
        refusal(&config_with_ax25("digipeat_trace hops=2")),
        mismatch("line 20: \"digipeat_trace\" in port takes 1 value, got 0")
    );
}

#[test]
fn an_identity_or_a_route_in_the_file_is_refused() {
    let unknown = |line: u32, key: &str, block: &str| {
        format!(
            "configuration does not match the schema:\n  line {line}: unknown key \"{key}\" in {block}"
        )
    };
    let node =
        |lines: &str| refusal(&MINIMAL_CONFIG.replace("node {\n", &format!("node {{\n{lines}")));
    let rose = |line: &str| refusal(&format!("{MINIMAL_CONFIG}rose {{\n    {line}\n}}\n"));
    let netrom = |line: &str| {
        refusal(&FULL_CONFIG.replace("    ttl 7\n", &format!("    ttl 7\n    {line}\n")))
    };
    assert_eq!(node("    callsign \"VK3XX\"\n"), unknown(3, "callsign", "node"));
    assert_eq!(node("    hamaddr \"VK3XX\"\n"), unknown(3, "hamaddr", "node"));
    assert_eq!(node("    alias \"RELAY\"\n"), unknown(3, "alias", "node"));
    assert_eq!(refusal(&config_with_ax25("callsign \"VK3XX-1\"")), unknown(20, "callsign", "port"));
    assert_eq!(refusal(&config_with_ax25("hamaddr \"VK3XX-1\"")), unknown(20, "hamaddr", "port"));
    assert_eq!(
        refusal(&config_with_ax25("digipeat_aliases \"RELAY\"")),
        unknown(20, "digipeat_aliases", "port") + " (did you mean \"digipeat\"?)"
    );
    assert_eq!(rose("address \"2080931214\""), unknown(22, "address", "rose"));
    assert_eq!(rose("route \"2080\" via=\"VK2RZA\" port=\"vhf\""), unknown(22, "route", "rose"));
    assert_eq!(rose("coverage \"2080931215\""), unknown(22, "coverage", "rose"));
    assert_eq!(netrom("callsign \"VK3XX-1\""), unknown(52, "callsign", "netrom"));
    assert_eq!(netrom("route \"VK2RZA\" port=\"vhf\" quality=200"), unknown(52, "route", "netrom"));
}

#[test]
fn a_value_of_the_wrong_type_is_refused_not_ignored() {
    assert_eq!(
        Config::parse(&MINIMAL_CONFIG.replace("node {\n}", "node {\n    max_links \"many\"\n}"))
            .unwrap_err()
            .to_string(),
        "node max_links = \"many\": expected an integer"
    );
    assert_eq!(
        Config::parse(&config_with_ax25("digipeat 5")).unwrap_err().to_string(),
        "port \"vhf\" digipeat = \"5\": expected a string"
    );
}

#[test]
fn a_timer_is_whole_seconds_or_a_span_with_units() {
    let t1 = |text: &str| {
        Config::parse(&config_with_ax25(text)).map(|c| c.ports["vhf"].ax25.link.t1.get())
    };
    assert_eq!(t1("t1 4"), Ok(Duration::from_secs(4)));
    assert_eq!(t1("t1 \"3500ms\""), Ok(Duration::from_millis(3500)));
    assert_eq!(
        t1("t1 \"soon\"").map_err(|e| e.to_string()),
        Err("port \"vhf\" t1 = \"soon\": not a duration such as \"24h\" or \"90m\"".to_owned())
    );
}
