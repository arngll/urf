// SPDX-License-Identifier: ISC

#[test]
fn the_inventory_names_each_section_by_the_path_it_is_first_reached_on() {
    let inventory = super::inventory();
    let listener = |name: &str| {
        inventory.iter().filter(|p| p.starts_with(&format!("{name}."))).cloned().collect::<Vec<_>>()
    };
    assert_eq!(
        listener("services.telnet"),
        [
            "services.telnet.address",
            "services.telnet.address.tls",
            "services.telnet.address.tls.cert",
            "services.telnet.address.tls.key",
            "services.telnet.transmit",
        ]
    );
    assert_eq!(listener("services.finger"), ["services.finger.address"]);
    assert_eq!(listener("telnet"), Vec::<String>::new());
    assert!(!inventory.iter().any(|p| p.as_str() == "telnet"), "no service at the top level");
}

use super::*;

/// Audit a config, returning the report or `None` when accepted.
fn report(kdl: &str) -> Option<String> {
    let doc: KdlDocument = kdl.parse().expect("valid KDL");
    match validate(kdl, &doc) {
        Ok(()) => None,
        Err(e) => Some(e.to_string()),
    }
}

fn refusal(problem: &str) -> Option<String> {
    Some(format!("configuration does not match the schema:\n  {problem}"))
}

#[test]
fn each_binary_refuses_the_keys_the_other_reads_and_says_where_they_go() {
    let kdl = "station {\n    id \"N7LEM\"\n    ctext \"hi\"\n}\nsessions {\n    address unix \"/run/s\"\n}\nisp {\n    pop3_host \"p\"\n}\nservices {\n    telnet {\n        address tcp \"*\" 8010\n    }\n    spawn \"WX\" {\n        command \"/bin/wx\"\n    }\n}\n";
    let doc: KdlDocument = kdl.parse().unwrap();
    assert_eq!(
        misplaced(kdl, &doc, Owner::Daemon),
        [
            "line 3: ctext in station belongs in ubbnode's config (ubbnode.kdl)",
            "line 8: isp at the top level belongs in ubbnode's config (ubbnode.kdl)",
            "line 12: telnet in services belongs in ubbnode's config (ubbnode.kdl)",
            "line 15: spawn in services belongs in ubbnode's config (ubbnode.kdl)",
        ]
    );
    assert_eq!(
        misplaced(kdl, &doc, Owner::Node),
        [
            "line 5: sessions at the top level belongs in the stationd daemon's config (stationd.kdl)",
        ]
    );
    assert_eq!(misplaced(kdl, &doc, Owner::Either), Vec::<String>::new());
}

#[test]
fn the_password_hash_work_factor_belongs_to_ubbnode() {
    let kdl = "station {\n    id \"N7LEM\"\n    password_hash {\n        passes 3\n    }\n}\n";
    let doc: KdlDocument = kdl.parse().unwrap();
    assert_eq!(
        misplaced(kdl, &doc, Owner::Daemon),
        ["line 3: password_hash in station belongs in ubbnode's config (ubbnode.kdl)"]
    );
    assert_eq!(misplaced(kdl, &doc, Owner::Node), Vec::<String>::new());
}

#[test]
fn a_key_set_twice_in_a_section_is_reported() {
    let err = report("station { id \"A\"\n id \"B\" }").expect("duplicate");
    assert_eq!(err.lines().last().unwrap().trim(), "line 2: \"id\" is already set in station");
    let err = report("services { bbs { maint { interval \"1h\"\n interval { secs 10 } } } }")
        .expect("duplicate");
    assert_eq!(
        err.lines().last().unwrap().trim(),
        "line 2: \"interval\" is already set in services > bbs > maint"
    );
    let err =
        report("services { bbs { filters { bad_words { - \"A\" }\n bad_words { - \"B\" } } } }")
            .expect("duplicate");
    assert_eq!(
        err.lines().last().unwrap().trim(),
        "line 2: \"bad_words\" is already set in services > bbs > filters"
    );
}

#[test]
fn keys_that_repeat_by_design_are_not_duplicates() {
    assert_eq!(
        report(
            r#"
services {
    telnet {
        address tcp "127.0.0.1" 8010
        address tcp "::1" 8010
    }
    bbs {
        address ax25 "N7LEM-1"
        address ax25 "N7LEM-2"
        address netrom "LEMBBS" quality=200
        address netrom "LEMBB2" quality=100
        forward_remote { id "A" }
        forward_remote { id "B" }
    }
    spawn "A" { command "/bin/a" }
    spawn "B" { command "/bin/b" }
}
"#
        ),
        None
    );
}

