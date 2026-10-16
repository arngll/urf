// SPDX-License-Identifier: ISC

//! Embedded SQL schema definitions for all stores (messages, profiles, white
//! pages, BIDs, HADR).

pub const MESSAGE_SCHEMA: &str = "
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
    held            INTEGER NOT NULL DEFAULT 0,
    delivered       INTEGER NOT NULL DEFAULT 0,
    routed_at       TEXT
);

CREATE TABLE IF NOT EXISTS message_bodies (
    msg_id  INTEGER PRIMARY KEY REFERENCES message_headers(id),
    body    TEXT    NOT NULL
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

CREATE INDEX IF NOT EXISTS idx_headers_to     ON message_headers(to_call);
CREATE INDEX IF NOT EXISTS idx_headers_from   ON message_headers(from_call);
CREATE INDEX IF NOT EXISTS idx_headers_killed ON message_headers(killed);
CREATE INDEX IF NOT EXISTS idx_headers_bid    ON message_headers(bid);
CREATE INDEX IF NOT EXISTS idx_headers_type   ON message_headers(msg_type);
CREATE INDEX IF NOT EXISTS idx_send_queue_msg ON send_queue(msg_id);
CREATE INDEX IF NOT EXISTS idx_headers_to_nocase   ON message_headers(to_call COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_headers_from_nocase ON message_headers(from_call COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_headers_at_nocase   ON message_headers(at_bbs COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_headers_created     ON message_headers(created);
CREATE INDEX IF NOT EXISTS idx_headers_category    ON message_headers(msg_type, killed, to_call);
";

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

pub const HADR_SCHEMA: &str = "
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
";
