// SPDX-License-Identifier: ISC

use super::*;

fn parse_station_config(doc: &KdlDocument) -> Result<crate::Config, ConfigError> {
    super::parse_station_config(doc, "/nonexistent/station.kdl".into())
}

#[test]
fn a_document_without_a_station_is_refused() {
    let doc: KdlDocument = "".parse().unwrap();
    assert_eq!(
        parse_station_config(&doc).unwrap_err().to_string(),
        crate::ConfigError::Missing("station.id".to_string()).to_string()
    );
}

#[test]
fn a_station_without_an_id_is_refused() {
    let doc: KdlDocument = "station { ctext \"hi\" }".parse().unwrap();
    assert_eq!(
        parse_station_config(&doc).unwrap_err().to_string(),
        crate::ConfigError::Missing("station.id".to_string()).to_string()
    );
}

#[test]
fn the_station_stanza_takes_a_source_for_links_this_node_places() {
    let doc: KdlDocument = "station {\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n}\nservices {\n    node {\n        address ax25 \"N7LEM-5\"\n    }\n}\n"
            .parse()
            .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    assert_eq!(cfg.station.id, "N7LEM".parse::<station::Id>().unwrap());
    let node = cfg.services.unwrap().node.unwrap();
    assert_eq!(node.ax25[0].id, "N7LEM-5".parse::<station::Id>().unwrap());
}

#[test]
fn a_station_with_no_link_source_leaves_it_unset() {
    let doc: KdlDocument =
        "station {\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n}\n"
            .parse()
            .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    assert!(cfg.services.is_none_or(|svc| svc.node.is_none()));
}

#[test]
fn a_convers_host_is_one_word_of_at_most_ten_characters() {
    let read = |host: &str| {
        let doc: KdlDocument = format!(
            "station {{ id \"KZ2X\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\nservices {{\n    convers {{\n        host \"{host}\"\n    }}\n}}\n"
        )
        .parse()
        .unwrap();
        parse_station_config(&doc)
    };
    let host = read("newington").unwrap().services.unwrap().convers.unwrap().host;
    assert_eq!(host.map(|host| host.to_string()), Some("newington".to_owned()));
    assert_eq!(
        read("kz2x lab").unwrap_err().to_string(),
        "invalid value for services.convers.host: 'kz2x lab' (must be one word of at most 10 characters)"
    );
    assert_eq!(
        read("newington-ct").unwrap_err().to_string(),
        "invalid value for services.convers.host: 'newington-ct' (must be one word of at most 10 characters)"
    );
    assert_eq!(
        read("").unwrap_err().to_string(),
        "invalid value for services.convers.host: '' (must be one word of at most 10 characters)"
    );
}

/// Naming packetd is what attaches the station to it.
#[test]
fn the_tnc_section_says_where_packetd_is() {
    let doc: KdlDocument =
        "tnc {\n    address url \"http://127.0.0.1:9100\"\n}\nstation { id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }\n"
            .parse()
            .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    assert_eq!(
        cfg.tnc,
        Some(crate::TncConfig {
            control: None,
            descriptors: None,
            address: "http://127.0.0.1:9100".parse::<urf::dial::Address>().unwrap()
        })
    );
    assert_eq!(value_error("tnc { }"), "missing tnc.address");
}

#[test]
fn the_tnc_section_says_where_packetd_is_controlled() {
    let cfg = accept(
        r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
tnc {
    control unix "/run/packetd-control/control.sock"
    address unix "/run/packetd/client.sock"
}
"#,
    );
    let control = cfg.tnc.unwrap().control;
    assert_eq!(control, Some("/run/packetd-control/control.sock".parse().unwrap()));
    let over_tcp =
        r#"tnc { control url "http://127.0.0.1:1"; address unix "/run/packetd/client.sock" }"#;
    assert_eq!(
        parse(over_tcp).unwrap_err().to_string(),
        "configuration does not match the schema:\n  line 1: unknown address kind \"url\" in tnc; a control address is unix"
    );
}

