// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! SQLite-backed user profile store.
//!
//! Uses [`DbActor`](crate::store::actor::DbActor) to dispatch SQL operations on a
//! dedicated thread.  The `do_*` helper functions contain the actual SQL logic.

use std::path::Path;

use crate::types::user;
use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};

use crate::store::error::StoreError;
use crate::store::parse_db_timestamp;

use crate::store::actor::DbActor;
use crate::store::schema;

/// Abstract interface for user profile storage.
///
/// Uses a `get`/`put` pattern instead of interior mutability: callers retrieve
/// an owned [`user::Profile`], mutate it, then store it back.
pub trait Store: Send + Sync {
    /// Insert or update a profile.
    fn put(&self, profile: user::Profile) -> Result<(), StoreError>;

    /// Retrieve the profile for `call`, creating a default if absent.
    fn get_or_create(&self, call: &str, now: Timestamp) -> Result<user::Profile, StoreError>;

    /// Record a login event for `call` (creates the profile if missing).
    fn record_login(&self, call: &str, now: Timestamp) -> Result<(), StoreError>;

    /// Retrieve the profile for `call`, if it exists.
    fn get(&self, call: &str) -> Result<Option<user::Profile>, StoreError>;

    /// Return the total number of stored profiles.
    fn profile_count(&self) -> Result<usize, StoreError>;

    /// Return all stored profiles.
    fn all_profiles(&self) -> Result<Vec<user::Profile>, StoreError>;

    /// Look up the home BBS for a callsign.
    fn lookup_homebbs(&self, call: &str) -> Result<Option<String>, StoreError>;

    /// Retrieve the password hash for a callsign.
    fn get_password_hash(&self, call: &str) -> Result<Option<String>, StoreError>;

    /// Set the password hash for a callsign.
    fn set_password_hash(&self, call: &str, hash: &str) -> Result<(), StoreError>;

    /// Retrieve SRP-6a credentials (salt + verifier) for a callsign.
    fn get_srp_credentials(&self, call: &str) -> Result<Option<SrpCredentials>, StoreError>;

    /// Set SRP-6a credentials for a callsign.
    fn set_srp_credentials(&self, call: &str, creds: &SrpCredentials) -> Result<(), StoreError>;

    /// Retrieve SSH authorized keys for a callsign.
    fn get_ssh_keys(&self, call: &str) -> Result<Option<String>, StoreError>;

    /// Set SSH authorized keys for a callsign.
    fn set_ssh_keys(&self, call: &str, keys: &str) -> Result<(), StoreError>;

    /// Retrieve auth flags for a callsign.
    fn get_auth_flags(&self, call: &str) -> Result<Option<AuthFlags>, StoreError>;

    /// Set auth flags for a callsign.
    fn set_auth_flags(&self, call: &str, flags: AuthFlags) -> Result<(), StoreError>;
}

/// SRP-6a credentials stored per user profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrpCredentials {
    /// Random salt (32 bytes).
    pub salt: Vec<u8>,
    /// Password verifier.
    pub verifier: Vec<u8>,
}

bitflags::bitflags! {
    /// Per-user authentication policy flags.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct AuthFlags: u32 {
        /// A password hash has been set.
        const HAS_PASSWORD = 1 << 0;
        /// SRP-6a credentials have been set.
        const HAS_SRP      = 1 << 1;
        /// Reject password auth — require SSH key.
        const KEY_ONLY     = 1 << 2;
        /// Account is locked.
        const DISABLED     = 1 << 3;
    }
}

/// Handle to the SQLite profile store.
#[derive(Clone)]
pub struct Handle {
    db: DbActor,
}

impl Handle {
    /// Open a profile store backed by SQLite at `path`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let db = DbActor::open(path, schema::PROFILE_SCHEMA, "profile-store")?;
        Ok(Self { db })
    }
}

impl Store for Handle {
    fn put(&self, profile: user::Profile) -> Result<(), StoreError> {
        self.db.call(move |conn| upsert_profile(conn, &profile))?
    }

