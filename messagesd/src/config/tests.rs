// SPDX-License-Identifier: ISC

use super::*;

fn parsed(text: &str) -> Result<Config, ConfigError> {
    Config::parse(&text.parse().unwrap())
}

#[test]
fn a_stanza_names_the_station_and_where_the_files_and_the_helpers_are() {
    assert_eq!(
        parsed(
            "id \"n7lem-1\"\nstorage \"/var/lib/station\"\nlibexec \"/usr/local/libexec/urf\"\n"
        )
        .unwrap(),
        Config {
            id: "N7LEM-1".parse::<station::Id>().unwrap(),
            storage: "/var/lib/station".into(),
            helpers: Helpers::parse("/usr/local/libexec/urf").unwrap(),
            gateway: None,
            mail: MailConfig::default(),
        }
    );
}

#[test]
fn a_stanza_says_whether_the_station_has_an_internet_gateway_and_whose_mail_it_carries() {
    let gateway = |line: &str| {
        let stanza = format!(
            "id \"N7LEM\"\nstorage \"/srv/mail\"\nlibexec \"/usr/local/libexec/urf\"\n{line}\n"
        );
        parsed(&stanza).map(|config| config.gateway).map_err(|e| e.to_string())
    };
    assert_eq!(gateway(""), Ok(None));
    assert_eq!(gateway("isp_gateway"), Ok(Some(Gateway { bbs: None })));
    assert_eq!(
        gateway("isp_gateway \"ampr.org\""),
        Ok(Some(Gateway { bbs: message::At::new("AMPR.ORG") }))
    );
    assert_eq!(
        gateway("isp_gateway \"ampr org\""),
        Err("invalid value for messagesd.isp_gateway: 'ampr org' (is not the name of a BBS)"
            .to_owned())
    );
}

#[test]
fn a_stanza_without_one_of_them_is_refused() {
    assert_eq!(
        parsed("storage \"/x\"\n").unwrap_err().to_string(),
        "missing required parameter: messagesd.id"
    );
    assert_eq!(
        parsed("id \"N7LEM\"\n").unwrap_err().to_string(),
        "missing required parameter: messagesd.storage"
    );
    assert_eq!(
        parsed("id \"N7LEM\"\nstorage \"/x\"\n").unwrap_err().to_string(),
        "missing required parameter: messagesd.libexec"
    );
}

#[test]
fn a_directory_of_helpers_that_is_not_an_absolute_path_is_refused() {
    let refused = parsed("id \"N7LEM\"\nstorage \"/x\"\nlibexec \"libexec\"\n").unwrap_err();
    assert_eq!(
        refused.to_string(),
        "invalid value for messagesd.libexec: 'libexec' (is not an absolute path)"
    );
}

#[test]
fn an_id_that_is_not_an_address_is_refused() {
    let refused = parsed("id \"?\"\nstorage \"/x\"\nlibexec \"/y\"\n").unwrap_err();
    let refused = refused.to_string();
    assert!(refused.starts_with("invalid value for messagesd.id: '?' ("), "{refused}");
}

#[test]
fn a_station_with_a_bbs_gives_its_rules() {
    let stanza = "id \"N7LEM\"\nstorage \"/srv/mail\"\nlibexec \"/usr/local/libexec/urf\"\nbbs {\n    \
                  filters {\n        rej_to {\n            - \"SPAM\"\n        }\n    }\n    \
                  forward_remote {\n        id \"W1AW\"\n    }\n}\n";
    let mail = parsed(stanza).unwrap().mail;
    assert_eq!(mail.filters.reject.to, ["SPAM"]);
    let partners: Vec<String> = mail.forward_remotes.iter().map(|r| r.id.to_string()).collect();
    assert_eq!(partners, ["W1AW"]);
}

#[test]
fn a_bbs_whose_rules_do_not_read_is_refused() {
    let stanza = "id \"N7LEM\"\nstorage \"/srv/mail\"\nlibexec \"/usr/local/libexec/urf\"\nbbs {\n    forward_remote {\n        \
                  id \"?\"\n    }\n}\n";
    assert!(parsed(stanza).is_err());
}