#[test]
fn the_tnc_section_says_where_packetd_passes_descriptors() {
    let cfg = accept(
        r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
tnc {
    address unix "/run/packetd/client.sock"
    descriptors unix "/run/packetd/descriptors.sock"
}
"#,
    );
    let descriptors = cfg.tnc.unwrap().descriptors;
    assert_eq!(descriptors, Some("/run/packetd/descriptors.sock".parse().unwrap()));
    assert_eq!(
        parse(r#"tnc { descriptors url "http://127.0.0.1:1"; address unix "/run/s.sock" }"#)
            .unwrap_err()
            .to_string(),
        "configuration does not match the schema:\n  line 1: unknown address kind \"url\" in tnc; a descriptors address is unix"
    );
}

#[test]
fn a_tnc_address_that_is_not_an_endpoint_is_a_configuration_error() {
    let doc: KdlDocument =
        "tnc {\n    address url \"not an endpoint\"\n}\nstation { id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }\n"
            .parse()
            .unwrap();
    assert_eq!(
        parse_station_config(&doc).unwrap_err().to_string(),
        "invalid value for tnc.address: 'not an endpoint' (invalid uri character)"
    );
}

/// A station that names no packetd is unattached, which is valid and
/// not an error.
#[test]
fn a_config_with_no_tnc_section_is_unattached() {
    let doc: KdlDocument =
        "station {\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n}\n"
            .parse()
            .unwrap();
    assert_eq!(parse_station_config(&doc).unwrap().tnc, None);
}

/// A `tnc` section without an address asks for packetd without saying
/// where it is.
#[test]
fn a_tnc_section_without_an_address_is_rejected() {
    let doc: KdlDocument =
        "tnc {\n    \n}\nstation { id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }\n".parse().unwrap();
    assert_eq!(
        parse_station_config(&doc).unwrap_err().to_string(),
        "missing required parameter: tnc.address"
    );
}

/// An `ftp` block with no `port` or `tcp` node yields no FTP
/// service — the parser proves every service has a binding, so
/// interior code may index `tcp[0]`.
#[test]
fn ftp_block_without_binding_is_rejected() {
    let doc: KdlDocument = r#"
services {
    bbs {
        ftp {
            passive_ports 60000 60100
        }
    }
}
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    assert_eq!(cfg.mail().unwrap().listeners.ftp, None);
}

/// A well-formed `ftp` block parses to the exact address and
/// passive range.
#[test]
fn ftp_block_with_binding_parses() {
    let doc: KdlDocument = r#"
services {
    bbs {
        ftp {
            address tcp "127.0.0.1" 8021
            passive_ports 60000 60100
        }
    }
}
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    let ftp = cfg.services.unwrap().bbs.unwrap().listeners.ftp.unwrap();
    assert_eq!(ftp.tcp[0].addr, "127.0.0.1:8021".parse().unwrap());
    assert_eq!(first_and_last(ftp.passive_ports), (60000, 60100));
}

/// `host_key` under `ssh` names the persistent host key file.
#[test]
fn ssh_host_key_parses() {
    let doc: KdlDocument = r#"
services {
    ssh {
        address tcp "127.0.0.1" 8022
        host_key "/etc/stationd/ssh_host_key"
    }
}
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    let ssh = cfg.services.unwrap().ssh.unwrap();
    assert_eq!(ssh.host_key.as_deref(), Some(std::path::Path::new("/etc/stationd/ssh_host_key")));
}

#[test]
fn parse_station_stanza() {
    let doc: KdlDocument = r#"
station {
    id "VK2DOT"
    storage "/var/lib/urf"
    sockets "/run/urf"
}
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    assert_eq!(cfg.station.id.to_string(), "VK2DOT");
}

#[test]
fn the_top_level_holds_the_tls_certificate() {
    let doc: KdlDocument = r#"
station {
    id "N7LEM"
    storage "/var/lib/urf"
    sockets "/run/urf"
}
tls {
    cert_path "/etc/ubbnode/cert.pem"
    key_path "/etc/ubbnode/key.pem"
}
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    assert_eq!(
        cfg.tls,
        Some(crate::Tls::Pem {
            cert: "/etc/ubbnode/cert.pem".into(),
            key: "/etc/ubbnode/key.pem".into()
        })
    );
    assert_eq!(accept("tls { auto_cert #true }").tls, Some(crate::Tls::SelfSigned));
    assert_eq!(
        accept("station { id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }").tls,
        None
    );
    assert_eq!(
        parse("tls { cert_path \"/etc/ubbnode/cert.pem\" }").unwrap_err().to_string(),
        "missing required parameter: tls.key_path"
    );
    assert_eq!(
        parse("tls { cert_path \"c.pem\"; key_path \"k.pem\"; auto_cert #true }")
            .unwrap_err()
            .to_string(),
        "invalid value for tls.auto_cert: '#true' (cert_path and key_path already name a certificate)"
    );
}

#[test]
fn the_bbs_offers_srp_to_its_callers() {
    let doc: KdlDocument = r#"
station {
    id "N7LEM"
    storage "/var/lib/urf"
    sockets "/run/urf"
}
services {
    bbs {
        srp #true
    }
}
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    assert!(cfg.mail().unwrap().srp);
}
#[test]
fn a_station_stanza_names_the_station() {
    let doc: KdlDocument = r#"
station {
    id "N7LEM"
    ctext "Welcome\r"
    info "A node in a shed"
    locator "FN20xx"
    storage "/var/lib/ubbnode"
    sockets "/run/urf"
}
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    assert_eq!(
        cfg.station,
        crate::StationConfig {
            id: "N7LEM".parse::<station::Id>().unwrap(),
            ctext: Some("Welcome\r".into()),
            info: "A node in a shed".into(),
            locator: "FN20xx".into(),
            position: None,
            password_hash: argon2::Params::DEFAULT,
            shutdown_grace: std::time::Duration::from_secs(60),
            idle_limit: IdleLimit::After(Duration::from_secs(300)),
        }
    );
    assert_eq!(cfg.storage.dir, std::path::Path::new("/var/lib/ubbnode"));
}

#[test]
fn a_session_may_be_idle_as_long_as_idle_limit_says_and_five_minutes_unless_it_says() {
    let parsed = |line: &str| {
        crate::testing::parse(&format!(
            "station {{\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n    {line}\n}}\n"
        ))
        .map(|config| config.station.idle_limit)
        .map_err(|refused| refused.to_string())
    };
    let after = |seconds| Ok(IdleLimit::After(Duration::from_secs(seconds)));
    assert_eq!(parsed(""), after(300));
    assert_eq!(parsed("idle_limit \"30m\""), after(1800));
    assert_eq!(parsed("idle_limit 90"), after(90));
    assert_eq!(parsed("idle_limit #null"), Ok(IdleLimit::Never));
    for zero in ["0", "\"0s\""] {
        let written = zero.trim_matches('"');
        assert_eq!(
            parsed(&format!("idle_limit {zero}")),
            Err(format!("invalid value for idle_limit: '{written}' (write #null for no limit)"))
        );
    }
    assert_eq!(
        parsed("idle_limit \"soon\""),
        Err("invalid value for idle_limit: 'soon' \
             (not a duration such as \"24h\" or \"90m\")"
            .to_owned())
    );
}

#[test]
fn a_station_shutting_down_waits_as_long_as_shutdown_grace_says_and_a_minute_unless_it_says() {
    let parsed = |line: &str| {
        let doc: KdlDocument =
            format!("station {{\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n    {line}\n}}\n")
                .parse()
                .unwrap();
        parse_station_config(&doc)
            .map(|cfg| cfg.station.shutdown_grace)
            .map_err(|refused| refused.to_string())
    };
    assert_eq!(parsed(""), Ok(std::time::Duration::from_secs(60)));
    assert_eq!(parsed("shutdown_grace \"5m\""), Ok(std::time::Duration::from_secs(300)));
    assert_eq!(parsed("shutdown_grace 90"), Ok(std::time::Duration::from_secs(90)));
    assert_eq!(parsed("shutdown_grace 0"), Ok(std::time::Duration::ZERO));
    assert_eq!(
        parsed("shutdown_grace \"soon\""),
        Err("invalid value for shutdown_grace: 'soon' \
             (not a duration such as \"24h\" or \"90m\")"
            .to_owned())
    );
}

#[test]
fn the_station_names_the_work_factor_it_hashes_passwords_at() {
    let parsed = |block: &str| {
        let doc: KdlDocument =
            format!("station {{\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n    password_hash {{ {block} }}\n}}\n")
                .parse()
                .unwrap();
        parse_station_config(&doc).map(|cfg| cfg.station.password_hash)
    };
    assert_eq!(
        parsed("memory_kib 8; passes 1; lanes 1").unwrap(),
        argon2::Params::new(8, 1, 1, None).unwrap()
    );
    assert_eq!(parsed("passes 3").unwrap(), argon2::Params::new(19456, 3, 1, None).unwrap());
    assert_eq!(
        parsed("memory_kib 8; lanes 2").unwrap_err().to_string(),
        "invalid value for station.password_hash: 'm=8,t=2,p=2' (memory cost is too small)"
    );
    assert_eq!(
        parsed("passes 0").unwrap_err().to_string(),
        "invalid value for station.password_hash: 'm=19456,t=0,p=1' (time cost is too small)"
    );
}

#[test]
fn the_aprs_service_is_where_the_daemon_serves_the_node() {
    let cfg = accept(
        "station { id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }\nservices { aprs { address url \"http://127.0.0.1:60053\"; icon_file \"/srv/aprs/symbols.png\" } }",
    );
    assert_eq!(
        cfg.aprs(),
        Some(&crate::AprsConfig {
            address: "http://127.0.0.1:60053".parse::<urf::dial::Address>().unwrap(),
            icon_file: Some("/srv/aprs/symbols.png".into()),
        })
    );
    assert_eq!(
        value_error("services { aprs { icon_file \"x\" } }"),
        "missing services.aprs.address"
    );
}

#[test]
fn the_bbs_is_one_mail_service_with_its_settings_and_its_listeners() {
    let cfg = accept(
        r#"
station {
    id "N7LEM"
    storage "/var/lib/urf"
    sockets "/run/urf"
}
services {
    bbs {
        personal_lifetime_days 60
        forward_remote {
            id "VK2DOT"
        }
        address ax25 "N7LEM-1"
        smtp {
            address tcp "127.0.0.1" 2525
        }
    }
}
"#,
    );
    let mail = cfg.mail().unwrap();
    assert_eq!(mail.lifetimes.personal, 60);
    assert_eq!(mail.forward_remotes[0].id.to_string(), "VK2DOT");
    assert_eq!(
        mail.address,
        vec![crate::services::Address::Ax25 {
            id: "N7LEM-1".parse::<station::Id>().unwrap(),
            ports: urf::port::Ports::Every
        }]
    );
    assert_eq!(mail.listeners.smtp.as_ref().unwrap().tcp[0].addr.port(), 2525);
    assert_eq!(parse("services { telnet { address tcp \"*\" 8010 } }").unwrap().mail(), None);
}

#[test]
fn an_address_is_read_by_its_kind() {
    let cfg = accept(
        r#"
station {
    id "N7LEM"
    storage "/var/lib/urf"
    sockets "/run/urf"
}
tnc {
    address unix "/run/packetd/client.sock"
}
services {
    telnet {
        address tcp "127.0.0.1" 8010
        address tcp "*" 8443 { tls { cert "c.pem"; key "k.pem" } }
    }
    node {
        address ax25 "N7LEM-2"
        address tcp "127.0.0.1" 8023
    }
}
"#,
    );
    assert_eq!(
        cfg.tnc.unwrap().address,
        urf::dial::Address::Unix("/run/packetd/client.sock".into())
    );
    let svc = cfg.services.unwrap();
    let telnet = svc.telnet.unwrap();
    assert_eq!(telnet.tcp[0].addr, "127.0.0.1:8010".parse().unwrap());
    assert_eq!(telnet.tcp[1].addr, "[::]:8443".parse().unwrap());
    assert_eq!(
        telnet.tcp[1].tls,
        Some(crate::services::Tls::Own(crate::services::TlsConfig {
            cert: "c.pem".into(),
            key: "k.pem".into()
        }))
    );
    assert_eq!(
        svc.node.unwrap(),
        crate::services::NodeService {
            ax25: vec![crate::services::Ax25Address {
                id: "N7LEM-2".parse::<station::Id>().unwrap(),
                ports: urf::port::Ports::Every
            }],
            alias: None,
            tcp: vec![crate::services::TcpBinding {
                addr: "127.0.0.1:8023".parse().unwrap(),
                tls: None,
            }],
        }
    );
    assert_eq!(
        value_error("tnc { address url \"not an endpoint\" }"),
        "tnc.address = \"not an endpoint\": invalid uri character"
    );
    assert_eq!(
        value_error("services { telnet { address tcp \"not a host\" 1 } }"),
        "address tcp = \"not a host\": expected an IP address or *"
    );
}

#[test]
fn the_node_service_answers_where_its_address_block_says() {
    let cfg =
        parse("services {\n    node {\n        address ax25 \"N7LEM-2\"\n    }\n}\n").unwrap();
    assert_eq!(
        cfg.services.as_ref().unwrap().node,
        Some(crate::services::NodeService {
            ax25: vec![crate::services::Ax25Address {
                id: "N7LEM-2".parse::<station::Id>().unwrap(),
                ports: urf::port::Ports::Every
            }],
            alias: None,
            tcp: Vec::new(),
        })
    );
    assert_eq!(cfg.node_alias(), None);
}

#[test]
fn the_nodes_alias_is_the_netrom_address_in_its_block() {
    let cfg = accept(
        "netrom { id \"N7LEM-3\" }\n\
         services { node { address ax25 \"N7LEM-2\"; address netrom \"lemhub\" } }",
    );
    let alias = netrom::Alias::parse("LEMHUB").unwrap();
    assert_eq!(cfg.node_alias(), Some(&alias));
    let node = cfg.services.unwrap().node.unwrap();
    assert_eq!(node.ax25[0].id, "N7LEM-2".parse::<station::Id>().unwrap());
}

fn refused_node(address: &str) -> String {
    let kdl = format!("netrom {{ id \"N7LEM-3\" }}\nservices {{ node {{ {address} }} }}");
    parse(&kdl).unwrap_err().to_string()
}

#[test]
fn the_nodes_alias_takes_no_quality() {
    assert_eq!(
        refused_node("address netrom \"LEMHUB\" quality=200"),
        "invalid value for address netrom quality: '200' (the node is the NET/ROM node itself, \
         and each neighbor works out what a route to it is worth)"
    );
}

#[test]
fn the_node_has_one_alias() {
    assert_eq!(
        refused_node("address netrom \"LEMHUB\"; address netrom \"LEMTWO\""),
        "invalid value for address netrom: 'LEMTWO' (the node has one alias, and it is LEMHUB)"
    );
}

#[test]
fn an_alias_in_the_netrom_block_is_refused_with_where_it_goes() {
    assert_eq!(
        parse("netrom {\n    id \"N7LEM-3\"\n    alias \"LEMHUB\"\n}\n").unwrap_err().to_string(),
        "configuration does not match the schema:\n  \
         line 3: unknown key \"alias\" in netrom (the node's alias is written in the node's block: \
         services { node { address netrom \"ALIAS\" } })"
    );
}

#[test]
fn the_nodes_alias_needs_a_netrom_block() {
    assert_eq!(
        parse("services { node { address netrom \"LEMHUB\" } }").unwrap_err().to_string(),
        "missing required parameter: netrom, which gives the address that the node's alias \
         LEMHUB stands for"
    );
}

#[test]
fn a_quoted_node_name_is_the_same_key_as_its_bare_spelling() {
    let cfg = parse(
        r#"
"station" {
    "id" "N7LEM"
    "sockets" "/run/urf"
    "storage" "/var/lib/urf"
}
"services" {
    "bbs" {
        "forward_remote" {
            "id" "VK2DOT"
        }
    }
}
"#,
    )
    .unwrap();
    assert_eq!(cfg.station.id.to_string(), "N7LEM");
    let mail = cfg.mail().unwrap();
    assert_eq!(mail.forward_remotes[0].id.to_string(), "VK2DOT");
}

fn value_error(kdl: &str) -> String {
    match parse(kdl) {
        Err(crate::ConfigError::InvalidValue { key, value, reason }) => {
            format!("{key} = {value:?}: {reason}")
        }
        Err(crate::ConfigError::Missing(what)) => format!("missing {what}"),
        Err(other) => panic!("not a value error: {other}"),
        Ok(_) => panic!("accepted: {kdl}"),
    }
}

#[test]
fn a_value_of_the_wrong_type_is_an_error_not_a_default() {
    assert_eq!(value_error("station { id 5 }"), "id = \"5\": expected a string");
    assert_eq!(
        value_error("services { bbs { srp \"yes\" } }"),
        "srp = \"yes\": expected #true or #false"
    );
    assert_eq!(
        value_error("services { bbs { personal_lifetime_days \"lots\" } }"),
        "personal_lifetime_days = \"lots\": expected an integer"
    );
    assert_eq!(
        value_error("station { position \"north\" -122.3 }"),
        "position = \"north\": expected a number"
    );
}

#[test]
fn a_port_is_named_not_numbered() {
    assert_eq!(
        value_error("services { bbs { forward_remote { id \"VK2DOT\"\n ax25 port=2 } } }"),
        "ax25 port = \"2\": expected a string"
    );
}

#[test]
fn a_value_that_does_not_parse_is_an_error() {
    assert_eq!(
        value_error("station { id \"not a call\" }"),
        "id = \"not a call\": not an address: callsign base too long (max 6 characters): \
             not a call"
    );
    assert_eq!(
        value_error("services { bbs { maint { interval \"soon\" } } }"),
        "interval = \"soon\": not a duration such as \"24h\" or \"90m\""
    );
    assert_eq!(
        value_error("services { telnet { address tcp \"not a host\" 8010 } }"),
        "address tcp = \"not a host\": expected an IP address or *"
    );
    assert_eq!(
        value_error("services { telnet { address tcp \"127.0.0.1\" 70000 } }"),
        "address tcp = \"70000\": expected an integer from 0 to 65535"
    );
    assert_eq!(
        value_error("services { bbs { filters { fbb_filter { action \"\" } } } }"),
        "action = \"\": expected a single character"
    );
}

#[test]
fn a_link_names_its_remote_and_a_command_its_program() {
    assert_eq!(value_error("services { chat { link { alias \"X\" } } }"), "missing link.remote");
    assert_eq!(
        value_error("services { spawn \"WX\" { command 7; attach \"pty\" } }"),
        "command in spawn \"WX\" = \"7\": expected a string"
    );
}

#[test]
fn a_bad_binding_is_an_error_and_a_good_one_a_listener() {
    assert_eq!(
        value_error(
            "services { telnet { address tcp \"::1\" 8010 { tls { cert 5; key \"k\" } } } }"
        ),
        "cert = \"5\": expected a string"
    );
    let cfg = parse("services { telnet { address tcp \"::1\" 8010 } }").unwrap();
    assert_eq!(cfg.services.unwrap().telnet.unwrap().tcp[0].addr, "[::1]:8010".parse().unwrap());
}

#[test]
fn a_relay_has_no_setting_that_lets_a_caller_in_unproved() {
    let relay = "services { relay { address tcp \"*\" 8772; authenticate #false } }";
    assert_eq!(
        parse(relay).unwrap_err().to_string(),
        "configuration does not match the schema:\n  line 1: unknown key \"authenticate\" in services > relay"
    );
}

#[test]
fn a_relay_block_that_names_fallback_to_relay_is_refused() {
    let relay = "services { relay { address tcp \"*\" 8772; fallback_to_relay #true } }";
    assert_eq!(
        parse(relay).unwrap_err().to_string(),
        "configuration does not match the schema:\n  line 1: unknown key \"fallback_to_relay\" in services > relay"
    );
}

#[test]
fn the_relay_binds_where_it_is_told() {
    let cfg = parse(
        r#"
services {
    relay {
        address tcp "127.0.0.1" 8772
    }
}
"#,
    )
    .unwrap();
    let relay = cfg.services.unwrap().relay.unwrap();
    assert_eq!(relay.tcp[0].addr, "127.0.0.1:8772".parse().unwrap());

    let cfg = parse("services { relay { address tcp \"*\" 8772 } }").unwrap();
    let relay = cfg.services.unwrap().relay.unwrap();
    assert_eq!(relay.tcp[0].addr, "[::]:8772".parse().unwrap());

    let err = parse("relay { address tcp \"*\" 8772 }").unwrap_err().to_string();
    assert_eq!(
        err,
        "configuration does not match the schema:\n  line 1: unknown key \"relay\" at the top level (services belong under `services`)"
    );
}

#[test]
fn parse_services_with_ports() {
    let doc: KdlDocument = r#"
services {
    telnet {
        address tcp "*" 9000
    }
    http {
        address tcp "*" 9080
    }
}
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    assert_eq!(cfg.services.as_ref().unwrap().telnet.as_ref().unwrap().tcp[0].addr.port(), 9000);
    assert_eq!(cfg.services.as_ref().unwrap().http.as_ref().unwrap().tcp[0].addr.port(), 9080);
}

#[test]
fn the_isp_gateway_is_secured_by_port_unless_told_otherwise() {
    use crate::Security;
    let parse = |isp: &str| {
        let doc: KdlDocument = format!(
            "isp {{\nsmtp_host \"s\"\npop3_host \"p\"\naccount_name \"me\"\n{isp}\n}}\nstation {{ id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}"
        )
        .parse()
        .unwrap();
        parse_station_config(&doc).map(|cfg| {
            let isp = cfg.isp.unwrap();
            (isp.smtp.unwrap().security, isp.pop3.unwrap().security)
        })
    };
    assert_eq!(parse("").unwrap(), (Security::StartTls, Security::StartTls));
    assert_eq!(parse("smtp_port 465\npop3_port 995").unwrap(), (Security::Tls, Security::Tls));
    assert_eq!(
        parse("smtp_port 587\npop3_port 110").unwrap(),
        (Security::StartTls, Security::StartTls)
    );
    assert_eq!(
        parse("smtp_tls \"none\"\npop3_tls \"tls\"").unwrap(),
        (Security::None, Security::Tls)
    );
    assert_eq!(
        parse("smtp_tls \"ssl\"").unwrap_err().to_string(),
        "invalid value for isp > smtp_tls: 'ssl' (\"ssl\" is not one of none, starttls, tls)"
    );
}

#[test]
fn parse_mail_section() {
    let doc: KdlDocument = r#"
services {
    bbs {
        personal_lifetime_days 60
        maint { interval "12h" }
        autofwd {
            enabled #true
            reselect_interval 7200
        }
    }
}
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    let mail = cfg.mail().expect("mail should be Some");
    assert_eq!(mail.lifetimes.personal, 60);
    assert_eq!(mail.maint.as_ref().unwrap().interval, std::time::Duration::from_secs(12 * 3600));
    assert!(mail.autofwd.enabled);
    assert_eq!(mail.autofwd.reselect_interval, Duration::from_secs(7200));
}

#[test]
fn mail_beacons_need_an_interval_and_send_both_kinds_unless_told_otherwise() {
    let parse = |mail: &str| {
        let doc: KdlDocument = format!(
            "station {{ id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\nservices {{ bbs {{\n{mail}\n}} }}"
        )
        .parse()
        .unwrap();
        parse_station_config(&doc).map(|cfg| cfg.mail().unwrap().beacon.clone())
    };
    assert_eq!(parse("").unwrap(), None);
    assert_eq!(
        parse("beacon { every \"30m\"; port \"2m\" \"70cm\"; mail_for #false }").unwrap(),
        Some(crate::MailBeaconConfig {
            every: Duration::from_secs(1800),
            ports: vec![
                "2m".parse::<urf::port::Name>().unwrap(),
                "70cm".parse::<urf::port::Name>().unwrap()
            ],
            headers: true,
            mail_for: false,
        })
    );
    assert!(matches!(
        parse("beacon { }").unwrap_err(),
        ConfigError::Missing(key) if key == "services.bbs.beacon.every"
    ));
    assert!(parse("beacon { every 0 }").is_err());
}

#[test]
fn maintenance_runs_only_where_a_station_asks_for_it() {
    let parse = |mail: &str| {
        let doc: KdlDocument = format!(
            "station {{ id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\nservices {{ bbs {{\n{mail}\n}} }}"
        )
        .parse()
        .unwrap();
        parse_station_config(&doc).map(|cfg| cfg.mail().unwrap().maint.clone())
    };
    assert_eq!(parse("").unwrap(), None, "no maint block, so no maintenance");
    assert_eq!(
        parse("maint { }").unwrap(),
        Some(crate::MaintConfig::default()),
        "an empty maint block runs maintenance on the usual day"
    );
    assert_eq!(
        parse("maint { interval 0 }").unwrap_err().to_string(),
        "invalid value for interval: '0' (an interval of zero never comes round: \
             leave the maint block out to run no maintenance)"
    );
}

#[test]
fn parse_mail_maint_interval_compound_duration() {
    let doc: KdlDocument = r#"
services {
    bbs {
        maint { interval "1d12h" }
    }
}
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    let mail = cfg.mail().expect("mail should be Some");
    assert_eq!(mail.maint.as_ref().unwrap().interval, std::time::Duration::from_secs(36 * 3600));
}

#[test]
fn a_forward_remote_without_an_id_is_refused() {
    let doc: KdlDocument = "services { bbs { forward_remote { to_calls { - \"N7LEM\" } } } }\nstation { id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }"
            .parse()
            .unwrap();
    let err = parse_station_config(&doc).unwrap_err();
    assert!(matches!(&err, ConfigError::Missing(key) if key == "forward_remote.id"), "{err}");
}

#[test]
fn a_forward_remotes_to_call_that_is_not_one_word_is_refused() {
    let doc: KdlDocument = r#"
services {
    bbs {
        forward_remote {
            id "W1AW"
            to_calls {
                - "N7 LEM"
            }
        }
    }
}
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
"#
    .parse()
    .unwrap();
    let err = parse_station_config(&doc).unwrap_err().to_string();
    assert_eq!(err, "invalid value for to_calls: 'N7 LEM' (not an addressee)");
}

#[test]
fn parse_forward_remotes() {
    let doc: KdlDocument = r#"
services {
    bbs {
        forward_remote {
            id "W1AW"
            to_calls {
                - "N7LEM"
                - "VK2DOT"
            }
            fwd_interval 1800
            allow_b1 #true
        }
    }
}
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    let mail = cfg.mail().unwrap();
    assert_eq!(mail.forward_remotes.len(), 1);
    assert_eq!(mail.forward_remotes[0].id.to_string(), "W1AW");
    assert_eq!(mail.forward_remotes[0].to_calls, vec!["N7LEM", "VK2DOT"]);
    assert_eq!(mail.forward_remotes[0].fwd_interval, Some(Duration::from_secs(1800)));
    assert_eq!(mail.forward_remotes[0].reverse, None);
    assert_eq!(mail.forward_remotes[0].con_timeout, Duration::from_secs(120));
    assert_eq!(
        mail.forward_remotes[0].forwarding,
        crate::Forwarding::Fbb { allow_b1: true, allow_b2: false, allow_didadit: false }
    );
}

#[test]
fn a_partners_fwd_times_are_bands_of_the_day() {
    let doc: KdlDocument = r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    bbs {
        forward_remote {
            id "W1AW"
            fwd_times {
                - "0800-1000"
                - "2200-0200"
            }
        }
    }
}
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    let time = |h, m| jiff::civil::time(h, m, 0, 0);
    assert_eq!(
        cfg.mail().unwrap().forward_remotes[0].fwd_times,
        vec![
            crate::TimeBand { start: time(8, 0), end: time(10, 0) },
            crate::TimeBand { start: time(22, 0), end: time(2, 0) },
        ]
    );
}