#[test]
fn a_misspelled_property_is_reported_with_the_intended_one() {
    let err =
        report("services { bbs { address netrom \"HUB\" qualiti=200 } }").expect("bad property");
    assert_eq!(
        err.lines().last().unwrap().trim(),
        "line 1: unknown property \"qualiti\" on \"address netrom\" in services > bbs \
             (did you mean \"quality\"?)"
    );
    let err = report("station { id \"A\" alias=\"x\" }").expect("bad property");
    assert_eq!(
        err.lines().last().unwrap().trim(),
        "line 1: \"id\" in station takes no properties, got \"alias\""
    );
}

#[test]
fn the_number_of_values_is_audited() {
    let err = report("station { id \"A\" \"B\" }").expect("extra value");
    assert_eq!(
        err.lines().last().unwrap().trim(),
        "line 1: \"id\" in station takes 1 value, got 2"
    );
    let err = report("services { telnet { address tcp \"127.0.0.1\" } }").expect("short binding");
    assert_eq!(
        err.lines().last().unwrap().trim(),
        "line 1: \"address tcp\" in services > telnet takes 2 values, got 1"
    );
    let err = report("services { bbs { forward_remote { id \"A\"\n abtp \"x\" } } }")
        .expect("positional");
    assert_eq!(
        err.lines().last().unwrap().trim(),
        "line 2: \"abtp\" in services > bbs > forward_remote takes no values, got 1"
    );
    let err = report("services { spawn { command \"/bin/a\" } }").expect("no name");
    assert_eq!(
        err.lines().last().unwrap().trim(),
        "line 1: \"spawn\" in services takes 1 value, got 0"
    );
    let err = report("services { spawn \"A\" { command } }").expect("no program");
    assert_eq!(
        err.lines().last().unwrap().trim(),
        "line 1: \"command\" in services > spawn takes at least 1 value, got 0"
    );
    let err = report("services { bbs { filters { bad_words { - \"A\" \"B\" } } } }")
        .expect("two-value item");
    assert_eq!(
        err.lines().last().unwrap().trim(),
        "line 1: item in services > bbs > filters > bad_words takes 1 value, got 2"
    );
    let err = report("services { bbs { ftp { address tcp \"*\" 21\n passive_ports 50000 } } }")
        .expect("one port");
    assert_eq!(
        err.lines().last().unwrap().trim(),
        "line 2: \"passive_ports\" in services > bbs > ftp takes 2 values, got 1"
    );
}

#[test]
fn the_forms_the_parser_reads_pass_the_argument_audit() {
    assert_eq!(
        report(
            r#"
station { id "N7LEM" }
services {
    bbs {
        maint { interval "1h" }
        lifetime_from { - { call "W1AW"; days 30 } }
        forward_remote {
            id "VK2DOT"
            ax25 port=1 via="A,B"
            abtp password="s3cret" id="VK2DOT-3"
        }
        address ax25 "N7LEM-1"
        address netrom "LEMBBS" quality=200
        ftp { address tcp "*" 21; passive_ports 50000 50100 }
    }
    telnet { address tcp "127.0.0.1" 8010 }
    http { address tcp "*" 8443 { tls { cert "c.pem"; key "k.pem" } } }
    spawn "WX" { command "/usr/local/bin/wx" "--raw" }
}
"#
        ),
        None
    );
    assert_eq!(report("services { bbs { maint { interval { secs 3600 } } } }"), None);
}

#[test]
fn config_nothing_reads_is_not_accepted() {
    for (kdl, problem) in [
        ("wl2k { enabled #true }", "line 1: unknown key \"wl2k\" at the top level"),
        ("logging { save_mh #true }", "line 1: unknown key \"logging\" at the top level"),
        ("node_enabled #true", "line 1: unknown key \"node_enabled\" at the top level"),
        ("host_cmd_enabled #true", "line 1: unknown key \"host_cmd_enabled\" at the top level"),
        ("autosave #true", "line 1: unknown key \"autosave\" at the top level"),
        ("simple #true", "line 1: unknown key \"simple\" at the top level"),
        ("buffers 500", "line 1: unknown key \"buffers\" at the top level"),
        (
            "sessions { address unix \"/run/s\" }",
            "line 1: unknown key \"sessions\" at the top level",
        ),
        (
            "daemon { address unix \"/run/s\" }",
            "line 1: unknown key \"daemon\" at the top level",
        ),
        (
            "embedded_configs { a \"1\" }",
            "line 1: unknown key \"embedded_configs\" at the top level",
        ),
        (
            "services { upnp { upnp_mapping { protocol \"TCP\" } } }",
            "line 1: unknown key \"upnp_mapping\" in services > upnp",
        ),
        (
            "station { srp_enable_internode #true }",
            "line 1: unknown key \"srp_enable_internode\" in station",
        ),
    ] {
        assert_eq!(report(kdl), refusal(problem), "{kdl}");
    }
    assert_eq!(
        report(
            "netrom { id \"N7LEM-2\" }\nservices { aprs { address url \"http://127.0.0.1:60053\"; icon_file \"x\" } }"
        ),
        None
    );
    assert_eq!(report("services { upnp {} }"), None);
}

