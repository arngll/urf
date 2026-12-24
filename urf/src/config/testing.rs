// SPDX-License-Identifier: ISC

use super::{Config, MailConfig, StationConfig};
use crate::types::station::testing::id;

/// Build a minimal [`Config`] with in-memory SQLite databases.
///
/// SQLite stores use `:memory:` for speed and to avoid stray WAL files.
/// Mail is disabled by default.  Tests that exercise mail file I/O should
/// set the mail `data_dir`, which defaults to `./mail`, to a
/// `TempDir`-backed path.
pub fn config() -> Config {
    let mut sc = Config::new(StationConfig::new(id("N7LEM")));
    sc.storage.sqlite_data_dir = ":memory:".into();
    sc
}

/// Build a [`Config`] with mail (BBS) enabled.
pub fn config_with_bbs() -> Config {
    let mut config = config();
    config.services.get_or_insert_with(Default::default).bbs = Some(MailConfig::default());
    config
}
