// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Generic closure-dispatch SQLite actor.
//!
//! [`DbActor`] owns a [`rusqlite::Connection`] on a dedicated OS thread and
//! accepts boxed closures via a bounded crossbeam channel.  This eliminates
//! the per-store `Request` enum and dispatch loop boilerplate while keeping
//! all store interactions synchronous.
//!
//! # Design
//!
//! The actor thread runs a simple loop: receive a boxed closure, execute it
//! against the owned `Connection`, repeat.  Callers use [`DbActor::call`] to
//! send a closure and block on a bounded(1) reply channel for the result,
//! propagating errors structurally.

use std::path::Path;

use crossbeam_channel::Sender;
use rusqlite::Connection;

use crate::store::error::StoreError;

/// Channel capacity for the actor's request queue.
const CHANNEL_CAPACITY: usize = 256;

/// Standard PRAGMA settings applied to every store connection.
const PRAGMAS: &str = "PRAGMA busy_timeout = 5000;
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;";

/// A closure-based SQLite actor that owns a `Connection` on a dedicated
/// OS thread.
///
/// Callers send boxed closures via a bounded crossbeam channel and receive
/// results through a bounded(1) reply channel.
///
/// Dropping every clone of a `DbActor` closes the channel and causes the
/// actor thread to exit.
/// A boxed closure that runs on the actor thread.
type Job = Box<dyn FnOnce(&Connection) + Send>;

#[derive(Clone)]
pub struct DbActor {
    tx: Sender<Job>,
}

impl DbActor {
    /// Open a SQLite database at `path`, apply standard pragmas and the
    /// given schema, then spawn the actor thread.
    pub fn open(path: &Path, schema: &'static str, thread_name: &str) -> Result<Self, StoreError> {
        let conn =
            Connection::open(path).map_err(|e| StoreError::Database(format!("open: {e}")))?;

        conn.execute_batch(PRAGMAS).map_err(|e| StoreError::Database(format!("pragmas: {e}")))?;

        conn.execute_batch(schema).map_err(|e| StoreError::Database(format!("schema: {e}")))?;

        let (tx, rx): (Sender<Job>, _) = crossbeam_channel::bounded(CHANNEL_CAPACITY);

        let name = thread_name.to_string();
        std::thread::Builder::new()
            .name(name.clone())
            .spawn(move || {
                while let Ok(f) = rx.recv() {
                    f(&conn);
                }
            })
            .map_err(|e| StoreError::Database(format!("spawn {name}: {e}")))?;

        Ok(Self { tx })
    }

    /// Execute `f` on the actor thread and return its result.
    ///
    /// Blocks the calling thread until the actor executes the closure and
    /// sends the result back through a bounded(1) reply channel.
    pub fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> T + Send + 'static,
    ) -> Result<T, StoreError> {
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        self.tx
            .send(Box::new(move |conn| {
                let _ = reply_tx.send(f(conn));
            }))
            .map_err(|_| StoreError::Database("actor thread has shut down".into()))?;
        reply_rx.recv().map_err(|_| StoreError::Database("actor reply channel closed".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_returns_result() -> Result<(), StoreError> {
        let dir = tempfile::tempdir().unwrap();
        let db = DbActor::open(&dir.path().join("test.db"), "", "test-actor")?;
        let answer = db.call(|conn| {
            conn.execute_batch("CREATE TABLE t (x INTEGER)").unwrap();
            conn.execute("INSERT INTO t VALUES (?1)", rusqlite::params![42]).unwrap();
            conn.query_row("SELECT x FROM t", [], |row| row.get::<_, i64>(0)).unwrap()
        })?;
        assert_eq!(answer, 42);
        Ok(())
    }

    #[test]
    fn call_executes_write() -> Result<(), StoreError> {
        let dir = tempfile::tempdir().unwrap();
        let db = DbActor::open(&dir.path().join("test.db"), "", "test-write")?;
        db.call(|conn| {
            conn.execute_batch("CREATE TABLE t (x INTEGER)").unwrap();
        })?;
        db.call(|conn| {
            conn.execute("INSERT INTO t VALUES (1)", []).unwrap();
        })?;
        let count = db.call(|conn| {
            conn.query_row("SELECT COUNT(*) FROM t", [], |row| row.get::<_, i64>(0)).unwrap()
        })?;
        assert_eq!(count, 1);
        Ok(())
    }

    #[test]
    fn clone_shares_actor() -> Result<(), StoreError> {
        let dir = tempfile::tempdir().unwrap();
        let db1 = DbActor::open(&dir.path().join("test.db"), "", "test-clone")?;
        let db2 = db1.clone();
        db1.call(|conn| {
            conn.execute_batch("CREATE TABLE t (x INTEGER)").unwrap();
        })?;
        db2.call(|conn| {
            conn.execute("INSERT INTO t VALUES (99)", []).unwrap();
        })?;
        let val = db1.call(|conn| {
            conn.query_row("SELECT x FROM t", [], |row| row.get::<_, i64>(0)).unwrap()
        })?;
        assert_eq!(val, 99);
        Ok(())
    }

    #[test]
    fn schema_applied_on_open() -> Result<(), StoreError> {
        let dir = tempfile::tempdir().unwrap();
        let db = DbActor::open(
            &dir.path().join("test.db"),
            "CREATE TABLE IF NOT EXISTS things (id INTEGER PRIMARY KEY);",
            "test-schema",
        )?;
        let count = db.call(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='things'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
        })?;
        assert_eq!(count, 1);
        Ok(())
    }

    #[test]
    fn dropped_actor_shuts_down() -> Result<(), StoreError> {
        let dir = tempfile::tempdir().unwrap();
        let db = DbActor::open(&dir.path().join("test.db"), "", "test-drop")?;
        drop(db);
        // The actor thread should exit; this test just verifies no panic.
        Ok(())
    }
}