#[test]
fn the_sections_the_station_stanza_replaced_are_not_accepted() {
    for (kdl, problem) in [
        ("identity { node_id \"N7LEM\" }", "line 1: unknown key \"identity\" at the top level"),
        (
            "beacons { ctext \"hi\" }",
            "line 1: unknown key \"beacons\" at the top level (services belong under `services`)",
        ),
        ("location { locator \"FN20xx\" }", "line 1: unknown key \"location\" at the top level"),
        ("storage { sqlite_data_dir \"/x\" }", "line 1: unknown key \"storage\" at the top level"),
    ] {
        assert_eq!(report(kdl), refusal(problem), "{kdl}");
    }
    assert_eq!(
        report(
            "station { id \"N7LEM\"; ctext \"hi\"; info \"x\"; locator \"FN20xx\"; storage \"/x\" }"
        ),
        None
    );
}

#[test]
fn the_bbs_is_one_service_under_services() {
    assert_eq!(
        report("bbs { personal_lifetime_days 60 }"),
        refusal("line 1: unknown key \"bbs\" at the top level (services belong under `services`)"),
        "the bbs is a service"
    );
    assert_eq!(
        report("services { smtp { address tcp \"*\" 25 } }"),
        refusal("line 1: unknown key \"smtp\" in services (did you mean \"http\"?)"),
        "a protocol is the BBS's"
    );
    assert_eq!(
        report(
            "services { bbs { personal_lifetime_days 60; address ax25 \"N7LEM-1\"; smtp { address tcp \"*\" 25 } } }"
        ),
        None
    );
}

#[test]
fn an_address_names_its_kind() {
    assert_eq!(
        report(
            r#"
services {
    telnet {
        address tcp "127.0.0.1" 8010
        address tcp "*" 8443 { tls { cert "c.pem"; key "k.pem" } }
    }
    node {
        address ax25 "N7LEM-2"
        address netrom "LEMHUB" quality=200
        address tcp "127.0.0.1" 8023
    }
}
tnc {
    address unix "/run/packetd/sessions.sock"
}
"#
        ),
        None
    );
    assert_eq!(report("tnc { address url \"http://127.0.0.1:50052\" }"), None);
    let cases = [
        (
            "services { telnet { tcp \"127.0.0.1\" 8010 } }",
            "line 1: unknown key \"tcp\" in services > telnet",
        ),
        ("services { telnet { port 8010 } }", "line 1: unknown key \"port\" in services > telnet"),
        (
            "services { node { address { ax25 \"N7LEM-2\" } } }",
            "line 1: \"address\" in services > node takes a kind: ax25, netrom or tcp",
        ),
        (
            "services { telnet { address tpc \"127.0.0.1\" 8010 } }",
            "line 1: unknown address kind \"tpc\" in services > telnet (did you mean \"tcp\"?)",
        ),
        (
            "services { telnet { address ax25 \"N7LEM\" } }",
            "line 1: unknown address kind \"ax25\" in services > telnet; a telnet address is tcp",
        ),
        (
            "services { telnet { address tcp \"127.0.0.1\" } }",
            "line 1: \"address tcp\" in services > telnet takes 2 values, got 1",
        ),
        (
            "services { bbs { address netrom \"HUB\" qualiti=200 } }",
            "line 1: unknown property \"qualiti\" on \"address netrom\" in services > bbs (did you mean \"quality\"?)",
        ),
        (
            "services { node { address ax25 \"N7LEM-2\" { junk 1 } } }",
            "line 1: \"address ax25\" in services > node takes a value, not a block",
        ),
        (
            "services { telnet { address tcp \"*\" 1 { tls { certt \"c\" } } } }",
            "line 1: unknown key \"certt\" in services > telnet > address > tls (did you mean \"cert\"?)",
        ),
        (
            "tnc { address tcp \"127.0.0.1\" 50052 }",
            "line 1: unknown address kind \"tcp\" in tnc; a tnc address is url or unix",
        ),
    ];
    assert_eq!(cases.map(|(kdl, _)| report(kdl)), cases.map(|(_, problem)| refusal(problem)));
}

