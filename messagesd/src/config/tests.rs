// SPDX-License-Identifier: ISC

use super::*;

fn parsed(text: &str) -> Result<Config, Error> {
    Config::parse(&text.parse().unwrap())
}

#[test]
fn a_stanza_names_the_station_and_where_the_files_are() {
    assert_eq!(
        parsed("id \"n7lem-1\"\nstorage \"/var/lib/station\"\n"),
        Ok(Config {
            id: station::Id::parse("N7LEM-1").unwrap(),
            storage: "/var/lib/station".into(),
        })
    );
}

#[test]
fn a_stanza_without_either_is_refused() {
    assert_eq!(parsed("storage \"/x\"\n").unwrap_err().to_string(), "missing id");
    assert_eq!(parsed("id \"N7LEM\"\n").unwrap_err().to_string(), "missing storage");
}

#[test]
fn an_id_that_is_not_an_address_is_refused() {
    let refused = parsed("id \"?\"\nstorage \"/x\"\n").unwrap_err();
    assert!(refused.to_string().starts_with("id = \"?\": "), "{refused}");
}
