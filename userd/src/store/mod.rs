// SPDX-License-Identifier: ISC

pub mod numbers;
pub mod profile;
mod schema;
pub mod wp;

#[cfg(test)]
mod processes_tests;

use std::path::Path;

use bstr::{BStr, BString};
use urf::station;
use urf_mail::{ha, message};
use urf_store::error::corrupt;
use urf_store::{Octets, StoreError, db_path, opened};

use crate::identity;

pub const IDENTITIES: &str = "identity.db";
const PROFILES: &str = "profiles_node.db";

#[derive(Clone)]
pub struct Stores {
    pub identity: identity::store::Handle,
    pub profiles: profile::Handle,
    pub wp: wp::Handle,
    pub numbers: numbers::Handle,
}

impl Stores {
    pub fn open(dir: &Path) -> Result<Self, StoreError> {
        let identities = db_path(dir, IDENTITIES)?;
        let profiles = db_path(dir, PROFILES)?;
        std::thread::scope(|scope| {
            let identity = scope.spawn(|| identity::store::Handle::open(&identities));
            let profiles = profile::Handle::open(&profiles);
            let identity = opened(identity)?;
            let profiles = profiles?;
            Ok(Self { identity, wp: profiles.white_pages(), numbers: profiles.numbers(), profiles })
        })
    }
}

fn written_homebbs(at: Option<&message::At>) -> Octets<&[u8]> {
    Octets(at.map_or(b"", |at| at.as_bstr()))
}

fn octets(row: &rusqlite::Row<'_>, column: &str) -> rusqlite::Result<BString> {
    row.get(column).map(|Octets(text)| text)
}

fn read_homebbs(
    call: &station::Callsign,
    column: &str,
    text: &BStr,
) -> rusqlite::Result<Option<message::At>> {
    message::blank_or::parse(text)
        .map_err(|_| corrupt(format!("{call}: {column}: {text:?} is not a BBS")))
}

fn read_hier(
    call: &station::Callsign,
    column: &str,
    text: &BStr,
) -> rusqlite::Result<Option<ha::Bbs>> {
    message::blank_or::parse(text)
        .map_err(|_| corrupt(format!("{call}: {column}: {text:?} is not a hierarchical address")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_store_opens_in_a_fresh_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("db");
        let stores = Stores::open(&data).unwrap();
        let mut made: Vec<String> = std::fs::read_dir(&data)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".db"))
            .collect();
        made.sort();
        assert_eq!(made, ["identity.db", "profiles_node.db"]);
        assert_eq!(stores.profiles.all_profiles().unwrap(), []);
    }

    #[test]
    fn a_store_that_cannot_be_opened_fails_the_opening() {
        for name in ["identity.db", "profiles_node.db"] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir(dir.path().join(name)).unwrap();
            assert!(Stores::open(dir.path()).is_err());
        }
    }
}
