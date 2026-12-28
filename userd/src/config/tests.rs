// SPDX-License-Identifier: ISC

use super::*;

fn parsed(text: &str) -> Result<Config, Error> {
    Config::parse(&text.parse().unwrap())
}

#[test]
fn a_stanza_names_where_the_files_are_and_what_a_password_costs_to_hash() {
    assert_eq!(
        parsed(
            "storage \"/var/lib/station\"\npassword_hash {\n    memory_kib 65536\n    passes 3\n    lanes 4\n}\n"
        ),
        Ok(Config {
            storage: "/var/lib/station".into(),
            password_hash: Params::new(65536, 3, 4, None).unwrap(),
        })
    );
}

#[test]
fn a_stanza_that_says_nothing_of_the_hash_has_the_usual_one() {
    assert_eq!(
        parsed("storage \"/x\"\n"),
        Ok(Config { storage: "/x".into(), password_hash: Params::DEFAULT })
    );
}

#[test]
fn a_stanza_without_storage_or_with_a_hash_that_is_none_is_refused() {
    assert_eq!(parsed("").unwrap_err().to_string(), "missing storage");
    let refused = parsed("storage \"/x\"\npassword_hash { memory_kib 8; passes 2; lanes 2 }\n");
    assert_eq!(
        refused.unwrap_err().to_string(),
        "password_hash = \"m=8,t=2,p=2\": memory cost is too small"
    );
}

#[test]
fn the_stanza_stationd_gives_userd_is_one_it_can_read() {
    let station = "station { id \"N7LEM\"; sockets \"/run/urf\"; storage \"/var/lib/urf\"; \
                   password_hash { memory_kib 64; passes 1; lanes 1 } }";
    let station = urf_config::parse_kdl_station_config(station).unwrap().into_config();
    let read = |station: &urf_config::Config| {
        Config::parse(&urf::service::stanza("userd", &station.userd_stanza()).unwrap())
    };
    let password_hash = Params::new(64, 1, 1, None).unwrap();
    assert_eq!(read(&station), Ok(Config { storage: "/var/lib/urf".into(), password_hash }));
}
