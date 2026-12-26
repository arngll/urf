// SPDX-License-Identifier: ISC

//! Embedded SQL schema definitions for the message and HADR stores.

use std::num::NonZeroI32;

use urf_store::actor::Schema;

pub const MESSAGE_SCHEMA: Schema = Schema {
    version: NonZeroI32::new(3).unwrap(),
    sql: "
CREATE TABLE IF NOT EXISTS message_headers (
    id              INTEGER PRIMARY KEY,
    msg_type        TEXT    NOT NULL,
    from_call       TEXT    NOT NULL,
    to_call         TEXT    NOT NULL,
    at_bbs          TEXT    NOT NULL DEFAULT '',
    bid             TEXT    NOT NULL DEFAULT '',
    subject         TEXT    NOT NULL DEFAULT '',
    body_length     INTEGER NOT NULL DEFAULT 0,
    created         TEXT    NOT NULL,
    read_at         TEXT,
    forwarded_at    TEXT,
    killed          INTEGER NOT NULL DEFAULT 0,
    readable_at     TEXT,
    routed_at       TEXT
);

CREATE TABLE IF NOT EXISTS places (
    area    TEXT    NOT NULL COLLATE NOCASE,
    number  INTEGER NOT NULL,
    msg_id  INTEGER NOT NULL REFERENCES message_headers(id),
    PRIMARY KEY (area, number)
);

CREATE TABLE IF NOT EXISTS areas (
    name        TEXT    PRIMARY KEY COLLATE NOCASE,
    next_number INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS made_areas (
    name TEXT PRIMARY KEY COLLATE NOCASE
);

CREATE TABLE IF NOT EXISTS message_bodies (
    msg_id  INTEGER PRIMARY KEY REFERENCES message_headers(id),
    body    BLOB    NOT NULL
);

CREATE TABLE IF NOT EXISTS attachments (
    msg_id       INTEGER NOT NULL REFERENCES message_headers(id),
    idx          INTEGER NOT NULL,
    name         TEXT    NOT NULL,
    content_type TEXT    NOT NULL,
    size         INTEGER NOT NULL,
    PRIMARY KEY (msg_id, idx)
);

CREATE TABLE IF NOT EXISTS attachment_data (
    msg_id  INTEGER NOT NULL,
    idx     INTEGER NOT NULL,
    data    BLOB    NOT NULL,
    PRIMARY KEY (msg_id, idx),
    FOREIGN KEY (msg_id, idx) REFERENCES attachments(msg_id, idx)
);

CREATE TABLE IF NOT EXISTS msg_bids (
    bid     TEXT    PRIMARY KEY,
    created TEXT    NOT NULL
);

CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS send_queue (
    remote_id              TEXT    NOT NULL,
    msg_id                 INTEGER NOT NULL REFERENCES message_headers(id),
    created                TEXT    NOT NULL,
    PRIMARY KEY (remote_id, msg_id)
);

CREATE TABLE IF NOT EXISTS sequences (
    operator TEXT    NOT NULL,
    area     TEXT    NOT NULL,
    name     TEXT    NOT NULL,
    msg_id   INTEGER NOT NULL REFERENCES message_headers(id),
    PRIMARY KEY (operator, area, name, msg_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS traffic_steps (
    seq     INTEGER PRIMARY KEY,
    msg_id  INTEGER NOT NULL,
    at      TEXT    NOT NULL,
    handler TEXT    NOT NULL,
    act     TEXT    NOT NULL,
    line    TEXT,
    was     TEXT    NOT NULL
);

CREATE TABLE IF NOT EXISTS past_radiograms (
    msg_id       INTEGER PRIMARY KEY,
    created      TEXT    NOT NULL,
    forwarded_at TEXT
);

CREATE VIEW IF NOT EXISTS headers AS
    SELECT *, 'done' IS (SELECT act FROM traffic_steps WHERE msg_id = message_headers.id
                         ORDER BY seq DESC LIMIT 1) AS done
    FROM message_headers;

CREATE INDEX IF NOT EXISTS idx_traffic_steps_msg ON traffic_steps(msg_id);
CREATE INDEX IF NOT EXISTS idx_headers_to     ON message_headers(to_call);
CREATE INDEX IF NOT EXISTS idx_headers_from   ON message_headers(from_call);
CREATE INDEX IF NOT EXISTS idx_headers_killed ON message_headers(killed);
CREATE INDEX IF NOT EXISTS idx_headers_bid    ON message_headers(bid);
CREATE INDEX IF NOT EXISTS idx_headers_type   ON message_headers(msg_type);
CREATE INDEX IF NOT EXISTS idx_places_msg     ON places(msg_id);
CREATE INDEX IF NOT EXISTS idx_send_queue_msg ON send_queue(msg_id);
CREATE INDEX IF NOT EXISTS idx_sequences_msg  ON sequences(msg_id);
CREATE INDEX IF NOT EXISTS idx_headers_to_nocase   ON message_headers(to_call COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_headers_from_nocase ON message_headers(from_call COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_headers_at_nocase   ON message_headers(at_bbs COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_headers_created     ON message_headers(created);
CREATE INDEX IF NOT EXISTS idx_headers_readable    ON message_headers(readable_at, id);
CREATE INDEX IF NOT EXISTS idx_headers_category    ON message_headers(msg_type, killed, to_call);
CREATE INDEX IF NOT EXISTS message_headers_unrouted ON message_headers(id) WHERE routed_at IS NULL;
",
};

pub const HADR_SCHEMA: Schema = Schema {
    version: NonZeroI32::new(1).unwrap(),
    sql: "
CREATE TABLE IF NOT EXISTS partner_stats (
    dst           TEXT    NOT NULL,
    partner_call  TEXT    NOT NULL,
    last_rtt_ms   INTEGER NOT NULL DEFAULT 0,
    avg_rtt_ms    INTEGER NOT NULL DEFAULT 0,
    last_attempt  INTEGER NOT NULL DEFAULT 0,
    success_count INTEGER NOT NULL DEFAULT 0,
    fail_count    INTEGER NOT NULL DEFAULT 0,
    total_bytes   INTEGER NOT NULL DEFAULT 0,
    hops          INTEGER NOT NULL DEFAULT 0,
    last_updated  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (dst, partner_call)
);

CREATE TABLE IF NOT EXISTS destination_meta (
    dst              TEXT PRIMARY KEY,
    selected_partner TEXT,
    last_auto_select INTEGER NOT NULL DEFAULT 0
);
",
};
