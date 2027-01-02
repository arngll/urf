// SPDX-License-Identifier: ISC

mod error;
pub mod hadr;
pub mod message;
mod schema;

#[cfg(test)]
mod processes_tests;

use std::path::Path;

use urf::station;
use urf_store::{StoreError, db_path, opened};

pub use error::Error;

#[derive(Clone)]
pub struct Stores {
    pub messages: message::Handle,
    pub hadr: hadr::Handle,
}

impl Stores {
    pub fn open(dir: &Path, bbs: &station::Id) -> Result<Self, StoreError> {
        let messages = db_path(dir, "messages.db")?;
        let history = db_path(dir, "hadr.db")?;
        std::thread::scope(|scope| {
            let hadr = scope.spawn(|| hadr::Handle::open(&history));
            let messages = message::Handle::open(&messages, bbs);
            Ok(Self { hadr: opened(hadr)?, messages: messages? })
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn model_dir() -> tempfile::TempDir {
    tempfile::tempdir_in("/dev/shm").unwrap()
}

#[cfg(all(test, not(target_os = "linux")))]
pub(crate) fn model_dir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_stores_open_in_a_fresh_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("db");
        let stores = Stores::open(&data, &urf::station::testing::id("N7LEM")).unwrap();
        let mut made: Vec<String> = std::fs::read_dir(&data)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".db"))
            .collect();
        made.sort();
        assert_eq!(made, ["hadr.db", "messages.db"]);
        assert_eq!(stores.messages.message_count().unwrap(), 0);
    }

    #[test]
    fn a_store_that_cannot_be_opened_fails_the_opening() {
        for name in ["hadr.db", "messages.db"] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir(dir.path().join(name)).unwrap();
            assert!(Stores::open(dir.path(), &urf::station::testing::id("N7LEM")).is_err());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_model_keeps_its_databases_on_tmpfs() {
        const TMPFS_MAGIC: u32 = 0x0102_1994;
        let dir = model_dir();
        let on = rustix::fs::statfs(dir.path()).unwrap();
        assert_eq!(u32::try_from(on.f_type).unwrap(), TMPFS_MAGIC);
    }
}