#[test]
fn a_fwd_times_band_is_hhmm_to_hhmm() {
    let doc: KdlDocument = r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    bbs {
        forward_remote {
            id "W1AW"
            fwd_times {
                - "8-10"
            }
        }
    }
}
"#
    .parse()
    .unwrap();
    assert_eq!(
        parse_station_config(&doc).unwrap_err().to_string(),
        "invalid value for forward_remote fwd_times: '8-10' (a band is HHMM-HHMM, UTC)"
    );
}

#[test]
fn parse_duration_integer_format() {
    let doc: KdlDocument = r#"
services {
    bbs {
        maint { interval 30 }
    }
}
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    assert_eq!(cfg.mail().unwrap().maint.as_ref().unwrap().interval, Duration::from_secs(30));
}

#[test]
fn parse_duration_serde_format() {
    let doc: KdlDocument = r#"
services {
    bbs {
        maint {
            interval {
                secs 10
                nanos 0
            }
        }
    }
}
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    assert_eq!(cfg.mail().unwrap().maint.as_ref().unwrap().interval, Duration::from_secs(10));
}

#[test]
fn parse_comprehensive_config() {
    let doc: KdlDocument = r#"
station {
    id "N7LEM"
    ctext "Welcome to N7LEM!\r\n"
    storage "./data/db"
    sockets "/run/urf"
}
telemetry {
    otlp_endpoint "http://localhost:4317"
    service_name "n7lem-node"
    log_filter "stationd=debug,tower=warn"
}
services {
    telnet {
        address tcp "*" 9000
    }
    http {
        address tcp "*" 9080
    }
    chat {
        welcome "Welcome to chat!"
    }
    bbs {
        personal_lifetime_days 60
        autofwd {
            enabled #true
            reselect_interval 7200
        }
    }
}
"#
    .parse()
    .unwrap();

    let sc = parse_station_config(&doc).unwrap();

    assert_eq!(sc.station.id.to_string(), "N7LEM");
    assert_eq!(sc.services.as_ref().unwrap().telnet.as_ref().unwrap().tcp[0].addr.port(), 9000);
    assert_eq!(sc.services.as_ref().unwrap().http.as_ref().unwrap().tcp[0].addr.port(), 9080);
    assert_eq!(sc.station.ctext.as_deref(), Some("Welcome to N7LEM!\r\n"));
    let chat = sc.services.as_ref().unwrap().chat.as_ref().unwrap();
    assert_eq!(chat.welcome, "Welcome to chat!");
    assert_eq!(sc.telemetry.otlp_endpoint.as_deref(), Some("http://localhost:4317"));
    assert_eq!(sc.telemetry.service_name.as_deref(), Some("n7lem-node"));
    assert_eq!(sc.telemetry.log_filter, "stationd=debug,tower=warn");
    assert_eq!(sc.storage.dir, std::path::Path::new("./data/db"));
    let mail = sc.mail().expect("mail should be Some");
    assert_eq!(mail.lifetimes.personal, 60);
    assert!(mail.autofwd.enabled);
    assert_eq!(mail.autofwd.reselect_interval, Duration::from_secs(7200));
}