    fn get_or_create(&self, call: &str, now: Timestamp) -> Result<user::Profile, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| do_get_or_create(conn, &call, now))?
    }

    fn record_login(&self, call: &str, now: Timestamp) -> Result<(), StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| {
            do_get_or_create(conn, &call, now)?;
            conn.execute(
                "UPDATE profiles SET last_connected = ?1, connects_in = connects_in + 1 \
                 WHERE call = ?2",
                params![now.to_string(), call],
            )
            .map(|_| ())
            .map_err(|e| StoreError::Database(format!("record_login({call}): {e}")))
        })?
    }

    fn get(&self, call: &str) -> Result<Option<user::Profile>, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| do_get_profile(conn, &call))?
    }

    fn profile_count(&self) -> Result<usize, StoreError> {
        self.db.call(|conn| {
            conn.query_row("SELECT COUNT(*) FROM profiles", [], |row| row.get::<_, i64>(0))
                .map(|n| n as usize)
                .map_err(|e| StoreError::Database(format!("profile_count: {e}")))
        })?
    }

    fn all_profiles(&self) -> Result<Vec<user::Profile>, StoreError> {
        self.db.call(do_all_profiles)?
    }

    fn lookup_homebbs(&self, call: &str) -> Result<Option<String>, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| {
            conn.query_row("SELECT homebbs FROM profiles WHERE call = ?1", params![call], |row| {
                row.get(0)
            })
            .optional()
            .map(|opt| opt.filter(|hb: &String| !hb.is_empty()))
            .map_err(|e| StoreError::Database(format!("lookup_homebbs: {e}")))
        })?
    }

    fn get_password_hash(&self, call: &str) -> Result<Option<String>, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| {
            conn.query_row(
                "SELECT password_hash FROM profiles WHERE call = ?1",
                params![call],
                |row| row.get(0),
            )
            .optional()
            .map(|opt| opt.filter(|h: &String| !h.is_empty()))
            .map_err(|e| StoreError::Database(format!("get_password_hash: {e}")))
        })?
    }

    fn set_password_hash(&self, call: &str, hash: &str) -> Result<(), StoreError> {
        let call = call.to_string();
        let hash = hash.to_string();
        self.db.call(move |conn| {
            let rows = conn
                .execute(
                    "UPDATE profiles SET password_hash = ?1 WHERE call = ?2",
                    params![hash, call],
                )
                .map_err(|e| StoreError::Database(format!("set_password_hash({call}): {e}")))?;
            if rows == 0 {
                return Err(StoreError::logic(format!("set_password_hash: no profile for {call}")));
            }
            Ok(())
        })?
    }

    fn get_srp_credentials(&self, call: &str) -> Result<Option<SrpCredentials>, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| {
            conn.query_row(
                "SELECT srp_salt, srp_verifier FROM profiles WHERE call = ?1",
                params![call],
                |row| {
                    let salt: Vec<u8> = row.get(0)?;
                    let verifier: Vec<u8> = row.get(1)?;
                    Ok((salt, verifier))
                },
            )
            .optional()
            .map(|opt| {
                opt.and_then(|(salt, verifier)| {
                    if salt.is_empty() && verifier.is_empty() {
                        None
                    } else {
                        Some(SrpCredentials { salt, verifier })
                    }
                })
            })
            .map_err(|e| StoreError::Database(format!("get_srp_credentials({call}): {e}")))
        })?
    }

    fn set_srp_credentials(&self, call: &str, creds: &SrpCredentials) -> Result<(), StoreError> {
        let call = call.to_string();
        let salt = creds.salt.clone();
        let verifier = creds.verifier.clone();
        self.db.call(move |conn| {
            let rows = conn
                .execute(
                    "UPDATE profiles SET srp_salt = ?1, srp_verifier = ?2 WHERE call = ?3",
                    params![salt, verifier, call],
                )
                .map_err(|e| StoreError::Database(format!("set_srp_credentials({call}): {e}")))?;
            if rows == 0 {
                return Err(StoreError::logic(format!(
                    "set_srp_credentials: no profile for {call}"
                )));
            }
            Ok(())
        })?
    }

    fn get_ssh_keys(&self, call: &str) -> Result<Option<String>, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| {
            conn.query_row("SELECT ssh_keys FROM profiles WHERE call = ?1", params![call], |row| {
                row.get(0)
            })
            .optional()
            .map(|opt| opt.filter(|k: &String| !k.is_empty()))
            .map_err(|e| StoreError::Database(format!("get_ssh_keys({call}): {e}")))
        })?
    }

    fn set_ssh_keys(&self, call: &str, keys: &str) -> Result<(), StoreError> {
        let call = call.to_string();
        let keys = keys.to_string();
        self.db.call(move |conn| {
            let rows = conn
                .execute("UPDATE profiles SET ssh_keys = ?1 WHERE call = ?2", params![keys, call])
                .map_err(|e| StoreError::Database(format!("set_ssh_keys({call}): {e}")))?;
            if rows == 0 {
                return Err(StoreError::logic(format!("set_ssh_keys: no profile for {call}")));
            }
            Ok(())
        })?
    }

    fn get_auth_flags(&self, call: &str) -> Result<Option<AuthFlags>, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| {
            conn.query_row(
                "SELECT auth_flags FROM profiles WHERE call = ?1",
                params![call],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map(|opt| opt.map(|v| AuthFlags::from_bits_truncate(v as u32)))
            .map_err(|e| StoreError::Database(format!("get_auth_flags({call}): {e}")))
        })?
    }

    fn set_auth_flags(&self, call: &str, flags: AuthFlags) -> Result<(), StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| {
            let rows = conn
                .execute(
                    "UPDATE profiles SET auth_flags = ?1 WHERE call = ?2",
                    params![flags.bits() as i64, call],
                )
                .map_err(|e| StoreError::Database(format!("set_auth_flags({call}): {e}")))?;
            if rows == 0 {
                return Err(StoreError::logic(format!("set_auth_flags: no profile for {call}")));
            }
            Ok(())
        })?
    }
}