#[test]
fn upnp_is_a_service() {
    assert_eq!(
        report("upnp { enabled #true }"),
        refusal("line 1: unknown key \"upnp\" at the top level (services belong under `services`)"),
        "upnp is a service"
    );
    assert_eq!(report("services { upnp {} }"), None);
    assert_eq!(
        report("services { upnp { enabled #true } }"),
        refusal("line 1: unknown key \"enabled\" in services > upnp"),
        "presence is enough"
    );
}

#[test]
fn tls_is_at_the_top_level() {
    assert_eq!(
        report("station { id \"N7LEM\"; tls { auto_cert #true } }"),
        refusal("line 1: unknown key \"tls\" in station"),
        "tls left the station stanza"
    );
    assert_eq!(report("tls { auto_cert #true }"), None);
}

#[test]
fn srp_is_the_bbs_s_own() {
    assert_eq!(
        report("station { id \"N7LEM\"; srp_enable_bbs #true }"),
        refusal("line 1: unknown key \"srp_enable_bbs\" in station"),
        "srp_enable_bbs left the station stanza"
    );
    assert_eq!(report("services { bbs { srp #true } }"), None);
}

#[test]
fn config_the_binary_sets_itself_is_not_accepted() {
    for (kdl, problem) in [
        (
            "services { spawn \"X\" { command \"/bin/x\"; timeout 5 } }",
            "line 1: unknown key \"timeout\" in services > spawn",
        ),
        (
            "station { config_file_path \"/etc/ubbnode.kdl\" }",
            "line 1: unknown key \"config_file_path\" in station",
        ),
        (
            "station { data_dir \"/var/lib/ubbnode\" }",
            "line 1: unknown key \"data_dir\" in station",
        ),
    ] {
        assert_eq!(report(kdl), refusal(problem), "{kdl}");
    }
    assert_eq!(report("station { storage \"/var/lib/ubbnode/db\" }"), None);
}

#[test]
fn distance_counts_a_transposition_as_one_slip() {
    assert_eq!(strsim::osa_distance("tsl", "tls"), 1);
    assert_eq!(strsim::osa_distance("node_idd", "node_id"), 1);
    assert_eq!(strsim::osa_distance("", ""), 0);
    assert_eq!(strsim::osa_distance("abc", ""), 3);
}

#[test]
fn transposed_key_suggests_the_key_transposed() {
    let err = report("tsl { auto_cert #true }").expect("unknown key");
    assert_eq!(
        err,
        "configuration does not match the schema:\n  line 1: unknown key \"tsl\" at the top level (did you mean \"tls\"?)"
    );
}

#[test]
fn truncated_section_suggests_its_completion() {
    let err = report("telem { log_filter \"debug\" }").expect("unknown key");
    assert_eq!(
        err,
        "configuration does not match the schema:\n  line 1: unknown key \"telem\" at the top level (did you mean \"telemetry\"?)"
    );
}

#[test]
fn report_names_the_line() {
    let err = report(
        r#"station {
    id "N7LEM"
    locater "FN20xx"
}
"#,
    )
    .expect("unknown key");
    assert_eq!(
        err,
        "configuration does not match the schema:\n  line 3: unknown key \"locater\" \
             in station (did you mean \"locator\"?)"
    );
}

#[test]
fn every_problem_is_reported_together() {
    let err = report(
        r#"station {
    locater "FN20xx"
}
telemetryy {
    log_filter "debug"
}
"#,
    )
    .expect("unknown keys");
    assert_eq!(
        err,
        "configuration does not match the schema:\n  line 2: unknown key \"locater\" \
             in station (did you mean \"locator\"?)\n  line 4: unknown key \"telemetryy\" \
             at the top level (did you mean \"telemetry\"?)"
    );
}

#[test]
fn packetd_is_configured_as_the_tnc() {
    assert_eq!(
        report("engine { address \"http://127.0.0.1:9100\" }"),
        refusal("line 1: unknown key \"engine\" at the top level"),
        "engine is not a key"
    );
    assert_eq!(report("tnc { address url \"http://127.0.0.1:9100\" }"), None);
}

