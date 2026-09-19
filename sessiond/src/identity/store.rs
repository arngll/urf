// SPDX-License-Identifier: MIT

//! Design: [authentication](/docs/design/authentication.md)

use std::path::Path;

use rusqlite::{OptionalExtension, params};

use super::{Flags, Role};
use crate::store::StoreError;
use crate::store::actor::DbActor;
use crate::types::station;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS users (
    call          TEXT    PRIMARY KEY,
    password_hash TEXT    NOT NULL DEFAULT '',
    srp_salt      BLOB    NOT NULL DEFAULT x'',
    srp_verifier  BLOB    NOT NULL DEFAULT x'',
    ssh_keys      TEXT    NOT NULL DEFAULT '',
    flags         INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS roles (
    call TEXT NOT NULL,
    role TEXT NOT NULL,
    PRIMARY KEY (call, role)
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

    pub fn get(&self, operator: &station::Callsign) -> Result<Option<Record>, StoreError> {
        let call = operator.to_string();
        self.db.call(move |conn| read(conn, &call))?
    }

    pub fn update(
        &self,
        operator: &station::Callsign,
        change: impl FnOnce(&mut Record) + Send + 'static,
    ) -> Result<(), StoreError> {
        let call = operator.to_string();
        self.db.call(move |conn| {
            let tx = conn
                .unchecked_transaction()
                .map_err(|e| StoreError::Database(format!("identity update({call}): {e}")))?;
            let mut record = read(&tx, &call)?.unwrap_or_default();
            change(&mut record);
            write(&tx, &call, &record)?;
            tx.commit().map_err(|e| StoreError::Database(format!("identity update({call}): {e}")))
        })?
    }

    pub fn roles(&self, operator: &station::Callsign) -> Result<Vec<Role>, StoreError> {
        let call = operator.to_string();
        self.db.call(move |conn| {
            let mut statement = conn
                .prepare("SELECT role FROM roles WHERE call = ?1 ORDER BY role")
                .map_err(|e| StoreError::Database(format!("identity roles({call}): {e}")))?;
            let rows = statement
                .query_map(params![call], |row| row.get::<_, String>(0))
                .map_err(|e| StoreError::Database(format!("identity roles({call}): {e}")))?;
            let mut roles = Vec::new();
            for row in rows {
                let name =
                    row.map_err(|e| StoreError::Database(format!("identity roles({call}): {e}")))?;
                if let Some(role) = Role::parse(&name) {
                    roles.push(role);
                }
            }
            Ok(roles)
        })?
    }

    pub fn grant(&self, operator: &station::Callsign, role: Role) -> Result<(), StoreError> {
        let call = operator.to_string();
        self.db.call(move |conn| {
            conn.execute(
                "INSERT OR IGNORE INTO roles (call, role) VALUES (?1, ?2)",
                params![call, role.to_string()],
            )
            .map(|_| ())
            .map_err(|e| StoreError::Database(format!("identity grant({call}, {role}): {e}")))
        })?
    }

    pub fn revoke(&self, operator: &station::Callsign, role: Role) -> Result<(), StoreError> {
        let call = operator.to_string();
        self.db.call(move |conn| {
            conn.execute(
                "DELETE FROM roles WHERE call = ?1 AND role = ?2",
                params![call, role.to_string()],
            )
            .map(|_| ())
            .map_err(|e| StoreError::Database(format!("identity revoke({call}, {role}): {e}")))
        })?
    }
}

fn read(conn: &rusqlite::Connection, call: &str) -> Result<Option<Record>, StoreError> {
    conn.query_row(
        "SELECT password_hash, srp_salt, srp_verifier, ssh_keys, flags \
         FROM users WHERE call = ?1",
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
        "INSERT INTO users (call, password_hash, srp_salt, srp_verifier, ssh_keys, flags) \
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
    use crate::test_util::who;

    #[test]
    fn a_record_round_trips_and_is_keyed_by_callsign_case_insensitively() {
        let store = Handle::in_memory();
        assert_eq!(store.get(&who("N7LEM")).unwrap(), None);
        store
            .update(&who("n7lem"), |r| {
                r.password_hash = "$argon2id$hash".into();
                r.srp_salt = vec![1, 2, 3];
                r.srp_verifier = vec![4, 5];
                r.ssh_keys = "ssh-ed25519 AAAA n7lem@home".into();
                r.flags = Flags::HAS_PASSWORD | Flags::HAS_SRP;
            })
            .unwrap();
        assert_eq!(
            store.get(&who("N7LEM")).unwrap(),
            Some(Record {
                password_hash: "$argon2id$hash".into(),
                srp_salt: vec![1, 2, 3],
                srp_verifier: vec![4, 5],
                ssh_keys: "ssh-ed25519 AAAA n7lem@home".into(),
                flags: Flags::HAS_PASSWORD | Flags::HAS_SRP,
            })
        );
        store.update(&who("N7LEM-7"), |r| r.flags.insert(Flags::DISABLED)).unwrap();
        assert_eq!(
            store.get(&who("n7lem")).unwrap().unwrap().flags,
            Flags::HAS_PASSWORD | Flags::HAS_SRP | Flags::DISABLED,
            "the account is the operator's, whichever station they call from"
        );
    }

    #[test]
    fn roles_are_granted_and_revoked_by_callsign() {
        let store = Handle::in_memory();
        assert_eq!(store.roles(&who("KZ2X")).unwrap(), vec![]);
        store.grant(&who("kz2x"), Role::Sysop).unwrap();
        store.grant(&who("KZ2X"), Role::Sysop).unwrap();
        assert_eq!(store.roles(&who("KZ2X")).unwrap(), vec![Role::Sysop]);
        assert_eq!(store.roles(&who("KZ2X-9")).unwrap(), vec![Role::Sysop]);
        assert_eq!(store.roles(&who("N7LEM")).unwrap(), vec![]);
        store.revoke(&who("KZ2X"), Role::Sysop).unwrap();
        assert_eq!(store.roles(&who("KZ2X")).unwrap(), vec![]);
    }

    #[test]
    fn two_handles_on_one_file_see_each_others_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.db");
        let one = Handle::open(&path).unwrap();
        let two = Handle::open(&path).unwrap();
        one.grant(&who("KZ2X"), Role::Sysop).unwrap();
        one.update(&who("KZ2X"), |r| r.ssh_keys = "ssh-ed25519 AAAA".into()).unwrap();
        assert_eq!(two.roles(&who("KZ2X")).unwrap(), vec![Role::Sysop]);
        assert_eq!(two.get(&who("KZ2X")).unwrap().unwrap().ssh_keys, "ssh-ed25519 AAAA");
        two.update(&who("KZ2X"), |r| r.flags.insert(Flags::DISABLED)).unwrap();
        assert!(one.get(&who("KZ2X")).unwrap().unwrap().flags.contains(Flags::DISABLED));
    }
}
