// SPDX-License-Identifier: ISC

use super::*;

fn parsed(text: &str) -> Result<Config, ConfigError> {
    Config::parse(&text.parse().unwrap())
}

#[test]
fn a_stanza_names_the_station_and_where_the_files_are() {
    assert_eq!(
        parsed("id \"n7lem-1\"\nstorage \"/var/lib/station\"\n").unwrap(),
        Config {
            id: station::Id::parse("N7LEM-1").unwrap(),
            storage: "/var/lib/station".into(),
            packet_logs: None,
            isp_gateway: false,
            mail: None,
        }
    );
}

#[test]
fn a_stanza_says_whether_the_station_has_an_internet_gateway() {
    let station = "id \"N7LEM\"\nstorage \"/srv/mail\"\n";
    assert!(parsed(&format!("{station}isp_gateway #true\n")).unwrap().isp_gateway);
    assert!(!parsed(&format!("{station}isp_gateway #false\n")).unwrap().isp_gateway);
}

#[test]
fn a_stanza_without_either_is_refused() {
    assert_eq!(
        parsed("storage \"/x\"\n").unwrap_err().to_string(),
        "missing required parameter: messagesd.id"
    );
    assert_eq!(
        parsed("id \"N7LEM\"\n").unwrap_err().to_string(),
        "missing required parameter: messagesd.storage"
    );
}

#[test]
fn an_id_that_is_not_an_address_is_refused() {
    let refused = parsed("id \"?\"\nstorage \"/x\"\n").unwrap_err();
    let refused = refused.to_string();
    assert!(refused.starts_with("invalid value for messagesd.id: '?' ("), "{refused}");
}

#[test]
fn a_station_with_a_bbs_gives_its_rules_and_where_the_packet_logs_are() {
    let stanza = "id \"N7LEM\"\nstorage \"/srv/mail\"\npacket_logs \"/var/log/urf\"\nbbs {\n    \
                  filters {\n        rej_to {\n            - \"SPAM\"\n        }\n    }\n    \
                  forward_remote {\n        id \"W1AW\"\n    }\n}\n";
    let Config { packet_logs, mail, .. } = parsed(stanza).unwrap();
    assert_eq!(packet_logs, Some("/var/log/urf".into()));
    let mail = mail.expect("the rules of the BBS");
    assert_eq!(mail.filters.rej_to, ["SPAM"]);
    let partners: Vec<String> = mail.forward_remotes.iter().map(|r| r.id.to_string()).collect();
    assert_eq!(partners, ["W1AW"]);
}

#[test]
fn a_bbs_whose_rules_do_not_read_is_refused() {
    let stanza = "id \"N7LEM\"\nstorage \"/srv/mail\"\nbbs {\n    forward_remote {\n        \
                  id \"?\"\n    }\n}\n";
    assert!(parsed(stanza).is_err());
}