#[test]
fn a_station_that_does_not_say_where_its_sockets_are_is_refused() {
    let refused = testing::parse(r#"station { id "N7LEM"; storage "/var/lib/urf" }"#);
    assert_eq!(refused.unwrap_err().to_string(), "missing required parameter: station.sockets");
}

#[test]
fn a_station_that_does_not_say_where_its_storage_is_is_refused() {
    let refused = testing::parse(r#"station { id "N7LEM"; sockets "/run/urf" }"#);
    assert_eq!(refused.unwrap_err().to_string(), "missing required parameter: station.storage");
}

#[test]
fn a_station_names_the_directories_it_writes_in_and_reads_html_beside_its_configuration() {
    let storage = crate::parse_kdl_station_config(
        r#"station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }"#,
        "/etc/urf/station.kdl".into(),
    )
    .unwrap()
    .storage;
    assert_eq!(
        storage,
        crate::StorageConfig {
            config_file_path: "/etc/urf/station.kdl".into(),
            dir: "/var/lib/urf".into(),
            sockets: "/run/urf".into(),
        }
    );
    assert_eq!(storage.html(), std::path::Path::new("/etc/urf/HTML"));
}

fn helpers(directory: &str) -> crate::programs::Helpers {
    crate::programs::Helpers::parse(directory).unwrap()
}

fn beside_stationd() -> crate::programs::Daemons {
    std::path::PathBuf::from("/usr/local/sbin").try_into().unwrap()
}

#[test]
fn a_stations_helpers_are_in_the_directory_that_libexec_names() {
    let config = accept(
        r#"station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf"; libexec "/usr/local/libexec/urf" }"#,
    );
    let found = config.helpers(&beside_stationd());
    assert_eq!(found, helpers("/usr/local/libexec/urf"));
    assert_eq!(found.path("ubbnode"), std::path::Path::new("/usr/local/libexec/urf/ubbnode"));
}

#[test]
fn a_station_without_libexec_has_its_helpers_beside_the_program_that_asks() {
    let config = accept("");
    assert_eq!(config.helpers(&beside_stationd()), helpers("/usr/local/sbin"));
}

#[test]
fn a_daemon_is_beside_the_one_that_starts_it_unless_its_path_is_absolute() {
    let daemons = beside_stationd();
    assert_eq!(daemons.path("packetd"), std::path::Path::new("/usr/local/sbin/packetd"));
    assert_eq!(daemons.path("/opt/tw/timberwolf"), std::path::Path::new("/opt/tw/timberwolf"));
}

#[test]
fn a_libexec_that_is_not_an_absolute_path_is_refused() {
    let refused = |directory: &str| {
        let kdl = format!(
            "station {{ id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\"; libexec \"{directory}\" }}"
        );
        testing::parse(&kdl).unwrap_err().to_string()
    };
    assert_eq!(
        refused("libexec/urf"),
        "invalid value for station.libexec: 'libexec/urf' (is not an absolute path)"
    );
    assert_eq!(refused(""), "invalid value for station.libexec: '' (is not an absolute path)");
}

#[test]
fn userd_is_given_where_its_files_are_and_what_a_password_costs_to_hash() {
    let given = |kdl: &str| crate::testing::parse(kdl).unwrap().userd_stanza();
    let usual =
        "    password_hash {\n        memory_kib 19456\n        passes 2\n        lanes 1\n    }\n";
    assert_eq!(
        given(
            "station { id \"N7LEM\"; sockets \"/run/urf\"; storage \"/var/lib/urf\" }\nuserd {}\n"
        ),
        format!("userd {{\n    storage \"/var/lib/urf\"\n{usual}}}\n")
    );
    assert_eq!(
        given(
            "station { id \"N7LEM\"; sockets \"/run/urf\"; storage \"/var/lib/urf\"; \
             password_hash { memory_kib 65536; passes 3; lanes 4 } }\n\
             userd { storage \"/srv/users\" }\n"
        ),
        "userd {\n    storage \"/srv/users\"\n    password_hash {\n        memory_kib 65536\n        \
         passes 3\n        lanes 4\n    }\n}\n"
    );
}

// ── Strict parsing regressions ───────────────────────────────
//
// Design: [config-schema](/docs/stationd/design/config-schema.md).  Each
// config below has a key that the parser reads only on some paths, or
// looks for in more than one place.  The schema must accept every one,
// and the parser must read what the schema accepts.  These tests go
// through `parse_kdl_station_config`, which is where the schema is
// checked.

use crate::testing;
use urf::netrom::wire::{Inp3Settings, NegativeLimit};
use urf::packet::wire::Bounded;
use urf::rose;
use urf::station::wire::PortIdentity;

/// Parse a config, with the schema check.
fn parse(kdl: &str) -> Result<crate::Config, crate::ConfigError> {
    let stationed;
    let kdl = if kdl.replace("stationd", "").contains("station") {
        kdl
    } else {
        stationed = format!(
            "{kdl}\nstation {{ id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}"
        );
        &stationed
    };
    testing::parse(kdl)
}

/// Parse, expecting the file to be accepted.
fn accept(kdl: &str) -> crate::Config {
    parse(kdl).unwrap_or_else(|e| panic!("config should be accepted: {e}"))
}

#[test]
fn ssh_host_key_without_a_binding_is_accepted() {
    accept("services { ssh { host_key \"/etc/stationd/hk\" } }");
}

#[test]
fn a_spawn_service_without_a_command_is_refused_by_name() {
    assert_eq!(
        parse("services { spawn \"WX\" { address tcp \"*\" 8023; attach \"pty\" } }")
            .unwrap_err()
            .to_string(),
        "missing required parameter: command in spawn \"WX\""
    );
    assert_eq!(
        parse("services { spawn \"WX\" { command; address tcp \"*\" 8023; attach \"pty\" } }")
            .unwrap_err()
            .to_string(),
        "configuration does not match the schema:\n  line 1: \"command\" in services > spawn takes at least 1 value, got 0",
        "the schema refuses an empty command before the parser sees it"
    );
}

#[test]
fn a_spawn_service_may_answer_on_a_tcp_port() {
    let cfg = accept(
        "services { spawn \"WX\" { command \"/usr/local/bin/wx\"; address tcp \"*\" 8023; attach \"pty\" } }",
    );
    assert_eq!(
        cfg.services.unwrap().spawn[0].address,
        vec![crate::services::Address::Tcp(crate::services::TcpBinding {
            addr: "[::]:8023".parse().unwrap(),
            tls: None,
        })]
    );
}

#[test]
fn a_tls_pair_missing_its_certificate_is_refused() {
    assert_eq!(
        value_error(
            r#"
services {
telnet {
    address tcp "127.0.0.1" 9000 {
        tls {
            key "/k"
        }
    }
}
}
"#,
        ),
        "missing tls.cert"
    );
}

#[test]
fn a_binding_that_presents_the_station_certificate_needs_one() {
    let refused = "address tcp = \"[::]:992\": its tls presents the station's certificate, and there is no tls section";
    assert_eq!(value_error("services { telnet { address tcp \"*\" 992 { tls {} } } }"), refused);
    assert_eq!(
        value_error(
            "services { spawn \"ECHO\" { command \"/bin/cat\"; attach \"socket\"; address tcp \"*\" 992 { tls {} } } }"
        ),
        refused
    );
    assert_eq!(
        value_error("services { telnet { address tcp \"*\" 992 { tls { cert \"c.pem\" } } } }"),
        "missing tls.key"
    );
    let telnet = accept(
        "tls { auto_cert #true }\nservices { telnet { address tcp \"*\" 23; address tcp \"*\" 992 { tls {} } } }",
    )
    .services
    .unwrap()
    .telnet
    .unwrap();
    assert_eq!(
        telnet.tcp.iter().map(|b| b.tls.clone()).collect::<Vec<_>>(),
        [None, Some(crate::services::Tls::Station)]
    );
}

#[test]
fn a_chat_link_without_a_remote_is_refused() {
    assert_eq!(value_error("services { chat { link { alias \"HUB\" } } }"), "missing link.remote");
}

#[test]
fn a_chat_link_alias_is_a_netrom_alias() {
    assert_eq!(
        value_error("services { chat { link { remote \"VK2DOT\"; alias \"HUB-1\" } } }"),
        "link.alias = \"HUB-1\": invalid character in alias: -"
    );
    let sc = parse("services { chat { link { remote \"VK2DOT\"; alias \"razor\" } } }").unwrap();
    let links = &sc.services.unwrap().chat.unwrap().links;
    assert_eq!(links[0].alias, Some(netrom::Alias::parse("RAZOR").unwrap()));
}

#[test]
fn an_address_that_cannot_be_parsed_is_reported() {
    let err = parse(
        r#"
services {
    spawn "WX" {
        command "/usr/local/bin/wx"
        address ax25 "not a callsign"
        attach "pty"
    }
}
"#,
    )
    .expect_err("an unparseable address is an error");
    assert_eq!(
        err.to_string(),
        "invalid value for address ax25: 'not a callsign' (callsign base too long (max 6 characters): not a callsign)"
    );
}

/// How a partner is reached is configured beside its callsign, and a
/// partner that does not say is reached by NET/ROM.
#[test]
fn a_forward_remote_says_how_it_is_reached() {
    let doc: KdlDocument = r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    bbs {
        forward_remote {
            id "W1AW"
            ax25 port="vhf0" via="G8BPQ-1, RELAY-7"
        }
        forward_remote {
            id "VK2DOT"
        }
    }
}
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    let remotes = &cfg.mail().unwrap().forward_remotes;

    assert_eq!(
        remotes[0].via,
        ForwardVia::Ax25 {
            port: "vhf0".parse::<urf::port::Name>().unwrap(),
            via: vec![
                "G8BPQ-1".parse::<station::Id>().unwrap(),
                "RELAY-7".parse::<station::Id>().unwrap(),
            ],
        }
    );
    assert_eq!(remotes[1].via, ForwardVia::Netrom, "said nothing, so NET/ROM");
    assert_eq!(
        value_error("services { bbs { forward_remote { id \"NOSUCH\"\n ax25 port=0 } } }"),
        "ax25 port = \"0\": expected a string",
        "a port is named, and a number is not quietly read as one"
    );
}

#[test]
fn a_partner_may_be_reached_by_abtp_with_a_password() {
    let doc: KdlDocument = r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    bbs {
        forward_remote {
            id "VK2DOT"
            abtp password="s3cret" id="VK2DOT-3"
        }
        forward_remote {
            id "W1AW"
            abtp password="other"
        }
        forward_remote {
            id "G8BPQ"
        }
    }
}
"#
    .parse()
    .unwrap();
    let cfg = parse_station_config(&doc).unwrap();
    let remotes = &cfg.mail().unwrap().forward_remotes;
    assert_eq!(
        remotes[0].abtp,
        Some(crate::AbtpPartner {
            password: urf_mail::abtp::Password::new("s3cret").unwrap(),
            id: Some("VK2DOT-3".parse::<station::Id>().unwrap()),
        })
    );
    assert_eq!(
        remotes[1].abtp,
        Some(crate::AbtpPartner {
            password: urf_mail::abtp::Password::new("other").unwrap(),
            id: None,
        })
    );
    assert_eq!(remotes[2].abtp, None);
}

#[test]
fn an_abtp_block_without_a_password_is_refused() {
    let err = parse(
        r#"
services {
    bbs {
        forward_remote {
            id "VK2DOT"
            abtp password=""
        }
    }
}
"#,
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid value for forward_remote > abtp password: '' (an ABTP password is not empty)"
    );
    let err = parse(
        r#"
services {
    bbs {
        forward_remote {
            id "VK2DOT"
            abtp id="VK2DOT-3"
        }
    }
}
"#,
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid value for forward_remote > abtp: 'VK2DOT' (an abtp block names the password)"
    );
}

#[test]
fn abtp_is_not_answered_over_telnet() {
    assert_eq!(
        parse("services { bbs { abtp { address tcp \"127.0.0.1\" 8010 } } }")
            .unwrap_err()
            .to_string(),
        "configuration does not match the schema:\n  \
         line 1: unknown address kind \"tcp\" in services > bbs > abtp; \
         a abtp address is ax25 or netrom"
    );
    let addr = "127.0.0.1:8010".parse().unwrap();
    let binding = crate::services::TcpBinding { addr, tls: None };
    assert_eq!(
        crate::services::AbtpService::new(vec![crate::services::Address::Tcp(binding)]),
        Err(crate::services::AbtpOverTelnet(addr))
    );
    assert_eq!(
        crate::services::AbtpOverTelnet(addr).to_string(),
        "telnet asks a caller to log in, which an ABTP partner cannot do: \
         abtp answers at an ax25 or a netrom address"
    );
}

#[test]
fn the_bbs_answers_abtp_at_its_own_address() {
    let cfg = parse(
        r#"
services {
    bbs {
        abtp {
            address ax25 "N7LEM-3"
            address netrom "LEMABT" quality=200
        }
    }
}
"#,
    )
    .unwrap();
    let abtp = cfg.services.unwrap().bbs.unwrap().abtp.unwrap();
    assert_eq!(
        abtp.address(),
        [
            crate::services::Address::Ax25 {
                id: "N7LEM-3".parse::<station::Id>().unwrap(),
                ports: urf::port::Ports::Every
            },
            crate::services::Address::Netrom {
                alias: netrom::Alias::parse("LEMABT").unwrap(),
                quality: netrom::routing::Quality::new(200).unwrap(),
            },
        ]
    );
}

#[test]
fn a_netrom_address_needs_a_quality() {
    let err = parse(
        r#"
services {
    spawn "WX" {
        command "/usr/local/bin/wx"
        address netrom "WX"
        attach "pty"
    }
}
"#,
    )
    .expect_err("an alias with no quality is an error");
    assert_eq!(err.to_string(), "invalid value for address netrom: 'WX' (needs quality=N (1-255))");
}

#[test]
fn the_bbs_and_chat_declare_where_they_answer() {
    let sc = accept(
        r#"
services {
    bbs {
        address ax25 "N7LEM-1"
        address netrom "LEMBBS" quality=200
    }
    chat {
        address ax25 "N7LEM-4"
    }
}
"#,
    );
    let svc = sc.services.as_ref().unwrap();
    assert_eq!(svc.bbs.as_ref().unwrap().address.len(), 2);
    assert_eq!(svc.chat.as_ref().unwrap().address.len(), 1);
}

