// SPDX-License-Identifier: ISC

use super::{Config, ConfigError, MailConfig, StationConfig, parse_kdl_station_config};
use urf::station::testing::id;

/// Build a minimal [`Config`] with in-memory SQLite databases.
///
/// SQLite stores use `:memory:` for speed and to avoid stray WAL files.
/// Mail is disabled by default.
pub fn config() -> Config {
    let mut sc = Config::new(StationConfig::new(id("N7LEM")));
    sc.storage.dir = ":memory:".into();
    sc
}

pub fn parse(kdl: &str) -> Result<Config, ConfigError> {
    parse_kdl_station_config(kdl, "/nonexistent/station.kdl".into())
}

/// Build a [`Config`] with mail (BBS) enabled.
pub fn config_with_bbs() -> Config {
    let mut config = config();
    config.services.get_or_insert_with(Default::default).bbs = Some(MailConfig::default());
    config
}