// ---------------------------------------------------------------------------
// SQL helpers
// ---------------------------------------------------------------------------

fn row_to_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<user::Profile> {
    Ok(user::Profile {
        call: row.get("call")?,
        name: row.get("name")?,
        homebbs: row.get("homebbs")?,
        qth: row.get("qth")?,
        zip: row.get("zip")?,
        password_hash: row.get("password_hash")?,
        flags: user::Flags::from_bits_truncate(row.get::<_, i64>("flags")? as u32),
        page_len: row.get::<_, i64>("page_len")? as u16,
        last_listed: row.get::<_, i64>("last_listed")? as u32,
        last_connected: parse_db_timestamp(&row.get::<_, String>("last_connected")?),
        created: parse_db_timestamp(&row.get::<_, String>("created")?),
        rms_ssid_bits: row.get::<_, i64>("rms_ssid_bits")? as u16,
        msgs_received: [
            row.get::<_, i64>("msgs_received_p")? as u32,
            row.get::<_, i64>("msgs_received_b")? as u32,
            row.get::<_, i64>("msgs_received_t")? as u32,
            row.get::<_, i64>("msgs_received_all")? as u32,
        ],
        msgs_sent: [
            row.get::<_, i64>("msgs_sent_p")? as u32,
            row.get::<_, i64>("msgs_sent_b")? as u32,
            row.get::<_, i64>("msgs_sent_t")? as u32,
            row.get::<_, i64>("msgs_sent_all")? as u32,
        ],
        msgs_rejected_in: [
            row.get::<_, i64>("msgs_rejected_in_p")? as u32,
            row.get::<_, i64>("msgs_rejected_in_b")? as u32,
            row.get::<_, i64>("msgs_rejected_in_t")? as u32,
            row.get::<_, i64>("msgs_rejected_in_all")? as u32,
        ],
        msgs_rejected_out: [
            row.get::<_, i64>("msgs_rejected_out_p")? as u32,
            row.get::<_, i64>("msgs_rejected_out_b")? as u32,
            row.get::<_, i64>("msgs_rejected_out_t")? as u32,
            row.get::<_, i64>("msgs_rejected_out_all")? as u32,
        ],
        bytes_forwarded_in: row.get::<_, i64>("bytes_forwarded_in")? as u64,
        bytes_forwarded_out: row.get::<_, i64>("bytes_forwarded_out")? as u64,
        connects_in: row.get::<_, i64>("connects_in")? as u32,
        connects_out: row.get::<_, i64>("connects_out")? as u32,
    })
}