#[test]
fn a_misspelled_tnc_key_is_reported_with_its_line() {
    assert_eq!(
        report("tnc {\n    adress \"http://127.0.0.1:9100\"\n}\n").expect("unknown key"),
        "configuration does not match the schema:\n  line 2: unknown key \"adress\" \
             in tnc (did you mean \"address\"?)"
    );
}

#[test]
fn a_value_key_may_not_have_a_block() {
    assert_eq!(
        report("station { id \"N7LEM\" { surprise 1 } }"),
        refusal("line 1: \"id\" in station takes a value, not a block")
    );
}

#[test]
fn a_block_key_must_have_a_block() {
    assert_eq!(report("station\n"), refusal("line 1: \"station\" at the top level takes a block"));
}

#[test]
fn a_section_may_not_be_configured_twice() {
    assert_eq!(
        report(
            r#"station {
    id "N7LEM"
}
station {
    netrom { id "N7LEM-2" }
}
"#,
        ),
        refusal("line 4: \"station\" is already configured at the top level"),
        "the inner key is not blamed"
    );
}

#[test]
fn an_empty_block_does_not_hide_the_next_one() {
    assert_eq!(
        report("isp { }\nisp { enabled #true }\n"),
        refusal("line 2: \"isp\" is already configured at the top level")
    );
}

#[test]
fn repeated_blocks_are_allowed_where_the_schema_says_so() {
    assert_eq!(
        report(
            r#"services {
    spawn "WX" {
        command "/bin/wx"
    }
    spawn "NEWS" {
        command "/bin/news"
    }
}
"#
        ),
        None
    );
}

#[test]
fn junk_in_a_losing_alternative_is_still_reported() {
    assert_eq!(
        report(
            r#"services {
    chat {
        welcome "in services"
    }
}
chat {
    welcome "at the top level"
}
"#,
        ),
        refusal("line 6: unknown key \"chat\" at the top level (services belong under `services`)"),
        "a service at the top level"
    );
}

#[test]
fn a_dash_list_says_what_it_takes() {
    assert_eq!(
        report("services { bbs { filters { bad_words { call \"N7LEM\" } } } }"),
        refusal(
            "line 1: \"call\" in services > bbs > filters > bad_words: this list takes `- \"value\"` items"
        ),
        "named key in a list"
    );
}

#[test]
fn a_block_list_says_what_it_takes() {
    assert_eq!(
        report("services { bbs { lifetime_from { call \"N7LEM\" } } }"),
        refusal(
            "line 1: \"call\" in services > bbs > lifetime_from: this list takes `- { … }` items"
        ),
        "named key in a list"
    );
}

#[test]
fn junk_inside_a_dash_item_is_reported() {
    assert_eq!(
        report("services { bbs { lifetime_from { - { cal \"N7LEM\" } } } }"),
        refusal(
            "line 1: unknown key \"cal\" in services > bbs > lifetime_from (did you mean \"call\"?)"
        ),
        "junk in item"
    );
}

#[test]
fn the_aprs_service_is_the_daemon_and_the_icon_sheet() {
    assert_eq!(
        report(
            "services { aprs { address url \"http://127.0.0.1:60053\"; icon_file \"/srv/aprs/symbols.png\" } }"
        ),
        None
    );
    assert_eq!(
        report("services { aprs { id \"N7LEM-9\" } }"),
        refusal("line 1: unknown key \"id\" in services > aprs"),
        "APRS itself is aprsd's"
    );
    assert_eq!(
        report("station { position 47.6 }"),
        refusal("line 1: \"position\" in station takes 2 values, got 1"),
        "half a position"
    );
}

#[test]
fn a_misplaced_service_says_where_services_go() {
    assert_eq!(
        report("bbs { telnet { port 8010 } }"),
        refusal("line 1: unknown key \"bbs\" at the top level (services belong under `services`)"),
        "service inside the bbs"
    );
}

#[test]
fn tls_inside_a_binding_is_audited() {
    assert_eq!(
        report(
            r#"services {
    telnet {
        address tcp "127.0.0.1" 9000 {
            tls {
                certt "/c"
            }
        }
    }
}
"#,
        ),
        refusal(
            "line 5: unknown key \"certt\" in services > telnet > address > tls (did you mean \"cert\"?)"
        ),
        "junk in tls"
    );
}

#[test]
fn a_quoted_key_reads_as_its_bare_spelling() {
    assert_eq!(
        report("\"station\" { callsig \"N7LEM\" }"),
        refusal("line 1: unknown key \"callsig\" in station"),
        "no doubled quotes"
    );
}
