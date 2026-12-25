// SPDX-License-Identifier: ISC

use rand::SeedableRng;
use rand::rngs::StdRng;
use urf::station::testing::who;

use super::*;
use crate::identity::{Role, Roles, Verified};
use urf::station::testing::id;

#[test]
fn an_invocation_serves_or_adds_a_sysop_to_the_station_a_file_configures() {
    let parse = |args: &[&str]| {
        Command::parse(args.iter().map(ToString::to_string)).map_err(|e| e.to_string())
    };
    let adding =
        |config: &str| Ok(Command::AddSysop { operator: who("N7LEM"), config: config.to_owned() });
    assert_eq!(parse(&[]), Ok(Command::Serve));
    assert_eq!(parse(&["add-sysop", "n7lem"]), adding("station.kdl"));
    assert_eq!(parse(&["add-sysop", "n7lem", "site.kdl"]), adding("site.kdl"));
    assert_eq!(parse(&["add-sysop"]), Err("missing argument".into()));
    assert_eq!(
        parse(&["add-sysop", "1234567890"]),
        Err("1234567890 is no callsign: callsign base too long (max 6 characters): 1234567890"
            .into())
    );
    assert_eq!(parse(&["remove"]), Err("unexpected argument \"remove\"".into()));
    assert_eq!(parse(&["--check"]), Err("invalid option '--check'".into()));
    assert_eq!(
        parse(&["add-sysop", "n7lem", "a.kdl", "b.kdl"]),
        Err("unexpected argument \"b.kdl\"".into())
    );
}

#[test]
fn an_invocation_sets_or_removes_a_users_totp_secret() {
    let parse = |args: &[&str]| {
        Command::parse(args.iter().map(ToString::to_string)).map_err(|e| e.to_string())
    };
    let config = || "station.kdl".to_owned();
    assert_eq!(
        parse(&["set-totp", "n7lem"]),
        Ok(Command::SetTotp { operator: who("N7LEM"), config: config() })
    );
    assert_eq!(
        parse(&["remove-totp", "n7lem"]),
        Ok(Command::RemoveTotp { operator: who("N7LEM"), config: config() })
    );
    assert_eq!(
        parse(&["set-totp", "n7lem", "site.kdl"]),
        Ok(Command::SetTotp { operator: who("N7LEM"), config: "site.kdl".into() })
    );
    assert_eq!(parse(&["set-totp"]), Err("missing argument".into()));
    assert_eq!(parse(&["remove-totp"]), Err("missing argument".into()));
}

#[test]
fn an_operator_is_shown_a_new_secret_in_base32_and_as_a_uri() {
    let secret = Secret::random(&mut StdRng::seed_from_u64(5));
    assert_eq!(
        enrollment(&id("N7LEM"), &who("KZ2X"), &secret),
        concat!(
            "secret: PIM7WLIJTKKVP56BBQXPXOFRAHM6B3EF\n",
            "otpauth://totp/N7LEM:KZ2X?secret=PIM7WLIJTKKVP56BBQXPXOFRAHM6B3EF&issuer=N7LEM\n",
        )
    );
}

#[test]
fn a_secret_set_is_in_the_file_userd_opens_until_it_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        storage: dir.path().join("data"),
        password_hash: crate::test_util::password_hash(),
    };
    let secret = Secret::random(&mut StdRng::seed_from_u64(5));
    let written = set_totp(&config, &who("KZ2X"), &secret).unwrap();
    assert_eq!(written, dir.path().join("data/identity.db"));

    let stores = crate::store::Stores::open(&config.storage).unwrap();
    let identity = crate::identity::Local::new(stores.identity);
    let checked = |code: &str| {
        let now = userd_client::profile::testing::NOW;
        identity.check_code(&who("KZ2X"), code.parse().unwrap(), now).unwrap()
    };
    assert_eq!(checked("823542"), Verified::Authenticated { roles: Roles::default() });

    assert_eq!(remove_totp(&config, &who("KZ2X")).unwrap(), written);
    assert!(!identity.has_totp(&who("KZ2X")).unwrap());
}

#[tokio::test]
async fn an_added_sysop_is_in_the_file_userd_opens() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        storage: dir.path().join("data"),
        password_hash: crate::test_util::password_hash(),
    };
    let written =
        add_sysop(&config, &mut StdRng::seed_from_u64(5), &who("KZ2X"), "s3cret").unwrap();
    assert_eq!(written, dir.path().join("data/identity.db"));

    let stores = crate::store::Stores::open(&config.storage).unwrap();
    let identity = crate::identity::Local::new(stores.identity);
    assert_eq!(
        identity.verify(&who("KZ2X"), "s3cret").await.unwrap(),
        Verified::Authenticated { roles: Role::Sysop.into() }
    );
}