fn do_get_profile(conn: &Connection, call: &str) -> Result<Option<user::Profile>, StoreError> {
    conn.query_row("SELECT * FROM profiles WHERE call = ?1", params![call], row_to_profile)
        .optional()
        .map_err(|e| StoreError::Database(format!("get_profile({call}): {e}")))
}

fn do_get_or_create(
    conn: &Connection,
    call: &str,
    now: Timestamp,
) -> Result<user::Profile, StoreError> {
    if let Some(p) = do_get_profile(conn, call)? {
        return Ok(p);
    }

    let profile = user::Profile {
        call: call.to_uppercase(),
        name: String::new(),
        homebbs: String::new(),
        qth: String::new(),
        zip: String::new(),
        password_hash: String::new(),
        flags: user::Flags::empty(),
        page_len: 0,
        last_listed: 0,
        last_connected: now,
        created: now,
        rms_ssid_bits: 0,
        msgs_received: [0; 4],
        msgs_sent: [0; 4],
        msgs_rejected_in: [0; 4],
        msgs_rejected_out: [0; 4],
        bytes_forwarded_in: 0,
        bytes_forwarded_out: 0,
        connects_in: 0,
        connects_out: 0,
    };

    upsert_profile(conn, &profile)?;
    Ok(profile)
}

fn upsert_profile(conn: &Connection, p: &user::Profile) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO profiles (\
            call, name, homebbs, qth, zip, password_hash, flags, page_len, \
            last_listed, last_connected, created, rms_ssid_bits, \
            msgs_received_p, msgs_received_b, msgs_received_t, msgs_received_all, \
            msgs_sent_p, msgs_sent_b, msgs_sent_t, msgs_sent_all, \
            msgs_rejected_in_p, msgs_rejected_in_b, msgs_rejected_in_t, msgs_rejected_in_all, \
            msgs_rejected_out_p, msgs_rejected_out_b, msgs_rejected_out_t, msgs_rejected_out_all, \
            bytes_forwarded_in, bytes_forwarded_out, connects_in, connects_out\
        ) VALUES (\
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, \
            ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, \
            ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, \
            ?29, ?30, ?31, ?32\
        ) ON CONFLICT(call) DO UPDATE SET \
            name = excluded.name, homebbs = excluded.homebbs, qth = excluded.qth, \
            zip = excluded.zip, password_hash = excluded.password_hash, \
            flags = excluded.flags, page_len = excluded.page_len, \
            last_listed = excluded.last_listed, last_connected = excluded.last_connected, \
            created = excluded.created, rms_ssid_bits = excluded.rms_ssid_bits, \
            msgs_received_p = excluded.msgs_received_p, \
            msgs_received_b = excluded.msgs_received_b, \
            msgs_received_t = excluded.msgs_received_t, \
            msgs_received_all = excluded.msgs_received_all, \
            msgs_sent_p = excluded.msgs_sent_p, msgs_sent_b = excluded.msgs_sent_b, \
            msgs_sent_t = excluded.msgs_sent_t, msgs_sent_all = excluded.msgs_sent_all, \
            msgs_rejected_in_p = excluded.msgs_rejected_in_p, \
            msgs_rejected_in_b = excluded.msgs_rejected_in_b, \
            msgs_rejected_in_t = excluded.msgs_rejected_in_t, \
            msgs_rejected_in_all = excluded.msgs_rejected_in_all, \
            msgs_rejected_out_p = excluded.msgs_rejected_out_p, \
            msgs_rejected_out_b = excluded.msgs_rejected_out_b, \
            msgs_rejected_out_t = excluded.msgs_rejected_out_t, \
            msgs_rejected_out_all = excluded.msgs_rejected_out_all, \
            bytes_forwarded_in = excluded.bytes_forwarded_in, \
            bytes_forwarded_out = excluded.bytes_forwarded_out, \
            connects_in = excluded.connects_in, connects_out = excluded.connects_out",
        params![
            p.call,
            p.name,
            p.homebbs,
            p.qth,
            p.zip,
            p.password_hash,
            p.flags.bits() as i64,
            p.page_len as i64,
            p.last_listed as i64,
            p.last_connected.to_string(),
            p.created.to_string(),
            p.rms_ssid_bits as i64,
            p.msgs_received[0] as i64,
            p.msgs_received[1] as i64,
            p.msgs_received[2] as i64,
            p.msgs_received[3] as i64,
            p.msgs_sent[0] as i64,
            p.msgs_sent[1] as i64,
            p.msgs_sent[2] as i64,
            p.msgs_sent[3] as i64,
            p.msgs_rejected_in[0] as i64,
            p.msgs_rejected_in[1] as i64,
            p.msgs_rejected_in[2] as i64,
            p.msgs_rejected_in[3] as i64,
            p.msgs_rejected_out[0] as i64,
            p.msgs_rejected_out[1] as i64,
            p.msgs_rejected_out[2] as i64,
            p.msgs_rejected_out[3] as i64,
            p.bytes_forwarded_in as i64,
            p.bytes_forwarded_out as i64,
            p.connects_in as i64,
            p.connects_out as i64,
        ],
    )
    .map_err(|e| StoreError::Database(format!("upsert_profile: {e}")))?;
    Ok(())
}

