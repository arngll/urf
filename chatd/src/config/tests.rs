// SPDX-License-Identifier: ISC

use super::*;

fn parsed(text: &str) -> Result<Config, ConfigError> {
    Config::parse(&text.parse().unwrap())
}

#[test]
fn the_stanza_a_station_gives_chatd_is_read_back_as_the_conferences_configured() {
    let station = urf_config::parse_kdl_station_config(
        r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
netrom { id "N7LEM-3"; }
services {
    node { address netrom "LEMNOD" }
    chat {
        address ax25 "N7LEM-4"
        welcome "Welcome"
        link { remote "VK2DOT"; alias "RAZOR"; }
    }
    convers {
        address ax25 "N7LEM-6"
        host "n7lem"
        channel "wx" 5
        link "VK2DOT-1"
    }
}
"#,
    )
    .unwrap()
    .into_config();
    let stanza = urf::service::stanza("chatd", &station.chatd_stanza().unwrap()).unwrap();
    let services = station.services.unwrap();
    let expected = Config {
        id: "N7LEM".parse::<station::Id>().unwrap(),
        alias: Some(netrom::Alias::parse("LEMNOD").unwrap()),
        publisher: "/run/urf/conferences.sock".into(),
        chat: services.chat,
        convers: services.convers,
    };
    assert!(expected.chat.is_some() && expected.convers.is_some());
    assert_eq!(Config::parse(&stanza).unwrap(), expected);
}

#[test]
fn a_stanza_without_a_station_or_a_place_to_publish_is_refused() {
    assert_eq!(
        parsed("publisher \"/x\"\n").unwrap_err().to_string(),
        "missing required parameter: chatd.id"
    );
    assert_eq!(
        parsed("id \"N7LEM\"\n").unwrap_err().to_string(),
        "missing required parameter: chatd.publisher"
    );
}

#[test]
fn a_conference_that_is_not_configured_is_absent() {
    let config = parsed("id \"N7LEM\"\npublisher \"/x\"\nchat {\n}\n").unwrap();
    assert_eq!((config.alias, config.chat.is_some(), config.convers), (None, true, None));
}
