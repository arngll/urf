// SPDX-License-Identifier: ISC

//! Design: [authentication](/docs/sessiond/design/authentication.md)

use std::path::Path;

use rusqlite::{OptionalExtension, params};

use super::{Argon2Hash, Credentials, Flags, Role};
use crate::store::StoreError;
use crate::store::actor::DbActor;
use crate::types::crypto::srp;
use crate::types::station;

pub(crate) const SCHEMA: &str = "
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
    pub password_hash: Option<Argon2Hash>,
    pub srp: Option<srp::Registration>,
    pub ssh_keys: String,
    pub flags: Flags,
}

impl Record {
    pub fn set(&mut self, credentials: Credentials) {
        self.password_hash = Some(credentials.hash);
        self.srp = Some(credentials.srp);
    }

    pub(crate) fn clear(&mut self) {
        self.password_hash = None;
        self.srp = None;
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

    #[cfg(any(test, feature = "test-util"))]
    pub fn in_memory() -> Self {
        Self::open(Path::new(":memory:")).expect("an in-memory database opens")
    }

    pub(crate) fn get(&self, operator: &station::Callsign) -> Result<Option<Record>, StoreError> {
        let call = operator.to_string();
        self.db.call(move |conn| read(conn, &call))
    }

    pub fn update(
        &self,
        operator: &station::Callsign,
        change: impl FnOnce(&mut Record) + Send + 'static,
    ) -> Result<(), StoreError> {
        let call = operator.to_string();
        self.db.call(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let mut record = read(&tx, &call)?.unwrap_or_default();
            change(&mut record);
            write(&tx, &call, &record)?;
            tx.commit()
        })
    }

    pub(crate) fn roles(&self, operator: &station::Callsign) -> Result<Vec<Role>, StoreError> {
        let call = operator.to_string();
        self.db.call(move |conn| {
            let mut statement =
                conn.prepare("SELECT role FROM roles WHERE call = ?1 ORDER BY role")?;
            let rows = statement.query_map(params![call], |row| row.get::<_, String>(0))?;
            let mut roles = Vec::new();
            for row in rows {
                let name = row?;
                roles.push(
                    name.parse::<Role>()
                        .map_err(|_| crate::store::error::corrupt(format!("role {name:?}")))?,
                );
            }
            Ok::<_, rusqlite::Error>(roles)
        })
    }

    pub(crate) fn grant(&self, operator: &station::Callsign, role: Role) -> Result<(), StoreError> {
        let call = operator.to_string();
        self.db.call(move |conn| {
            conn.execute(
                "INSERT OR IGNORE INTO roles (call, role) VALUES (?1, ?2)",
                params![call, role.to_string()],
            )
            .map(|_| ())
        })
    }

    pub(crate) fn revoke(
        &self,
        operator: &station::Callsign,
        role: Role,
    ) -> Result<(), StoreError> {
        let call = operator.to_string();
        self.db.call(move |conn| {
            conn.execute(
                "DELETE FROM roles WHERE call = ?1 AND role = ?2",
                params![call, role.to_string()],
            )
            .map(|_| ())
        })
    }
}

fn read(conn: &rusqlite::Connection, call: &str) -> rusqlite::Result<Option<Record>> {
    conn.query_row(
        "SELECT password_hash, srp_salt, srp_verifier, ssh_keys, flags \
         FROM users WHERE call = ?1",
        params![call],
        |row| {
            let hash: String = row.get(0)?;
            let salt: Vec<u8> = row.get(1)?;
            let verifier: Vec<u8> = row.get(2)?;
            Ok(Record {
                password_hash: (!hash.is_empty()).then_some(Argon2Hash(hash)),
                srp: (!salt.is_empty() && !verifier.is_empty())
                    .then_some(srp::Registration { salt, verifier }),
                ssh_keys: row.get(3)?,
                flags: Flags::from_bits_truncate(row.get::<_, u32>(4)?),
            })
        },
    )
    .optional()
}

fn write(conn: &rusqlite::Connection, call: &str, record: &Record) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO users (call, password_hash, srp_salt, srp_verifier, ssh_keys, flags) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(call) DO UPDATE SET \
         password_hash = excluded.password_hash, srp_salt = excluded.srp_salt, \
         srp_verifier = excluded.srp_verifier, ssh_keys = excluded.ssh_keys, \
         flags = excluded.flags",
        params![
            call,
            record.password_hash.as_ref().map_or("", Argon2Hash::as_str),
            record.srp.as_ref().map_or(&[][..], |r| &r.salt),
            record.srp.as_ref().map_or(&[][..], |r| &r.verifier),
            record.ssh_keys,
            record.flags.bits()
        ],
    )
    .map(|_| ())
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
                r.password_hash = Some(Argon2Hash("$argon2id$hash".into()));
                r.srp = Some(srp::Registration { salt: vec![1, 2, 3], verifier: vec![4, 5] });
                r.ssh_keys = "ssh-ed25519 AAAA n7lem@home".into();
                r.flags = Flags::KEY_ONLY;
            })
            .unwrap();
        assert_eq!(
            store.get(&who("N7LEM")).unwrap(),
            Some(Record {
                password_hash: Some(Argon2Hash("$argon2id$hash".into())),
                srp: Some(srp::Registration { salt: vec![1, 2, 3], verifier: vec![4, 5] }),
                ssh_keys: "ssh-ed25519 AAAA n7lem@home".into(),
                flags: Flags::KEY_ONLY,
            })
        );
        store.update(&who("N7LEM-7"), |r| r.flags.insert(Flags::DISABLED)).unwrap();
        assert_eq!(
            store.get(&who("n7lem")).unwrap().unwrap().flags,
            Flags::KEY_ONLY | Flags::DISABLED,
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
    fn a_role_the_code_does_not_know_is_a_corrupt_row_not_a_missing_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.db");
        let store = Handle::open(&path).unwrap();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute("INSERT INTO roles (call, role) VALUES ('KZ2X', 'wizard')", [])
            .unwrap();
        assert!(matches!(store.roles(&who("KZ2X")), Err(StoreError::Database(_))));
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