fn do_all_profiles(conn: &Connection) -> Result<Vec<user::Profile>, StoreError> {
    let mut stmt = conn
        .prepare("SELECT * FROM profiles ORDER BY call ASC")
        .map_err(|e| StoreError::Database(format!("all_profiles prepare: {e}")))?;

    let rows = stmt
        .query_map([], row_to_profile)
        .map_err(|e| StoreError::Database(format!("all_profiles query: {e}")))?;

    Ok(rows.filter_map(Result::ok).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;

    fn open_memory() -> Handle {
        Handle::open(Path::new(":memory:")).unwrap()
    }

    fn now() -> Timestamp {
        Timestamp::from_second(1_700_000_000).unwrap()
    }

    #[test]
    fn srp_credentials_round_trip() {
        let store = open_memory();
        store.get_or_create("N0CALL", now()).unwrap();

        // No credentials initially.
        assert_eq!(store.get_srp_credentials("N0CALL").unwrap(), None);

        let creds = SrpCredentials {
            salt: vec![0xDE, 0xAD, 0xBE, 0xEF],
            verifier: vec![0xCA, 0xFE, 0xBA, 0xBE, 0x01, 0x02],
        };
        store.set_srp_credentials("N0CALL", &creds).unwrap();

        let got = store.get_srp_credentials("N0CALL").unwrap().unwrap();
        assert_eq!(got.salt, creds.salt);
        assert_eq!(got.verifier, creds.verifier);
    }

    #[test]
    fn srp_credentials_no_profile_errors() {
        let store = open_memory();
        let creds = SrpCredentials { salt: vec![1, 2, 3], verifier: vec![4, 5, 6] };
        let err = store.set_srp_credentials("GHOST", &creds).unwrap_err();
        assert!(err.to_string().contains("no profile"), "{err}");
    }

    #[test]
    fn ssh_keys_round_trip() {
        let store = open_memory();
        store.get_or_create("N0CALL", now()).unwrap();

        // No keys initially.
        assert_eq!(store.get_ssh_keys("N0CALL").unwrap(), None);

        let keys = "ssh-ed25519 AAAA... user@host\nssh-rsa BBBB... other@host";
        store.set_ssh_keys("N0CALL", keys).unwrap();

        let got = store.get_ssh_keys("N0CALL").unwrap().unwrap();
        assert_eq!(got, keys);
    }

    #[test]
    fn ssh_keys_no_profile_errors() {
        let store = open_memory();
        let err = store.set_ssh_keys("GHOST", "ssh-ed25519 AAAA...").unwrap_err();
        assert!(err.to_string().contains("no profile"), "{err}");
    }

    #[test]
    fn auth_flags_round_trip() {
        let store = open_memory();
        store.get_or_create("N0CALL", now()).unwrap();

        // Default is empty.
        let flags = store.get_auth_flags("N0CALL").unwrap().unwrap();
        assert_eq!(flags, AuthFlags::empty());

        let new_flags = AuthFlags::HAS_PASSWORD | AuthFlags::HAS_SRP;
        store.set_auth_flags("N0CALL", new_flags).unwrap();

        let got = store.get_auth_flags("N0CALL").unwrap().unwrap();
        assert_eq!(got, new_flags);
    }

    #[test]
    fn auth_flags_no_profile_errors() {
        let store = open_memory();
        let err = store.set_auth_flags("GHOST", AuthFlags::DISABLED).unwrap_err();
        assert!(err.to_string().contains("no profile"), "{err}");
    }

    #[test]
    fn auth_flags_disabled_bit() {
        let store = open_memory();
        store.get_or_create("N0CALL", now()).unwrap();

        store.set_auth_flags("N0CALL", AuthFlags::DISABLED | AuthFlags::KEY_ONLY).unwrap();

        let got = store.get_auth_flags("N0CALL").unwrap().unwrap();
        assert!(got.contains(AuthFlags::DISABLED));
        assert!(got.contains(AuthFlags::KEY_ONLY));
        assert!(!got.contains(AuthFlags::HAS_PASSWORD));
    }

    #[test]
    fn password_hash_round_trip() {
        let store = open_memory();
        store.get_or_create("N0CALL", now()).unwrap();

        assert_eq!(store.get_password_hash("N0CALL").unwrap(), None);

        store.set_password_hash("N0CALL", "$argon2id$v=19$...").unwrap();

        let got = store.get_password_hash("N0CALL").unwrap().unwrap();
        assert_eq!(got, "$argon2id$v=19$...");
    }

    // ── CRUD operations ──────────────────────────────────────

    #[test]
    fn empty_store() {
        let store = open_memory();
        assert_eq!(store.profile_count().unwrap(), 0);
        assert!(store.get("N0CALL").unwrap().is_none());
    }

    #[test]
    fn get_or_create_creates_profile() {
        let store = open_memory();
        let profile = store.get_or_create("n7lem", now()).unwrap();
        assert_eq!(profile.call, "N7LEM"); // Uppercased.
        assert_eq!(profile.last_connected, now());
        assert_eq!(profile.created, now());
    }

    #[test]
    fn get_or_create_returns_existing() {
        let store = open_memory();
        let first = store.get_or_create("N7LEM", now()).unwrap();
        let later = Timestamp::from_second(1_800_000_000).unwrap();
        let second = store.get_or_create("N7LEM", later).unwrap();
        // Should return existing, not overwrite created time.
        assert_eq!(second.created, first.created);
        assert_eq!(store.profile_count().unwrap(), 1);
    }

    #[test]
    fn get_returns_existing() {
        let store = open_memory();
        store.get_or_create("N7LEM", now()).unwrap();
        let profile = store.get("N7LEM").unwrap().unwrap();
        assert_eq!(profile.call, "N7LEM");
    }

    #[test]
    fn get_returns_none_for_missing() {
        let store = open_memory();
        assert!(store.get("NOBODY").unwrap().is_none());
    }

    #[test]
    fn put_updates_profile() {
        let store = open_memory();
        let mut profile = store.get_or_create("N7LEM", now()).unwrap();
        profile.name = "Dan".to_string();
        profile.homebbs = "W1AW".to_string();
        profile.qth = "CT".to_string();
        profile.zip = "06117".to_string();
        store.put(profile).unwrap();

        let loaded = store.get("N7LEM").unwrap().unwrap();
        assert_eq!(loaded.name, "Dan");
        assert_eq!(loaded.homebbs, "W1AW");
        assert_eq!(loaded.qth, "CT");
        assert_eq!(loaded.zip, "06117");
    }

    #[test]
    fn profile_count_after_inserts() {
        let store = open_memory();
        store.get_or_create("N7LEM", now()).unwrap();
        store.get_or_create("W1AW", now()).unwrap();
        assert_eq!(store.profile_count().unwrap(), 2);
    }

    #[test]
    fn all_profiles_sorted_by_call() {
        let store = open_memory();
        store.get_or_create("W1AW", now()).unwrap();
        store.get_or_create("N7LEM", now()).unwrap();
        let all = store.all_profiles().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].call, "N7LEM");
        assert_eq!(all[1].call, "W1AW");
    }

    // ── record_login ─────────────────────────────────────────

    #[test]
    fn record_login_creates_and_updates() {
        let store = open_memory();
        store.record_login("N7LEM", now()).unwrap();

        let profile = store.get("N7LEM").unwrap().unwrap();
        assert_eq!(profile.connects_in, 1);
        assert_eq!(profile.last_connected, now());
    }

    #[test]
    fn record_login_increments_counter() {
        let store = open_memory();
        store.record_login("N7LEM", now()).unwrap();
        let later = Timestamp::from_second(1_800_000_000).unwrap();
        store.record_login("N7LEM", later).unwrap();

        let profile = store.get("N7LEM").unwrap().unwrap();
        assert_eq!(profile.connects_in, 2);
        assert_eq!(profile.last_connected, later);
    }

    // ── lookup_homebbs ───────────────────────────────────────

    #[test]
    fn lookup_homebbs_returns_set_value() {
        let store = open_memory();
        let mut profile = store.get_or_create("N7LEM", now()).unwrap();
        profile.homebbs = "W1AW".to_string();
        store.put(profile).unwrap();

        assert_eq!(store.lookup_homebbs("N7LEM").unwrap(), Some("W1AW".into()));
    }

    #[test]
    fn lookup_homebbs_empty_returns_none() {
        let store = open_memory();
        store.get_or_create("N7LEM", now()).unwrap();
        assert!(store.lookup_homebbs("N7LEM").unwrap().is_none());
    }

    #[test]
    fn lookup_homebbs_unknown_call() {
        let store = open_memory();
        assert!(store.lookup_homebbs("NOBODY").unwrap().is_none());
    }

    // ── put preserves counters ───────────────────────────────

    #[test]
    fn put_preserves_msg_counters() {
        let store = open_memory();
        let mut profile = store.get_or_create("N7LEM", now()).unwrap();
        profile.msgs_received = [10, 20, 30, 60];
        profile.msgs_sent = [5, 10, 15, 30];
        profile.bytes_forwarded_in = 1024;
        profile.bytes_forwarded_out = 2048;
        store.put(profile).unwrap();

        let loaded = store.get("N7LEM").unwrap().unwrap();
        assert_eq!(loaded.msgs_received, [10, 20, 30, 60]);
        assert_eq!(loaded.msgs_sent, [5, 10, 15, 30]);
        assert_eq!(loaded.bytes_forwarded_in, 1024);
        assert_eq!(loaded.bytes_forwarded_out, 2048);
    }

    #[test]
    fn put_leaves_the_identity_columns_alone() {
        let store = open_memory();
        let mut profile = store.get_or_create("N7LEM", now()).unwrap();
        let creds = SrpCredentials { salt: vec![1, 2, 3], verifier: vec![4, 5, 6] };
        store.set_srp_credentials("N7LEM", &creds).unwrap();
        store.set_ssh_keys("N7LEM", "ssh-ed25519 AAAA").unwrap();
        store.set_auth_flags("N7LEM", AuthFlags::KEY_ONLY).unwrap();

        profile.name = "Dan".to_string();
        store.put(profile).unwrap();

        assert_eq!(store.get("N7LEM").unwrap().unwrap().name, "Dan");
        assert_eq!(store.get_srp_credentials("N7LEM").unwrap(), Some(creds));
        assert_eq!(store.get_ssh_keys("N7LEM").unwrap().as_deref(), Some("ssh-ed25519 AAAA"));
        assert_eq!(store.get_auth_flags("N7LEM").unwrap(), Some(AuthFlags::KEY_ONLY));
    }
}
