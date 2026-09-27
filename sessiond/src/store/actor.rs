// SPDX-License-Identifier: MIT

//! Generic closure-dispatch SQLite actor.
//!
//! [`DbActor`] owns a [`rusqlite::Connection`] on a dedicated OS thread and
//! accepts boxed closures via a bounded channel.  This eliminates the
//! per-store `Request` enum and dispatch loop boilerplate while keeping
//! all store interactions synchronous.
//!
//! # Design
//!
//! The actor thread runs a simple loop: receive a boxed closure, execute it
//! against the owned `Connection`, repeat.  Callers use [`DbActor::call`] to
//! send a closure and block on a bounded(1) reply channel for the result,
//! propagating errors structurally.

use std::path::Path;
use std::sync::mpsc::{SyncSender, sync_channel};

use rusqlite::Connection;

use crate::store::error::StoreError;

/// Channel capacity for the actor's request queue.
const CHANNEL_CAPACITY: usize = 256;

/// Standard PRAGMA settings applied to every store connection.
const PRAGMAS: &str = "PRAGMA busy_timeout = 5000;
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;";

/// A boxed closure that runs on the actor thread.
type Job = Box<dyn FnOnce(&Connection) + Send>;

/// A closure-based SQLite actor that owns a `Connection` on a dedicated
/// OS thread.
///
/// Callers send boxed closures via a bounded channel and receive
/// results through a bounded(1) reply channel.
///
/// Dropping every clone of a `DbActor` closes the channel and causes the
/// actor thread to exit.
#[derive(Clone)]
pub(crate) struct DbActor {
    tx: SyncSender<Job>,
}

impl DbActor {
    /// Open a SQLite database at `path`, apply standard pragmas and the
    /// given schema, then spawn the actor thread.
    pub(crate) fn open(
        path: &Path,
        schema: &'static str,
        thread_name: &str,
    ) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        conn.execute_batch(PRAGMAS)?;
        conn.execute_batch(schema)?;

        let (tx, rx) = sync_channel::<Job>(CHANNEL_CAPACITY);

        std::thread::Builder::new().name(thread_name.to_string()).spawn(move || {
            while let Ok(f) = rx.recv() {
                f(&conn);
            }
        })?;

        Ok(Self { tx })
    }

    /// Execute `f` on the actor thread and return its result.
    ///
    /// Blocks the calling thread until the actor executes the closure and
    /// sends the result back through a bounded(1) reply channel.
    pub(crate) fn call<T, E>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, E> + Send + 'static,
    ) -> Result<T, StoreError>
    where
        T: Send + 'static,
        E: Into<StoreError> + Send + 'static,
    {
        let (reply_tx, reply_rx) = sync_channel(1);
        self.tx
            .send(Box::new(move |conn| {
                let _ = reply_tx.send(f(conn));
            }))
            .map_err(|_| StoreError::Gone)?;
        let reply = match tokio::runtime::Handle::try_current() {
            Ok(runtime)
                if runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread =>
            {
                tokio::task::block_in_place(|| reply_rx.recv())
            }
            _ => reply_rx.recv(),
        };
        reply.map_err(|_| StoreError::Gone)?.map_err(Into::into)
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
            conn.execute_batch("CREATE TABLE t (x INTEGER)")?;
            conn.execute("INSERT INTO t VALUES (?1)", rusqlite::params![42])?;
            conn.query_row("SELECT x FROM t", [], |row| row.get::<_, i64>(0))
        })?;
        assert_eq!(answer, 42);
        Ok(())
    }

    #[test]
    fn call_executes_write() -> Result<(), StoreError> {
        let dir = tempfile::tempdir().unwrap();
        let db = DbActor::open(&dir.path().join("test.db"), "", "test-write")?;
        db.call(|conn| conn.execute_batch("CREATE TABLE t (x INTEGER)"))?;
        db.call(|conn| conn.execute("INSERT INTO t VALUES (1)", []))?;
        let count = db.call(|conn| {
            conn.query_row("SELECT COUNT(*) FROM t", [], |row| row.get::<_, i64>(0))
        })?;
        assert_eq!(count, 1);
        Ok(())
    }

    #[test]
    fn clone_shares_actor() -> Result<(), StoreError> {
        let dir = tempfile::tempdir().unwrap();
        let db1 = DbActor::open(&dir.path().join("test.db"), "", "test-clone")?;
        let db2 = db1.clone();
        db1.call(|conn| conn.execute_batch("CREATE TABLE t (x INTEGER)"))?;
        db2.call(|conn| conn.execute("INSERT INTO t VALUES (99)", []))?;
        let val =
            db1.call(|conn| conn.query_row("SELECT x FROM t", [], |row| row.get::<_, i64>(0)))?;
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
        db.call(|conn| conn.execute("INSERT INTO things (id) VALUES (7)", []))?;
        let got = db
            .call(|conn| conn.query_row("SELECT id FROM things", [], |row| row.get::<_, i64>(0)))?;
        assert_eq!(got, 7);
        Ok(())
    }

    #[test]
    fn a_database_error_is_carried_whole() {
        let dir = tempfile::tempdir().unwrap();
        let db = DbActor::open(&dir.path().join("test.db"), "", "test-error").unwrap();
        let err = db.call(|conn| conn.execute("SELECT * FROM no_such_table", [])).unwrap_err();
        assert!(
            matches!(&err, StoreError::Database(rusqlite::Error::SqliteFailure(_, Some(text))) if text == "no such table: no_such_table"),
            "{err:?}"
        );
    }

    #[test]
    fn a_call_from_a_runtime_worker_does_not_stop_the_other_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let db = DbActor::open(&dir.path().join("test.db"), "", "test-worker").unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let woke_after = runtime.block_on(async move {
            let started = std::time::Instant::now();
            let timer = tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                started.elapsed()
            });
            let slow = tokio::spawn(async move {
                db.call(|_| {
                    std::thread::sleep(std::time::Duration::from_millis(400));
                    Ok::<_, rusqlite::Error>(())
                })
            });
            tokio::task::yield_now().await;
            slow.await.unwrap().unwrap();
            timer.await.unwrap()
        });
        assert!(
            woke_after < std::time::Duration::from_millis(300),
            "the timer task waited {woke_after:?} behind a database call"
        );
    }

    #[test]
    #[ignore]
    fn a_store_closing_on_one_thread_while_another_opens_it_does_not_deadlock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for _ in 0..500 {
                let db = DbActor::open(&path, "", "test-race").unwrap();
                db.call(|conn| conn.execute_batch("CREATE TABLE IF NOT EXISTS t (x INTEGER)"))
                    .unwrap();
                drop(db);
                drop(Connection::open(&path).unwrap());
            }
            let _ = done_tx.send(());
        });
        assert_eq!(done_rx.recv_timeout(std::time::Duration::from_secs(60)), Ok(()));
    }
}