#[test]
fn an_fbb_rule_names_its_minimum_length_and_empty_patterns_mean_any() {
    let sc = accept(
        r#"services { bbs { filters {
        fbb_filter { action "R"; min_len 1000; from ""; to ""; at ""; bid "" }
    } } }"#,
    );
    assert_eq!(
        sc.mail().unwrap().filters.fbb_filters,
        vec![FbbFilterConfig {
            action: FilterResult::Reject,
            min_len: Some(1000),
            ..Default::default()
        }]
    );
}

#[test]
fn a_rule_is_typed_at_the_boundary() {
    let sc = accept(
        r#"
services {
    bbs {
        filters {
            fbb_filter { action "h"; msg_type "B"; from "VK*"; to "W1AW"; at "*.USA.*"; bid "?_*"; min_len 0 }
            fbb_filter { action "R"; msg_type "*"; min_len 5000 }
            fbb_filter { }
        }
    }
}
"#,
    );
    let rules = &sc.mail().unwrap().filters.fbb_filters;
    assert_eq!(
        rules[0],
        FbbFilterConfig {
            action: FilterResult::Hold,
            msg_type: Some(message::Type::Bulletin),
            from: Some("VK*".to_owned()),
            to: Some("W1AW".to_owned()),
            at: Some("*.USA.*".to_owned()),
            bid: Some("?_*".to_owned()),
            ..FbbFilterConfig::default()
        }
    );
    assert_eq!(
        rules[1],
        FbbFilterConfig { action: FilterResult::Reject, min_len: Some(5000), ..Default::default() }
    );
    assert_eq!(rules[2], FbbFilterConfig::default());
    assert_eq!(
        value_error("services { bbs { filters { fbb_filter { action \"X\" } } } }"),
        "fbb_filter action = \"X\": expected A, R or H"
    );
    assert_eq!(
        value_error("services { bbs { filters { fbb_filter { msg_type \"Q\" } } } }"),
        "fbb_filter msg_type = \"Q\": expected P, B, T or *"
    );
}

#[test]
fn lifetime_overrides_are_dash_items() {
    let sc = accept(
        r#"
services {
    bbs {
        lifetime_from {
            - {
                call "VK2DOT"
                days 45
            }
        }
    }
}
"#,
    );
    let lifetime_from = &sc.mail().unwrap().lifetimes.from;
    assert_eq!(lifetime_from.len(), 1);
    assert_eq!(lifetime_from[0].call, "VK2DOT");
    assert_eq!(lifetime_from[0].days, 45);
}

#[test]
fn a_partner_interval_of_zero_is_no_timer_at_all() {
    let sc = accept(
        r#"
services {
    bbs {
        forward_remote {
            id "W1AW"
            fwd_interval 0
            rev_fwd_interval "45m"
            reverse_flag #true
            con_timeout "90s"
        }
        forward_remote {
            id "VK2DOT"
            fwd_interval "2h"
            rev_fwd_interval 0
            reverse_flag #true
        }
    }
}
"#,
    );
    let partners = &sc.mail().unwrap().forward_remotes;
    assert_eq!(partners[0].fwd_interval, None);
    assert_eq!(
        partners[0].reverse,
        Some(crate::ReverseForwarding { interval: Some(Duration::from_secs(45 * 60)) })
    );
    assert_eq!(partners[0].con_timeout, Duration::from_secs(90));
    assert_eq!(partners[1].fwd_interval, Some(Duration::from_secs(2 * 3600)));
    assert_eq!(partners[1].reverse, Some(crate::ReverseForwarding { interval: None }));
}

#[test]
fn a_partner_without_reverse_flag_is_not_called_in_reverse_whatever_its_rev_fwd_interval() {
    let sc = accept(
        r#"
services {
    bbs {
        forward_remote {
            id "W1AW"
            rev_fwd_interval "45m"
        }
    }
}
"#,
    );
    assert_eq!(sc.mail().unwrap().forward_remotes[0].reverse, None);
}

#[test]
fn the_isp_is_polled_no_oftener_than_every_thirty_seconds() {
    assert_eq!(
        value_error("isp { pop3_host \"p\"; account_name \"me\"; poll_interval \"10s\" }"),
        "poll_interval = \"10s\": the ISP is polled no oftener than every 30s"
    );
    assert_eq!(
        accept("isp { pop3_host \"p\"; account_name \"me\"; poll_interval \"30s\" }")
            .isp
            .unwrap()
            .poll_interval,
        Duration::from_secs(30)
    );
}

#[test]
fn an_isp_login_needs_the_account_it_logs_in_with() {
    assert_eq!(
        value_error("isp { smtp_host \"s\"; auth_needed #true }"),
        "missing isp account_name for auth_needed"
    );
    assert_eq!(value_error("isp { pop3_host \"p\" }"), "missing isp account_name for pop3_host");
}

#[test]
fn an_isp_block_names_an_smtp_or_a_pop3_server() {
    assert_eq!(value_error("isp { account_name \"me\" }"), "missing isp smtp_host or pop3_host");
    assert_eq!(
        accept("isp { smtp_host \"s\"; account_name \"me\"; account_pass \"pw\" }").isp,
        Some(IspConfig {
            smtp: Some(crate::SmtpAccount {
                host: "s".into(),
                port: 25,
                security: crate::Security::StartTls,
                login: None,
                ehlo_name: "ubb".into(),
            }),
            pop3: None,
            gmail_mode: false,
            my_domain: "ubb.local".into(),
            poll_interval: Duration::from_secs(300),
            remote_email: None,
        })
    );
}

#[test]
fn the_isp_carries_the_mail_of_a_bbs_whose_name_is_one_word() {
    let isp = accept("isp { smtp_host \"s\"; remote_email \"ampr.org\" }").isp.unwrap();
    assert_eq!(isp.remote_email, urf_mail::message::At::new("AMPR.ORG"));
    assert_eq!(
        value_error("isp { smtp_host \"s\"; remote_email \"ampr org\" }"),
        "remote_email = \"ampr org\": is not the name of a BBS"
    );
}

#[test]
fn chat_is_read_from_services() {
    let sc = accept(
        r#"
services {
    chat {
        welcome "in services"
    }
}
"#,
    );
    assert_eq!(sc.services.unwrap().chat.unwrap().welcome, "in services");
}

#[test]
fn a_spawn_service_declares_where_it_answers() {
    let sc = accept(
        r#"
services {
    spawn "WX" {
        command "/usr/local/bin/wx" "--raw"
        address ax25 "N7LEM-3"
        address netrom "WX" quality=200
        attach "pty"
    }
}
"#,
    );
    let spawn = &sc.services.as_ref().unwrap().spawn;
    assert_eq!(spawn.len(), 1);
    assert_eq!(spawn[0].name.as_str(), "WX");
    assert_eq!(spawn[0].program.as_path(), std::path::Path::new("/usr/local/bin/wx"));
    assert_eq!(spawn[0].address.len(), 2);
}

#[test]
fn a_gateway_service_names_the_call_it_places_and_where_it_answers() {
    use crate::services::{Address, GatewayCall, GatewayServiceConfig, Name};
    let id = |s: &str| s.parse::<station::Id>().unwrap();
    let sc = accept(
        r#"
services {
    gateway "RMS" {
        call ax25 "GB7XYZ-10" port="hf0" via="RELAY,WIDE1-1"
        address ax25 "N7LEM-10"
    }
    gateway "DX" {
        call netrom "DOTNOD"
        address ax25 "N7LEM-11"
    }
}
"#,
    );
    assert_eq!(
        sc.services.as_ref().unwrap().gateway,
        vec![
            GatewayServiceConfig {
                name: Name::parse("RMS").unwrap(),
                call: GatewayCall::Ax25 {
                    port: "hf0".parse::<urf::port::Name>().unwrap(),
                    dst: id("GB7XYZ-10"),
                    via: vec![id("RELAY"), id("WIDE1-1")],
                },
                address: vec![Address::Ax25 { id: id("N7LEM-10"), ports: urf::port::Ports::Every }],
            },
            GatewayServiceConfig {
                name: Name::parse("DX").unwrap(),
                call: GatewayCall::Netrom { dst: id("DOTNOD") },
                address: vec![Address::Ax25 { id: id("N7LEM-11"), ports: urf::port::Ports::Every }],
            },
        ]
    );
    let err = parse("services { gateway \"RMS\" { address ax25 \"N7LEM-10\" } }").unwrap_err();
    assert_eq!(err.to_string(), "missing required parameter: services > gateway \"RMS\" > call");
}

#[test]
fn an_ax25_address_may_answer_on_some_ports_only() {
    use crate::services::Address;
    use urf::port::Ports;
    let sc = accept(
        r#"services { spawn "WX" { command "/usr/local/bin/wx"; attach "pty"; address ax25 "N7LEM-3" ports="vhf0, udp0" } }"#,
    );
    assert_eq!(
        sc.services.unwrap().spawn[0].address,
        vec![Address::Ax25 {
            id: "N7LEM-3".parse::<station::Id>().unwrap(),
            ports: Ports::Only(vec![
                "vhf0".parse::<urf::port::Name>().unwrap(),
                "udp0".parse::<urf::port::Name>().unwrap()
            ]),
        }]
    );
    let err = parse(
            r#"services { spawn "WX" { command "/usr/local/bin/wx"; attach "pty"; address ax25 "N7LEM-3" ports=" , " } }"#,
        )
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid value for address ax25 N7LEM-3 ports: ' , ' (ports are named, separated by commas)"
    );
}

#[test]
fn a_legacy_application_block_is_no_longer_a_service() {
    let err = parse("services { application \"WX\" { command \"/usr/local/bin/wx\" } }")
        .expect_err("application blocks are gone");
    assert_eq!(
        err.to_string(),
        "configuration does not match the schema:\n  line 1: unknown key \"application\" in services"
    );
}

#[test]
fn a_misspelled_key_is_rejected_with_its_line_and_a_suggestion() {
    let err = parse(
        r#"station {
    locater "FN20xx"
}
"#,
    )
    .expect_err("misspelled key");
    assert_eq!(
        err.to_string(),
        "configuration does not match the schema:\n  line 2: unknown key \"locater\" \
             in station (did you mean \"locator\"?)"
    );
}

#[test]
fn a_terminal_listener_says_who_may_transmit_without_proving_a_callsign() {
    use crate::Transmit;
    let parse = |telnet: &str| {
        let doc: KdlDocument = format!(
                "station {{ id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\nservices {{\n  telnet {{\n    address tcp \"127.0.0.1\" 8010\n{telnet}\n  }}\n}}"
            )
            .parse()
            .unwrap();
        parse_station_config(&doc).map(|cfg| cfg.services.unwrap().telnet.unwrap().transmit)
    };
    assert_eq!(parse("").unwrap(), Transmit::Local, "a listener says nothing, so only loopback");
    assert_eq!(parse("    transmit \"anyone\"").unwrap(), Transmit::Anyone);
    assert_eq!(parse("    transmit \"proved\"").unwrap(), Transmit::Proved);
    assert_eq!(
        parse("    transmit \"sometimes\"").unwrap_err().to_string(),
        "invalid value for services > telnet > transmit: 'sometimes' (\"sometimes\" is not one of anyone, local, proved)"
    );
}

#[test]
fn a_partner_that_takes_no_blocks_is_forwarded_mbl_style() {
    let partner = |block: &str| {
        let doc: KdlDocument = format!(
                "station {{ id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\nservices {{ bbs {{ forward_remote {{\n  id \"W1AW\"\n{block}\n}} }} }}"
            )
            .parse()
            .unwrap();
        parse_station_config(&doc).map(|cfg| cfg.mail().unwrap().forward_remotes[0].forwarding)
    };
    assert_eq!(
        partner("").unwrap(),
        crate::Forwarding::Fbb { allow_b1: false, allow_b2: false, allow_didadit: false },
        "FBB unless told otherwise"
    );
    assert_eq!(
        partner("  allow_b2 #true").unwrap(),
        crate::Forwarding::Fbb { allow_b1: false, allow_b2: true, allow_didadit: false }
    );
    assert_eq!(
        partner("  allow_didadit #true").unwrap(),
        crate::Forwarding::Fbb { allow_b1: false, allow_b2: false, allow_didadit: true }
    );
    assert_eq!(partner("  mbl").unwrap(), crate::Forwarding::Mbl { ctrl_z: false });
    assert_eq!(partner("  mbl ctrl_z=#true").unwrap(), crate::Forwarding::Mbl { ctrl_z: true });
    assert_eq!(
        partner("  mbl\n  allow_didadit #false").unwrap(),
        crate::Forwarding::Mbl { ctrl_z: false }
    );
    let refused = "invalid value for forward_remote > mbl: 'mbl' (a partner forwarded MBL style \
                   takes only plain text, so it offers none of allow_b1, allow_b2 and \
                   allow_didadit)";
    assert_eq!(partner("  mbl\n  allow_b1 #true").unwrap_err().to_string(), refused);
    assert_eq!(partner("  mbl\n  allow_didadit #true").unwrap_err().to_string(), refused);
}

