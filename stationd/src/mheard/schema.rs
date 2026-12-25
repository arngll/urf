// SPDX-License-Identifier: ISC

//! The embedded SQL schema of the heard-stations store.

pub(super) const MHEARD_SCHEMA: &str = "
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
