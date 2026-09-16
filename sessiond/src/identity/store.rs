// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Design: [session-daemon](/docs/design/session-daemon.md)

use std::path::Path;

use super::Flags;
use crate::store::StoreError;
use crate::store::actor::DbActor;
use rusqlite::{OptionalExtension, params};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS identities (
    call          TEXT    PRIMARY KEY,
    password_hash TEXT    NOT NULL DEFAULT '',
    srp_salt      BLOB    NOT NULL DEFAULT x'',
    srp_verifier  BLOB    NOT NULL DEFAULT x'',
    ssh_keys      TEXT    NOT NULL DEFAULT '',
    flags         INTEGER NOT NULL DEFAULT 0
);
";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Record {
    pub password_hash: String,
    pub srp_salt: Vec<u8>,
    pub srp_verifier: Vec<u8>,
    pub ssh_keys: String,
    pub flags: Flags,
}

impl Record {
    pub fn has_srp(&self) -> bool {
        !self.srp_salt.is_empty() && !self.srp_verifier.is_empty()
    }
}

#[derive(Clone)]
pub struct Handle {
    db: DbActor,
}

impl Handle {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let db = DbActor::open(path, SCHEMA, "identity-store")?;
        Ok(Self { db })
    }

    pub fn in_memory() -> Self {
        Self::open(Path::new(":memory:")).expect("an in-memory database opens")
    }

    pub fn get(&self, call: &str) -> Result<Option<Record>, StoreError> {
        let call = call.to_ascii_uppercase();
        self.db.call(move |conn| read(conn, &call))?
    }

    pub fn update(
        &self,
        call: &str,
        change: impl FnOnce(&mut Record) + Send + 'static,
    ) -> Result<(), StoreError> {
        let call = call.to_ascii_uppercase();
        self.db.call(move |conn| {
            let mut record = read(conn, &call)?.unwrap_or_default();
            change(&mut record);
            write(conn, &call, &record)
        })?
    }
}

fn read(conn: &rusqlite::Connection, call: &str) -> Result<Option<Record>, StoreError> {
    conn.query_row(
        "SELECT password_hash, srp_salt, srp_verifier, ssh_keys, flags \
         FROM identities WHERE call = ?1",
        params![call],
        |row| {
            Ok(Record {
                password_hash: row.get(0)?,
                srp_salt: row.get(1)?,
                srp_verifier: row.get(2)?,
                ssh_keys: row.get(3)?,
                flags: Flags::from_bits_truncate(row.get::<_, u32>(4)?),
            })
        },
    )
    .optional()
    .map_err(|e| StoreError::Database(format!("identity get({call}): {e}")))
}

fn write(conn: &rusqlite::Connection, call: &str, record: &Record) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO identities (call, password_hash, srp_salt, srp_verifier, ssh_keys, flags) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(call) DO UPDATE SET \
         password_hash = excluded.password_hash, srp_salt = excluded.srp_salt, \
         srp_verifier = excluded.srp_verifier, ssh_keys = excluded.ssh_keys, \
         flags = excluded.flags",
        params![
            call,
            record.password_hash,
            record.srp_salt,
            record.srp_verifier,
            record.ssh_keys,
            record.flags.bits()
        ],
    )
    .map(|_| ())
    .map_err(|e| StoreError::Database(format!("identity update({call}): {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_round_trips_and_is_keyed_by_callsign_case_insensitively() {
        let store = Handle::in_memory();
        assert_eq!(store.get("N7LEM").unwrap(), None);
        store
            .update("n7lem", |r| {
                r.password_hash = "$argon2id$hash".into();
                r.srp_salt = vec![1, 2, 3];
                r.srp_verifier = vec![4, 5];
                r.ssh_keys = "ssh-ed25519 AAAA n7lem@home".into();
                r.flags = Flags::HAS_PASSWORD | Flags::HAS_SRP;
            })
            .unwrap();
        assert_eq!(
            store.get("N7LEM").unwrap(),
            Some(Record {
                password_hash: "$argon2id$hash".into(),
                srp_salt: vec![1, 2, 3],
                srp_verifier: vec![4, 5],
                ssh_keys: "ssh-ed25519 AAAA n7lem@home".into(),
                flags: Flags::HAS_PASSWORD | Flags::HAS_SRP,
            })
        );
        store.update("N7LEM", |r| r.flags.insert(Flags::SYSOP)).unwrap();
        assert_eq!(
            store.get("n7lem").unwrap().unwrap().flags,
            Flags::HAS_PASSWORD | Flags::HAS_SRP | Flags::SYSOP
        );
    }
}