#[test]
fn the_maint_block_is_parsed_on_its_own() {
    let doc: KdlDocument = "maint { interval \"12h\" }".parse().unwrap();
    assert_eq!(
        parse_maint(kdl_node(&doc, "maint").unwrap()).unwrap(),
        crate::MaintConfig { interval: Duration::from_secs(12 * 3600) }
    );
}

#[test]
fn the_beacon_block_is_parsed_on_its_own() {
    let doc: KdlDocument = "every \"30m\"; port \"2m\" \"70cm\"; headers #false".parse().unwrap();
    assert_eq!(
        parse_mail_beacon(&doc).unwrap(),
        crate::MailBeaconConfig {
            every: Duration::from_secs(30 * 60),
            ports: vec![
                "2m".parse::<urf::port::Name>().unwrap(),
                "70cm".parse::<urf::port::Name>().unwrap()
            ],
            headers: false,
            mail_for: true,
        }
    );
    let doc: KdlDocument = "every 0".parse().unwrap();
    assert_eq!(
        parse_mail_beacon(&doc).unwrap_err().to_string(),
        "invalid value for beacon every: '0' (an interval of zero never comes round: \
         leave the beacon block out to send no beacon)"
    );
}

fn first_and_last(ports: crate::PortRange) -> (u16, u16) {
    (ports.first().get(), ports.last().get())
}

#[test]
fn the_ftp_block_is_parsed_on_its_own() {
    let doc: KdlDocument = "address tcp \"127.0.0.1\" 8021".parse().unwrap();
    let ftp = crate::FtpConfig::parse(&doc).unwrap().unwrap();
    assert_eq!(ftp.tcp[0].addr, "127.0.0.1:8021".parse().unwrap());
    assert_eq!(first_and_last(ftp.passive_ports), (49152, 65535));
    let doc: KdlDocument = "address tcp \"127.0.0.1\" 8021\npassive_ports 60000".parse().unwrap();
    assert_eq!(
        crate::FtpConfig::parse(&doc).unwrap_err().to_string(),
        "invalid value for passive_ports: '' (expected a low and a high port)"
    );
    let doc: KdlDocument = "passive_ports 60000 60100".parse().unwrap();
    assert_eq!(crate::FtpConfig::parse(&doc).unwrap(), None);
}

#[test]
fn a_passive_port_range_whose_first_port_is_above_its_last_is_refused() {
    let doc: KdlDocument =
        "address tcp \"127.0.0.1\" 8021\npassive_ports 60100 60000".parse().unwrap();
    assert_eq!(
        crate::FtpConfig::parse(&doc).unwrap_err().to_string(),
        "invalid value for passive_ports: '60100 60000' (the first port is above the last)"
    );
}

#[test]
fn a_passive_port_range_may_be_a_single_port() {
    let doc: KdlDocument =
        "address tcp \"127.0.0.1\" 8021\npassive_ports 60000 60000".parse().unwrap();
    let ports = crate::FtpConfig::parse(&doc).unwrap().unwrap().passive_ports;
    assert_eq!(first_and_last(ports), (60000, 60000));
}

fn passive_ports(range: &str) -> Result<(u16, u16), String> {
    let doc: KdlDocument =
        format!("address tcp \"127.0.0.1\" 8021\npassive_ports {range}").parse().unwrap();
    match crate::FtpConfig::parse(&doc) {
        Ok(ftp) => Ok(first_and_last(ftp.unwrap().passive_ports)),
        Err(why) => Err(why.to_string()),
    }
}

#[test]
fn port_0_is_refused_at_either_end_of_a_passive_port_range() {
    let refused =
        "invalid value for passive_ports: '0' (expected an integer from 1 to 65535)".to_owned();
    assert_eq!(passive_ports("0 100"), Err(refused.clone()));
    assert_eq!(passive_ports("0 0"), Err(refused.clone()));
    assert_eq!(passive_ports("100 0"), Err(refused));
}

#[test]
fn a_passive_port_range_may_have_every_port_from_1_to_65535_and_none_above() {
    assert_eq!(passive_ports("1 65535"), Ok((1, 65535)));
    assert_eq!(
        passive_ports("1 65536"),
        Err("invalid value for passive_ports: '65536' (expected an integer from 1 to 65535)"
            .to_owned())
    );
}

#[test]
fn a_whitepages_block_names_where_the_white_pages_broadcast_goes() {
    use crate::{WpAddress, WpConfig};
    use urf_mail::message::{At, Recipient};

    let wp = || Recipient::new("WP").unwrap();
    let config =
        parse("services { bbs { whitepages { broadcast_to \"WP@W1AW\"; broadcast_to \"WP\" } } }")
            .unwrap();

    assert_eq!(
        config.mail().unwrap().wp,
        Some(WpConfig {
            broadcast_to: vec![
                WpAddress { to: wp(), at: At::new("W1AW") },
                WpAddress { to: wp(), at: None }
            ]
        })
    );
}

#[test]
fn an_empty_whitepages_block_turns_the_white_pages_on_and_broadcasts_nowhere() {
    let config = parse("services { bbs { whitepages {} } }").unwrap();
    assert_eq!(config.mail().unwrap().wp, Some(crate::WpConfig { broadcast_to: Vec::new() }));
}

#[test]
fn a_station_without_a_whitepages_block_takes_no_part_in_the_white_pages() {
    let config = parse("services { bbs { } }").unwrap();
    assert_eq!(config.mail().unwrap().wp, None);
}

#[test]
fn a_white_pages_address_with_a_blank_bbs_is_refused() {
    assert_eq!(
        value_error("services { bbs { whitepages { broadcast_to \"WP@\" } } }"),
        "broadcast_to = \"WP@\": expected TO or TO@BBS"
    );
    assert_eq!(
        value_error("services { bbs { whitepages { broadcast_to \"\" } } }"),
        "broadcast_to = \"\": expected TO or TO@BBS"
    );
}

#[test]
fn the_character_set_of_mail_from_the_air_is_iso_8859_1_unless_charset_names_another() {
    let charset = |bbs: &str| parse(bbs).unwrap().mail_charset().to_string();
    assert_eq!(charset("services { bbs { charset \"koi8-r\" } }"), "koi8-r");
    assert_eq!(charset("services { bbs { } }"), "iso-8859-1");
    assert_eq!(charset(""), "iso-8859-1");
    assert_eq!(
        value_error("services { bbs { charset \"latin 1\" } }"),
        "charset = \"latin 1\": the name of a character set is 1 to 40 letters, digits, -, _, + \
         and dots"
    );
}

#[test]
fn a_hierarchical_address_the_routing_tables_cannot_read_is_refused() {
    assert_eq!(
        parse("services { bbs { address hierarchical \"W1AW.CT.USA.NA\" } }")
            .unwrap()
            .mail()
            .unwrap()
            .hierarchical_address,
        urf_mail::ha::Address::of_route("W1AW.CT.USA.NA", urf_mail::ha::Continents::TwoLetter)
    );
    assert!(parse("services { bbs { address hierarchical \"\" } }").is_ok());
    assert_eq!(
        value_error("services { bbs { address hierarchical \"...\" } }"),
        "address hierarchical = \"...\": expected a hierarchical address such as W1AW.CT.USA.NA"
    );
    let remote = parse(
        "services { bbs { four_char_continents #true\n forward_remote { id \"VK2DOT\"\n address hierarchical \"VK2DOT.NSW.AUS.OC\" } } }",
    )
    .unwrap();
    assert_eq!(
        remote.mail().unwrap().forward_remotes[0].hierarchical_address,
        urf_mail::ha::Address::of_route("VK2DOT.NSW.AUS.OC", urf_mail::ha::Continents::FourLetter)
    );
    assert_eq!(remote.mail().unwrap().continents, urf_mail::ha::Continents::FourLetter);
    assert_eq!(
        parse("services { bbs { } }").unwrap().mail().unwrap().continents,
        urf_mail::ha::Continents::TwoLetter
    );
    assert_eq!(
        value_error(
            "services { bbs { forward_remote { id \"VK2DOT\"\n address hierarchical \".\" } } }"
        ),
        "address hierarchical = \".\": expected a hierarchical address such as W1AW.CT.USA.NA"
    );
}

#[test]
fn the_bbs_does_not_answer_at_its_hierarchical_address() {
    let config = parse(
        "services { bbs { address hierarchical \"W1AW.CT.USA.NA\"; address ax25 \"W1AW-1\" } }",
    )
    .unwrap();
    let id = "W1AW-1".parse::<station::Id>().unwrap();
    assert_eq!(
        config.mail().unwrap().address,
        vec![crate::services::Address::Ax25 { id, ports: port::Ports::Every }]
    );
}

#[test]
fn a_second_hierarchical_address_is_refused() {
    assert_eq!(
        value_error(
            "services { bbs { address hierarchical \"W1AW.CT.USA.NA\"\n \
             address hierarchical \"W1AW.MA.USA.NA\" } }"
        ),
        "address hierarchical = \"W1AW.MA.USA.NA\": a BBS has one hierarchical address, \
         and it is W1AW.CT.USA.NA"
    );
    assert_eq!(
        value_error(
            "services { bbs { forward_remote { id \"VK2DOT\"\n \
             address hierarchical \"VK2DOT.NSW.AUS.OC\"\n \
             address hierarchical \"VK2DOT.VIC.AUS.OC\" } } }"
        ),
        "address hierarchical = \"VK2DOT.VIC.AUS.OC\": a BBS has one hierarchical address, \
         and it is VK2DOT.NSW.AUS.OC"
    );
}

#[test]
fn a_hierarchical_address_that_is_not_text_is_refused() {
    assert_eq!(
        value_error("services { bbs { address hierarchical 5 } }"),
        "address hierarchical = \"5\": expected a string"
    );
}

#[test]
fn a_comma_list_is_trimmed_and_its_empty_items_dropped() {
    assert_eq!(comma_list(" vhf0, ,vhf1,").collect::<Vec<_>>(), ["vhf0", "vhf1"]);
    assert_eq!(
        station_list("via", "w1aw, k1abc-2").unwrap(),
        ["W1AW".parse::<station::Id>().unwrap(), "K1ABC-2".parse::<station::Id>().unwrap()]
    );
    assert_eq!(
        station_list("via", "W1AW,not a call").map_err(|e| e.to_string()).unwrap_err(),
        "invalid value for via: 'not a call' (not an address: callsign base too long (max 6 characters): not a call)"
    );
}

#[test]
fn an_at_call_is_a_bbs_by_name_or_the_start_of_one() {
    let at = |text: &str| text.parse::<crate::AtCall>();
    assert_eq!(at("w1aw"), Ok(crate::AtCall::Named(urf_mail::message::At::new("W1AW").unwrap())));
    assert_eq!(at("vk2*"), Ok(crate::AtCall::Prefix("VK2".into())));
    assert_eq!(at("vk2*").unwrap().to_string(), "VK2*");
    assert_eq!(at("two words"), Err(crate::NotAnAtCall("two words".into())));
}

#[test]
fn the_oldest_r_line_date_taken_is_max_age_days_thirty_unless_said() {
    let lifetimes = |kdl: &str| parse(kdl).unwrap().mail().unwrap().lifetimes.max_age;
    assert_eq!(lifetimes("services { bbs { max_age_days 10 } }"), 10);
    assert_eq!(lifetimes("services { bbs { } }"), 30);
}

