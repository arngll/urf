// SPDX-License-Identifier: ISC

//! Embedded SQL schema definitions for the stores: profiles, white pages
//! and heard stations.

pub const PROFILE_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS profiles (
    call                TEXT    PRIMARY KEY,
    name                TEXT    NOT NULL DEFAULT '',
    homebbs             TEXT    NOT NULL DEFAULT '',
    qth                 TEXT    NOT NULL DEFAULT '',
    zip                 TEXT    NOT NULL DEFAULT '',
    expert              INTEGER NOT NULL DEFAULT 0,
    page_len            INTEGER NOT NULL DEFAULT 0,
    last_listed         INTEGER NOT NULL DEFAULT 0,
    last_connected      TEXT    NOT NULL DEFAULT '',
    created             TEXT    NOT NULL DEFAULT '',
    connects_in         INTEGER NOT NULL DEFAULT 0
);
";

pub const WP_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS wp_records (
    callsign        TEXT    PRIMARY KEY,
    name            TEXT    NOT NULL DEFAULT '',
    wp_type         TEXT    NOT NULL DEFAULT 'G',
    changed         INTEGER NOT NULL DEFAULT 0,
    seen_count      INTEGER NOT NULL DEFAULT 0,
    last_modified   INTEGER NOT NULL DEFAULT 0,
    last_seen       INTEGER NOT NULL DEFAULT 0,
    first_homebbs   TEXT    NOT NULL DEFAULT '',
    second_homebbs  TEXT    NOT NULL DEFAULT '',
    first_zip       TEXT    NOT NULL DEFAULT '',
    second_zip      TEXT    NOT NULL DEFAULT '',
    first_qth       TEXT    NOT NULL DEFAULT '',
    second_qth      TEXT    NOT NULL DEFAULT ''
);
";

pub const MHEARD_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS mheard (
    port        TEXT    NOT NULL,
    station     TEXT    NOT NULL,
    mode        TEXT    NOT NULL DEFAULT '.',
    count       INTEGER NOT NULL DEFAULT 1,
    last_heard  TEXT    NOT NULL,
    digis       TEXT    NOT NULL DEFAULT '',
    frequency   TEXT    NOT NULL DEFAULT '',
    locator     TEXT    NOT NULL DEFAULT '',
    PRIMARY KEY (port, station, mode)
);

CREATE INDEX IF NOT EXISTS idx_mheard_last ON mheard(last_heard);
";
