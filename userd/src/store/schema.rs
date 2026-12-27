// SPDX-License-Identifier: ISC

//! Embedded SQL schema definitions for the stores: profiles, white pages and
//! session numbers.

use std::num::NonZeroI32;

use urf_store::actor::Schema;

pub const PROFILES_SCHEMA: Schema = Schema {
    version: NonZeroI32::new(1).unwrap(),
    sql: "
CREATE TABLE IF NOT EXISTS profiles (
    call                TEXT    PRIMARY KEY,
    name                BLOB    NOT NULL DEFAULT x'',
    homebbs             BLOB    NOT NULL DEFAULT x'',
    qth                 BLOB    NOT NULL DEFAULT x'',
    zip                 BLOB    NOT NULL DEFAULT x'',
    expert              INTEGER NOT NULL DEFAULT 0,
    page_len            INTEGER NOT NULL DEFAULT 0,
    last_connected      TEXT    NOT NULL DEFAULT '',
    created             TEXT    NOT NULL DEFAULT '',
    connects_in         INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS wp_records (
    callsign        TEXT    PRIMARY KEY,
    name            BLOB    NOT NULL DEFAULT x'',
    wp_type         TEXT    NOT NULL DEFAULT 'G',
    changed         INTEGER NOT NULL DEFAULT 0,
    seen_count      INTEGER NOT NULL DEFAULT 0,
    last_modified   INTEGER NOT NULL DEFAULT 0,
    last_seen       INTEGER NOT NULL DEFAULT 0,
    first_homebbs   BLOB    NOT NULL DEFAULT x'',
    second_homebbs  BLOB    NOT NULL DEFAULT x'',
    first_zip       BLOB    NOT NULL DEFAULT x'',
    second_zip      BLOB    NOT NULL DEFAULT x'',
    first_qth       BLOB    NOT NULL DEFAULT x'',
    second_qth      BLOB    NOT NULL DEFAULT x''
);

CREATE TABLE IF NOT EXISTS session_numbers (
    id     INTEGER PRIMARY KEY CHECK (id = 0),
    bound  INTEGER NOT NULL
);
INSERT OR IGNORE INTO session_numbers (id, bound) VALUES (0, 1);
",
};