#[test]
fn a_spawn_service_names_how_its_program_is_attached() {
    use crate::services::Attach;
    let attached = |text: &str| {
        accept(&format!(r#"services {{ spawn "TIP" {{ command "/usr/local/bin/tip"; {text} }} }}"#))
            .services
            .unwrap()
            .spawn[0]
            .attach
    };
    assert_eq!(attached(r#"attach "tty""#), Attach::Tty);
    assert_eq!(attached(r#"attach "socket""#), Attach::Socket);
    assert_eq!(attached(r#"attach "pty""#), Attach::Pty { signals: true });
    assert_eq!(attached(r#"attach "pty" signals=#false"#), Attach::Pty { signals: false });
    let err =
        parse(r#"services { spawn "TIP" { command "/bin/tip"; attach "serial" } }"#).unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid value for spawn \"TIP\" attach: 'serial' (is tty, socket or pty)"
    );
    let err =
        parse(r#"services { spawn "TIP" { command "/bin/tip"; attach "tty" signals=#true } }"#)
            .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid value for spawn \"TIP\" attach: 'tty' (only a pty takes signals=)"
    );
}

#[test]
fn a_spawn_service_that_does_not_say_how_its_program_is_attached_is_refused_with_the_choices() {
    let err = parse(r#"services { spawn "TIP" { command "/bin/tip"; address ax25 "N7LEM-3" } }"#)
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "missing required parameter: attach in spawn \"TIP\" (\"tty\", \"pty\" or \"socket\")"
    );
}

#[test]
fn the_station_names_its_identity_and_static_routes_for_packetd() {
    let config = accept(
        r#"
netrom {
    id "N7LEM-3"
    route "VK2DOT" port="vhf" quality=200 inp3=#true negative_limit="1m 30s"
    route "G8BPQ-2" port="hf" quality=1
}
rose {
    ax25 "N7LEM"
    address "3100555123"
    route "3100" via="VK2DOT" port="vhf"
    route "2080" via="G8BPQ" port="hf" mask=2
    node "2080175526" "F6BVP-10"
}
arngll {
    address "N7LEM"
}
reserve {
    address netrom "N7LEM-5"
    address rose "3100555124"
}
port "vhf" {
    address "N7LEM-1"
    digipeat "N7LEM-7" "RELAY"
}
port "hf" {}
"#,
    );
    let id = |text: &str| text.parse::<station::Id>().unwrap();
    let port = |text: &str| text.parse::<urf::port::Name>().unwrap();
    let x121 = |text: &str| text.parse::<urf::rose::Address>().unwrap();
    let quality = |worth| urf::netrom::routing::Quality::new(worth).unwrap();
    let negative_limit = NegativeLimit::after(Duration::from_secs(90)).unwrap();
    assert_eq!(
        config.netrom,
        Some(identity::Netrom {
            id: id("N7LEM-3"),
            routes: vec![
                identity::NetromRoute {
                    neighbor: id("VK2DOT"),
                    port: port("vhf"),
                    quality: quality(200),
                    inp3: Some(Inp3Settings { negative_limit })
                },
                identity::NetromRoute {
                    neighbor: id("G8BPQ-2"),
                    port: port("hf"),
                    quality: quality(1),
                    inp3: None
                },
            ],
        })
    );
    assert_eq!(
        config.rose,
        Some(identity::Rose {
            node: rose::wire::Node {
                ax25: id("N7LEM"),
                address: x121("3100555123"),
                coverage: Vec::new(),
                far_ends: Default::default(),
            },
            routes: vec![
                rose::wire::Route {
                    prefix: x121("3100000000"),
                    digits: Bounded::new(4).unwrap(),
                    neighbor: id("VK2DOT"),
                    port: port("vhf"),
                },
                rose::wire::Route {
                    prefix: x121("2080000000"),
                    digits: Bounded::new(2).unwrap(),
                    neighbor: id("G8BPQ"),
                    port: port("hf"),
                },
            ],
            named_nodes: vec![rose::wire::NamedNode {
                ax25: id("F6BVP-10"),
                address: x121("2080175526"),
            }],
        })
    );
    assert_eq!(config.arngll, Some(urf::arngll::Address::parse("N7LEM").unwrap()));
    assert_eq!(
        config.reserve,
        identity::Reserve { netrom: [id("N7LEM-5")].into(), rose: [x121("3100555124")].into() }
    );
    assert_eq!(
        config.ports,
        vec![
            identity::Port {
                identity: PortIdentity {
                    port: port("vhf"),
                    address: Some(id("N7LEM-1")),
                    digipeat: vec![id("N7LEM-7"), id("RELAY")],
                },
                neighbors: Vec::new(),
            },
            identity::Port {
                identity: PortIdentity { port: port("hf"), address: None, digipeat: Vec::new() },
                neighbors: Vec::new(),
            },
        ]
    );
}

#[test]
fn the_flexnet_node_has_the_address_it_is_given_and_those_up_to_its_highest_ssid() {
    let config = accept(
        r#"
flexnet {
    id "KZ2X-3"
    highest_ssid 9
    neighbor "VK2DOT" port="vhf"
    neighbor "G8BPQ-2" port="hf" passive=#true
}
"#,
    );
    let id = |text: &str| text.parse::<station::Id>().unwrap();
    let on = |port: &str, passive| urf::flexnet::wire::Neighbor {
        port: port.parse::<urf::port::Name>().unwrap(),
        passive,
        relaxed: false,
    };
    assert_eq!(
        config.flexnet,
        Some(urf::flexnet::wire::Node {
            addresses: urf::flexnet::Addresses {
                callsign: id("KZ2X").callsign(),
                ssids: station::SsidRange::new(station::Ssid::S3, station::Ssid::S9).unwrap(),
            },
            neighbors: [(id("G8BPQ-2"), on("hf", true)), (id("VK2DOT"), on("vhf", false))].into(),
        })
    );
    assert_eq!(accept("").flexnet, None);
}

#[test]
fn a_station_gives_which_flexnet_neighbors_are_relaxed() {
    let config = accept(
        r#"
flexnet {
    id "N7LEM-3"
    neighbor "VK2DOT" port="vhf" relaxed=#true
    neighbor "G8BPQ-2" port="vhf"
}
"#,
    );
    let id = |text: &str| text.parse::<station::Id>().unwrap();
    let on_vhf = |relaxed| urf::flexnet::wire::Neighbor {
        port: "vhf".parse::<urf::port::Name>().unwrap(),
        passive: false,
        relaxed,
    };
    assert_eq!(
        config.flexnet.unwrap().neighbors,
        [(id("G8BPQ-2"), on_vhf(false)), (id("VK2DOT"), on_vhf(true))].into()
    );
}

#[test]
fn a_flexnet_block_without_an_address_or_with_a_highest_ssid_below_it_is_refused() {
    let refused = |kdl: &str| parse(kdl).unwrap_err().to_string();
    assert_eq!(refused("flexnet {}"), "missing required parameter: flexnet id");
    assert_eq!(
        refused("flexnet { id \"N7LEM-9\"; highest_ssid 3 }"),
        "invalid value for flexnet highest_ssid: '3' (it is below the SSID of the node's address)"
    );
    assert_eq!(
        refused("flexnet { id \"N7LEM-3\"; highest_ssid 9; neighbor \"N7LEM-4\" port=\"vhf\" }"),
        "invalid value for flexnet neighbor: 'N7LEM-4' (in the node's own range)"
    );
}

#[test]
fn a_station_has_its_netrom_rose_and_flexnet_nodes_and_an_ax25_interface_at_one_address() {
    let config = accept(&format!(
        r#"{TNC}
netrom {{ id "N7LEM-3" }}
rose {{ ax25 "N7LEM-3"; address "3100555123" }}
flexnet {{ id "N7LEM-3"; highest_ssid 9 }}
lsockemud {{ interface "ax0" {{ ax25 {{ port "vhf"; id "N7LEM-3" }} }} }}
"#
    ));
    let at = "N7LEM-3".parse::<station::Id>().unwrap();
    assert_eq!(config.netrom.unwrap().id, at);
    assert_eq!(config.rose.unwrap().node.ax25, at);
    assert_eq!(config.flexnet.unwrap().addresses.lowest(), at);
    assert_eq!(config.lsockemud.unwrap().interfaces.len(), 1);
}

#[test]
fn a_reserved_address_is_not_the_nodes_and_has_a_node_of_its_protocol() {
    let refused = |kdl: &str| parse(kdl).unwrap_err().to_string();
    assert_eq!(
        refused("netrom { id \"N7LEM-3\" }\nreserve { address netrom \"N7LEM-3\" }"),
        "the netrom block and the reserve stanza are both configured at N7LEM-3"
    );
    assert_eq!(
        refused(
            "rose { ax25 \"N7LEM\"; address \"3100555123\" }\n\
             reserve { address rose \"3100555123\" }"
        ),
        "the rose block and the reserve stanza are both configured at 3100555123"
    );
    assert_eq!(
        refused("reserve { address netrom \"N7LEM-5\" }"),
        "missing required parameter: netrom, which the reserve stanza needs for N7LEM-5"
    );
}

#[test]
fn a_route_says_what_is_wrong_with_it() {
    let refused = |kdl: &str| parse(kdl).unwrap_err().to_string();
    assert_eq!(
        refused(r#"netrom { id "N7LEM-3"; route "VK2DOT" port="vhf" quality=256 }"#),
        "invalid value for netrom route: '256' (a quality is 1 to 255)"
    );
    assert_eq!(
        refused(r#"netrom { id "N7LEM-3"; route "VK2DOT" port="vhf" quality=0 }"#),
        "invalid value for netrom route: '0' (a quality is 1 to 255)"
    );
    assert_eq!(
        refused(r#"netrom { id "N7LEM-3"; route "VK2DOT" quality=200 }"#),
        "missing required parameter: netrom route port"
    );
    assert_eq!(refused(r#"rose { ax25 "N7LEM" }"#), "missing required parameter: rose address");
    assert_eq!(
        refused(
            r#"rose { ax25 "N7LEM"; address "3100555123"; route "31x0" via="VK2DOT" port="vhf" }"#
        ),
        "invalid value for rose route: '31x0' (a prefix is 1 to 10 digits)"
    );
    assert_eq!(
        refused(
            r#"rose { ax25 "N7LEM"; address "3100555123"; route "3100" via="VK2DOT" port="vhf" mask=11 }"#
        ),
        "invalid value for rose route: '11' (a mask is 0 to 10 digits)"
    );
    assert_eq!(
        refused(r#"rose { ax25 "N7LEM"; address "3100555123"; node "2080" "F6BVP-10" }"#),
        "invalid value for rose node: '2080' (ROSE address must be 10 digits, got 4)"
    );
}

#[test]
fn messagesd_is_given_the_station_where_its_files_are_and_where_the_helpers_are() {
    let given = |kdl: &str| {
        let config = crate::testing::parse(kdl).unwrap();
        config.messagesd_stanza(&helpers("/usr/local/libexec/urf"))
    };
    let keeping = |storage: &str| {
        format!(
            "messagesd {{\n    id N7LEM-1\n    storage \"{storage}\"\n    \
             libexec \"/usr/local/libexec/urf\"\n}}\n"
        )
    };
    assert_eq!(
        given(r#"station { id "N7LEM-1"; sockets "/run/urf"; storage "/var/lib/urf" }"#),
        keeping("/var/lib/urf")
    );
    assert_eq!(
        given(
            "station { id \"N7LEM-1\"; sockets \"/run/urf\"; storage \"/var/lib/urf\" }\nmessagesd { storage \"/srv/mail\" }\n"
        ),
        keeping("/srv/mail")
    );
}

#[test]
fn messagesd_is_told_that_the_station_has_an_internet_gateway() {
    let given = |isp: &str| {
        let station = r#"station { id "N7LEM-1"; sockets "/run/urf"; storage "/var/lib/urf" }"#;
        let kdl = format!("{station}\nisp {{ smtp_host \"smtp.example.net\"; {isp} }}\n");
        crate::testing::parse(&kdl).unwrap().messagesd_stanza(&helpers("/usr/local/libexec/urf"))
    };
    assert_eq!(
        given(""),
        "messagesd {\n    id N7LEM-1\n    storage \"/var/lib/urf\"\n    \
         libexec \"/usr/local/libexec/urf\"\n    isp_gateway\n}\n"
    );
    assert_eq!(
        given("remote_email \"ampr.org\""),
        "messagesd {\n    id N7LEM-1\n    storage \"/var/lib/urf\"\n    \
         libexec \"/usr/local/libexec/urf\"\n    \
         isp_gateway \"AMPR.ORG\"\n}\n"
    );
}

#[test]
fn messagesd_is_given_the_rules_of_the_bbs_and_none_of_its_listeners() {
    let kdl = r#"
station { id "N7LEM-1"; sockets "/run/urf"; storage "/var/lib/urf" }
services {
    bbs {
        operator "N7LEM-5"
        address ax25 "N7LEM-2"
        smtp { address tcp "127.0.0.1" 2525; }
        beacon { every 600 }
        maint { interval "12h" }
        filters { rej_to { - "SPAM"; }; }
        forward_remote {
            id "VK2DOT"
            fwd_interval 600
            at_calls { - "WW"; }
        }
    }
}
"#;
    let config = crate::testing::parse(kdl).unwrap();
    let stanza: KdlDocument =
        config.messagesd_stanza(&helpers("/usr/local/libexec/urf")).parse().unwrap();
    let settings = stanza.get("messagesd").unwrap().children().unwrap();

    let given = MailConfig::parse(settings.get("bbs").unwrap().children().unwrap()).unwrap();
    let configured = config.mail().unwrap();
    assert_eq!(given.forward_remotes, configured.forward_remotes);
    assert_eq!(given.filters, configured.filters);
    assert_eq!(given.maint, configured.maint);
    assert_eq!(given.lifetimes, configured.lifetimes);
    assert_eq!(
        (given.operator, given.address, given.listeners, given.beacon),
        (None, Vec::new(), crate::Listeners::default(), None)
    );
}

#[test]
fn chatd_is_given_the_station_its_node_alias_where_to_publish_and_each_conference_configured() {
    let given = |kdl: &str| crate::testing::parse(kdl).unwrap().chatd_stanza();
    let kdl = r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
netrom { id "N7LEM-3"; }
services {
    node { address netrom "LEMNOD"; }
    chat {
        address ax25 "N7LEM-4"
        welcome "Welcome"
        link { remote "VK2DOT"; alias "RAZOR"; }
    }
    convers {
        address ax25 "N7LEM-6"
        host "n7lem"
        channel "wx" 5
        link "VK2DOT-1" "KZ2X-1"
    }
}
"#;
    let expected = r#"chatd {
    id "N7LEM"
    alias "LEMNOD"
    publisher "/run/urf/conferences.sock"
    chat {
        address "ax25" "N7LEM-4"
        welcome "Welcome"
        link {
            remote "VK2DOT"
            alias "RAZOR"
        }
    }
    convers {
        address "ax25" "N7LEM-6"
        host "n7lem"
        channel "wx" 5
        link "VK2DOT-1" "KZ2X-1"
    }
}
"#;
    assert_eq!(given(kdl).as_deref(), Some(expected));
    let without_alias = r#"station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services { convers { link "VK2DOT-1"; }; }"#;
    let expected = r#"chatd {
    id "N7LEM"
    publisher "/run/urf/conferences.sock"
    convers {
        link "VK2DOT-1"
    }
}
"#;
    assert_eq!(given(without_alias).as_deref(), Some(expected));
    assert_eq!(
        given(r#"station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }"#),
        None
    );
    assert_eq!(
        given(
            r#"station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }; services { node { address ax25 "N7LEM-5"; }; }"#
        ),
        None
    );
}

#[test]
fn a_conference_links_to_the_stations_its_links_name_and_to_no_other() {
    let config = crate::testing::parse(
        r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    chat { link { remote "VK2DOT"; }; }
    convers { link "VK2DOT-1"; }
}
"#,
    )
    .unwrap();
    let services = config.services.unwrap();
    let (chat, convers) = (services.chat.unwrap(), services.convers.unwrap());
    let vk2dot = "VK2DOT".parse::<station::Id>().unwrap();
    let vk2dot_1 = "VK2DOT-1".parse::<station::Id>().unwrap();
    assert_eq!((chat.links_to(&vk2dot), chat.links_to(&vk2dot_1)), (true, false));
    assert_eq!((convers.links_to(&vk2dot), convers.links_to(&vk2dot_1)), (false, true));
}

const TNC: &str = r#"
tnc {
    control unix "/run/packetd-control/control.sock"
    address unix "/run/packetd/client.sock"
}
"#;

fn command_line(program: &str, args: &[&str]) -> crate::programs::CommandLine {
    crate::programs::CommandLine {
        program: crate::services::Program::parse(program).unwrap(),
        args: args.iter().map(Into::into).collect(),
    }
}

#[test]
fn the_programs_section_names_each_program_that_stationd_starts_and_its_arguments() {
    let sc = accept(&format!(
        r#"{TNC}
programs {{
    kissemud "kissemud" "/etc/urf/kissemud.kdl"
    modem "timberwolf" "/etc/urf/timberwolf.kdl"
    ipmodemd "ipmodemd" "/etc/urf/axudp.kdl"
    ipmodemd "ipmodemd" "--port-file" "/run/axtcp.ports" "/etc/urf/axtcp.kdl"
    packetd "/opt/urf/bin/packetd" "/etc/urf/packetd.kdl"
}}
"#
    ));
    let udp = ["/etc/urf/axudp.kdl"];
    let tcp = ["--port-file", "/run/axtcp.ports", "/etc/urf/axtcp.kdl"];
    assert_eq!(
        sc.programs,
        crate::programs::Programs {
            modem: vec![command_line("timberwolf", &["/etc/urf/timberwolf.kdl"])],
            ipmodemd: vec![command_line("ipmodemd", &udp), command_line("ipmodemd", &tcp)],
            packetd: Some(command_line("/opt/urf/bin/packetd", &["/etc/urf/packetd.kdl"])),
            aprsd: None,
            ipgated: None,
            kissemud: Some(command_line("kissemud", &["/etc/urf/kissemud.kdl"])),
        }
    );
}

#[test]
fn ipmodemd_is_started_with_its_file_as_its_one_argument() {
    let sc = accept("programs { ipmodemd \"ipmodemd\" \"/etc/urf/ipmodemd.kdl\"; }");
    assert_eq!(sc.programs.ipmodemd, [command_line("ipmodemd", &["/etc/urf/ipmodemd.kdl"])]);
}

#[test]
fn programs_are_listed_in_the_order_they_are_started_whatever_the_order_of_the_file() {
    let sc = accept(&format!(
        r#"{TNC}
programs {{
    kissemud "kissemud"
    ipgated "ipgated"
    aprsd "aprsd"
    packetd "packetd"
    ipmodemd "ipmodemd"
    modem "timberwolf"
}}
"#
    ));
    let names = |programs: Vec<(&'static str, &crate::programs::CommandLine)>| {
        programs.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
    };
    assert_eq!(names(sc.programs.packetd_and_its_modems()), ["modem", "ipmodemd", "packetd"]);
    assert_eq!(names(sc.programs.clients_of_packetd()), ["aprsd", "ipgated", "kissemud"]);
}

#[test]
fn a_station_that_names_no_program_has_none_started() {
    assert_eq!(accept("").programs, crate::programs::Programs::default());
}

#[test]
fn packetd_and_its_clients_are_started_only_for_a_station_that_says_where_packetd_is() {
    for program in ["packetd", "aprsd", "ipgated", "kissemud"] {
        assert_eq!(
            value_error(&format!("programs {{ {program} \"{program}\" }}")),
            format!("missing tnc, which programs.{program} needs")
        );
    }
    accept("programs { modem \"timberwolf\"; ipmodemd \"ipmodemd\"; }");
}

const LSOCKEMUD: &str = r#"
lsockemud {
    interface "ax0" { ax25 { port "vhf"; id "N7LEM-3"; }; }
    interface "nr0" { netrom { id "N7LEM-5"; alias "LEMLNX"; }; }
    interface "rose0" { rose { address "3100617001"; }; }
    user 1000 "N7LEM"
}
"#;

#[test]
fn a_station_with_an_lsockemud_stanza_has_its_interfaces_and_users() {
    assert_eq!(accept(TNC).lsockemud, None);
    let nodes = "netrom { id \"N7LEM-3\" }\nrose { ax25 \"N7LEM\"; address \"3100555123\" }";
    let lsockemud = accept(&format!("{TNC}{nodes}{LSOCKEMUD}")).lsockemud.unwrap();
    assert_eq!(lsockemud.socket, std::path::PathBuf::from("/run/lsockemud/lsockemud.sock"));
    let interfaces: Vec<String> = lsockemud
        .interfaces
        .iter()
        .map(|interface| format!("{} {}", interface.name, interface.addressing))
        .collect();
    assert_eq!(
        interfaces,
        ["ax0 ax25 N7LEM-3 on vhf", "nr0 netrom N7LEM-5 alias LEMLNX", "rose0 rose 3100617001"]
    );
    assert_eq!(lsockemud.users.len(), 1);
}

#[test]
fn an_error_in_the_lsockemud_stanza_names_the_stanza() {
    let refused =
        |stanza: &str| parse(&format!("{TNC}lsockemud {{ {stanza} }}")).unwrap_err().to_string();
    assert_eq!(
        refused("interface \"nr0\" { netrom {} }"),
        "the lsockemud stanza: missing interface netrom id"
    );
    assert_eq!(
        refused("user 1000 \"N7LEM-16\""),
        "the lsockemud stanza: user = \"N7LEM-16\": SSID out of range (0-15): 16"
    );
}

#[test]
fn lsockemud_is_started_only_for_a_station_that_says_where_packetd_is() {
    assert_eq!(value_error("lsockemud {}"), "missing tnc, which lsockemud needs");
}

#[test]
fn an_interface_of_lsockemuds_has_an_address_nothing_else_has_and_a_node_of_its_protocol() {
    let nr0 = "lsockemud { interface \"nr0\" { netrom { id \"N7LEM-5\" } } }";
    let rose0 = "lsockemud { interface \"rose0\" { rose { address \"3100617001\" } } }";
    let refused = |rest: &str| parse(&format!("{TNC}{rest}")).unwrap_err().to_string();
    assert_eq!(
        refused(&format!("netrom {{ id \"N7LEM-5\" }}\n{nr0}")),
        "the netrom block and lsockemud's interface nr0 are both configured at N7LEM-5"
    );
    assert_eq!(
        refused(&format!("rose {{ ax25 \"N7LEM\"; address \"3100617001\" }}\n{rose0}")),
        "the rose block and lsockemud's interface rose0 are both configured at 3100617001"
    );
    assert_eq!(
        refused(&format!(
            "netrom {{ id \"N7LEM-3\" }}\nreserve {{ address netrom \"N7LEM-5\" }}\n{nr0}"
        )),
        "the reserve stanza and lsockemud's interface nr0 are both configured at N7LEM-5"
    );
    assert_eq!(
        refused(&format!(
            "rose {{ ax25 \"N7LEM\"; address \"3100555123\" }}\n\
             reserve {{ address rose \"3100617001\" }}\n{rose0}"
        )),
        "the reserve stanza and lsockemud's interface rose0 are both configured at 3100617001"
    );
    assert_eq!(
        refused(&format!("port \"vhf\" {{ address \"N7LEM\" }}\n{nr0}")),
        "missing required parameter: netrom, which lsockemud's interface nr0 needs for N7LEM-5"
    );
}

#[test]
fn a_station_that_leaves_its_identity_to_packetctl_may_have_a_netrom_interface() {
    let config = accept(&format!(
        "{TNC}lsockemud {{ interface \"nr0\" {{ netrom {{ id \"N7LEM-5\" }} }} }}"
    ));
    assert_eq!(config.lsockemud.unwrap().interfaces.len(), 1);
}

#[test]
fn a_program_with_an_empty_path_is_refused() {
    assert_eq!(
        value_error("programs { modem \"\" }"),
        "programs.modem = \"\": a program path must not be empty"
    );
}

#[test]
fn the_patterns_that_refuse_a_message_and_those_that_hold_it_are_each_kept_together() {
    let stanza = r#"
filters {
    rej_from { - "N7*"; }
    rej_to { - "SPAM"; }
    rej_at { - "*.USA.*"; }
    rej_bid { - "1234*"; }
    hold_from { - "VK2DOT"; }
    hold_to { - "SYSOP"; }
    hold_at { - "WW"; }
    hold_bid { - "*_VK2DOT"; }
}
"#;
    let filters = MailConfig::parse(&stanza.parse().unwrap()).unwrap().filters;
    let patterns = |from: &str, to: &str, at: &str, bid: &str| crate::MailPatterns {
        from: vec![from.into()],
        to: vec![to.into()],
        at: vec![at.into()],
        bid: vec![bid.into()],
    };
    assert_eq!(filters.reject, patterns("N7*", "SPAM", "*.USA.*", "1234*"));
    assert_eq!(filters.hold, patterns("VK2DOT", "SYSOP", "WW", "*_VK2DOT"));
}
