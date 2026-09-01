// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Shared test utilities for the ubpq workspace.
//!
//! Provides common configuration builders and callsign helpers used
//! across crate test suites.  This crate should only ever appear as a
//! `[dev-dependencies]` entry.
//!
//! Each consuming crate builds on these foundations with its own thin
//! wrappers for node creation (`Station::new`, test stores, etc.) that
//! live in crate-local `#[cfg(test)]` modules.

use crate::types::config::StationConfig;
use crate::types::station;

/// Default test callsign.
const TEST_CALL: &str = "N7LEM";

/// Return the default test callsign as a parsed [`station::Id`].
pub fn test_call() -> station::Id {
    station::Id::parse(TEST_CALL).unwrap()
}

/// Build a minimal [`StationConfig`] with in-memory SQLite databases.
///
/// SQLite stores use `:memory:` for speed and to avoid stray WAL
/// files.  `mail_data_dir` retains its default (`./mail`) but nothing
/// writes there when mail is disabled (the default).  Tests that
/// exercise mail file I/O should set `mail_data_dir` to a
/// `TempDir`-backed path.
pub fn test_config() -> StationConfig {
    let mut sc = StationConfig::default();
    sc.identity.node_id = Some(test_call());
    sc.identity.node_alias = "TEST".to_string();
    sc.security.sysop_password = "testpass".to_string();
    sc.storage.sqlite_data_dir = ":memory:".to_string();
    sc
}

/// Build a [`StationConfig`] with mail (BBS) enabled.
pub fn test_config_with_bbs() -> StationConfig {
    let mut config = test_config();
    config.mail = Some(crate::types::config::MailConfig::default());
    config
}
