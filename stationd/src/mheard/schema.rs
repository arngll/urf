// SPDX-License-Identifier: ISC

//! The embedded SQL schema of the heard-stations store.

use std::num::NonZeroI32;

use urf_store::actor::Schema;

pub(super) const MHEARD_SCHEMA: Schema = Schema {
    version: NonZeroI32::new(1).unwrap(),
    sql: "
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
",
};
