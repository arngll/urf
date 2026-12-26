// SPDX-License-Identifier: ISC

//! Generic closure-dispatch SQLite actor.
//!
//! [`DbActor`] owns a [`rusqlite::Connection`] on a dedicated OS thread and
//! accepts boxed closures via a bounded channel, so a store needs no
//! `Request` enum or dispatch loop of its own.  All store interactions are
//! synchronous.
//!
//! # Design
//!
//! The actor thread runs a simple loop: receive a boxed closure, execute it
//! against the owned `Connection`, repeat.  Callers use [`DbActor::read`] to
//! send a closure and block on a bounded(1) reply channel for the result,
//! which carries any error.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::Duration;

use rusqlite::{CachedStatement, Connection, Params, Row, Transaction, TransactionBehavior};

use crate::error::StoreError;

/// Channel capacity for the actor's request queue.
const CHANNEL_CAPACITY: usize = 256;

const STATEMENT_CACHE: usize = 128;

/// Standard PRAGMA settings applied to every store connection.
const PRAGMAS: &str = "PRAGMA foreign_keys = ON;";
const SYNC_EACH_COMMIT: &str = "PRAGMA synchronous = FULL;";
const SYNC_AT_CHECKPOINTS: &str = "PRAGMA synchronous = NORMAL;";

const LOCK_RETRY: Duration = Duration::from_millis(10);

const WARN_AFTER_RETRIES: i32 = 500;

const WAL: &str = "PRAGMA journal_mode = WAL;";
const WAIT_FOR_WRITER: &str = "BEGIN IMMEDIATE; COMMIT;";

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
pub struct DbActor {
    tx: SyncSender<Job>,
}

impl DbActor {
    /// Open a SQLite database at `path`, apply standard pragmas and the
    /// given schema, then spawn the actor thread.
    pub fn open(path: &Path, schema: &'static str, thread_name: &str) -> Result<Self, StoreError> {
        Self::open_syncing(SYNC_EACH_COMMIT, path, schema, thread_name)
    }

    pub fn open_versioned(
        path: &Path,
        schema: &'static str,
        version: i32,
        thread_name: &str,
    ) -> Result<Self, StoreError> {
        let db = Self::open(path, "", thread_name)?;
        let database = path.to_owned();
        db.write(move |tx| create_or_check(tx, database, schema, version))?;
        Ok(db)
    }

    pub fn open_losing_last_commits(
        path: &Path,
        schema: &'static str,
        thread_name: &str,
    ) -> Result<Self, StoreError> {
        Self::open_syncing(SYNC_AT_CHECKPOINTS, path, schema, thread_name)
    }

    fn open_syncing(
        synchronous: &'static str,
        path: &Path,
        schema: &'static str,
        thread_name: &str,
    ) -> Result<Self, StoreError> {
        let mut conn = Connection::open(path)?;
        conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE);
        conn.busy_handler(Some(wait_for_lock(path.to_owned())))?;
        wal(&conn)?;
        conn.execute_batch(PRAGMAS)?;
        conn.execute_batch(synchronous)?;
        immediate(&conn, |tx| tx.execute_batch(schema).map_err(StoreError::from))?;

        let (tx, rx) = sync_channel::<Job>(CHANNEL_CAPACITY);

        std::thread::Builder::new().name(thread_name.to_string()).spawn(move || {
            while let Ok(f) = rx.recv() {
                f(&conn);
            }
        })?;

        Ok(Self { tx })
    }

    pub fn read<T, E>(
        &self,
        f: impl FnOnce(&Reader<'_>) -> Result<T, E> + Send + 'static,
    ) -> Result<T, E>
    where
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        self.run(move |conn| f(&Reader { conn }))
    }

    pub fn write<T, E>(
        &self,
        f: impl FnOnce(&Transaction<'_>) -> Result<T, E> + Send + 'static,
    ) -> Result<T, E>
    where
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        self.run(move |conn| immediate(conn, f))
    }

    /// Execute `f` on the actor thread and return its result.
    ///
    /// Blocks the calling thread until the actor executes the closure and
    /// sends the result back through a bounded(1) reply channel.
    fn run<T, E>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, E> + Send + 'static,
    ) -> Result<T, E>
    where
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        let (reply_tx, reply_rx) = sync_channel(1);
        self.tx
            .send(Box::new(move |conn| {
                let _ = reply_tx.send(f(conn));
            }))
            .map_err(|_| StoreError::Gone)?;
        reply(&reply_rx)?
    }
}

fn reply<T>(replies: &Receiver<T>) -> Result<T, StoreError> {
    let reply = match tokio::runtime::Handle::try_current() {
        Ok(runtime) if runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| replies.recv())
        }
        _ => replies.recv(),
    };
    reply.map_err(|_| StoreError::Gone)
}

fn wait_for_lock(database: PathBuf) -> impl FnMut(i32) -> bool + Send + 'static {
    move |retries| {
        if retries == WARN_AFTER_RETRIES {
            log::warn!("{}: still waiting for another connection's lock", database.display());
        }
        std::thread::sleep(LOCK_RETRY);
        true
    }
}

fn wal(conn: &Connection) -> Result<(), StoreError> {
    loop {
        match conn.execute_batch(WAL) {
            Err(err) if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => {
                conn.execute_batch(WAIT_FOR_WRITER)?;
            }
            done => return done.map_err(StoreError::from),
        }
    }
}

fn create_or_check(
    tx: &Transaction<'_>,
    database: PathBuf,
    schema: &str,
    wanted: i32,
) -> Result<(), StoreError> {
    let found: i32 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let new: bool =
        tx.query_row("SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema)", [], |row| row.get(0))?;
    if found == 0 && new {
        tx.execute_batch(schema)?;
        tx.pragma_update(None, "user_version", wanted)?;
        return Ok(());
    }
    if found != wanted {
        return Err(StoreError::SchemaVersion { database, found, wanted });
    }
    Ok(())
}

fn immediate<T, E: From<StoreError>>(
    conn: &Connection,
    f: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
) -> Result<T, E> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
        .map_err(StoreError::from)?;
    let value = f(&tx)?;
    tx.commit().map_err(StoreError::from)?;
    Ok(value)
}

pub struct Reader<'c> {
    conn: &'c Connection,
}

impl<'c> Reader<'c> {
    pub fn of(conn: &'c Connection) -> Self {
        Self { conn }
    }

    pub fn prepare_cached(&self, sql: &str) -> rusqlite::Result<CachedStatement<'c>> {
        let statement = self.conn.prepare_cached(sql)?;
        if statement.readonly() {
            Ok(statement)
        } else {
            Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_READONLY),
                Some(format!("a read may not write: {sql}")),
            ))
        }
    }

    pub fn snapshot<T, E: From<StoreError>>(
        &self,
        f: impl FnOnce(&Reader<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let tx = self.conn.unchecked_transaction().map_err(StoreError::from)?;
        let value = f(&Reader { conn: &tx })?;
        tx.commit().map_err(StoreError::from)?;
        Ok(value)
    }

    pub fn query_row<T, P: Params>(
        &self,
        sql: &str,
        params: P,
        f: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        self.prepare_cached(sql)?.query_row(params, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(path: &Path, sql: &'static str) -> Result<DbActor, StoreError> {
        let schema = Schema { version: NonZeroI32::new(1).unwrap(), sql };
        DbActor::open(path, &schema, Syncs::EachCommit, "test-store")
    }

    #[test]
    fn a_write_returns_its_result() -> Result<(), StoreError> {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir.path().join("test.db"), "")?;
        let answer = db.write(|conn| {
            conn.execute_batch("CREATE TABLE t (x INTEGER)")?;
            conn.execute("INSERT INTO t VALUES (?1)", rusqlite::params![42])?;
            Ok::<_, StoreError>(conn.query_row("SELECT x FROM t", [], |row| row.get::<_, i64>(0))?)
        })?;
        assert_eq!(answer, 42);
        Ok(())
    }

    #[test]
    fn a_write_is_read_back() -> Result<(), StoreError> {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir.path().join("test.db"), "")?;
        db.write(|conn| Ok::<_, StoreError>(conn.execute_batch("CREATE TABLE t (x INTEGER)")?))?;
        db.write(|conn| Ok::<_, StoreError>(conn.execute("INSERT INTO t VALUES (1)", [])?))?;
        let count = db.read(|conn| {
            Ok::<_, StoreError>(
                conn.query_row("SELECT COUNT(*) FROM t", [], |row| row.get::<_, i64>(0))?,
            )
        })?;
        assert_eq!(count, 1);
        Ok(())
    }

    fn synchronous(syncs: Syncs) -> i64 {
        let dir = tempfile::tempdir().unwrap();
        let schema = Schema { version: NonZeroI32::new(1).unwrap(), sql: "" };
        let db =
            DbActor::open(&dir.path().join("test.db"), &schema, syncs, "test-synchronous").unwrap();
        db.write(|tx| {
            Ok::<_, StoreError>(tx.query_row("PRAGMA synchronous", [], |row| row.get::<_, i64>(0))?)
        })
        .unwrap()
    }

    #[test]
    fn a_store_that_syncs_each_commit_is_synchronous_full() {
        const FULL: i64 = 2;
        assert_eq!(synchronous(Syncs::EachCommit), FULL);
    }

    #[test]
    fn a_store_that_syncs_at_checkpoints_is_synchronous_normal() {
        const NORMAL: i64 = 1;
        assert_eq!(synchronous(Syncs::AtCheckpoints), NORMAL);
    }

    #[test]
    fn clone_shares_actor() -> Result<(), StoreError> {
        let dir = tempfile::tempdir().unwrap();
        let db1 = open(&dir.path().join("test.db"), "")?;
        let db2 = db1.clone();
        db1.write(|conn| Ok::<_, StoreError>(conn.execute_batch("CREATE TABLE t (x INTEGER)")?))?;
        db2.write(|conn| Ok::<_, StoreError>(conn.execute("INSERT INTO t VALUES (99)", [])?))?;
        let val = db1.read(|conn| {
            Ok::<_, StoreError>(conn.query_row("SELECT x FROM t", [], |row| row.get::<_, i64>(0))?)
        })?;
        assert_eq!(val, 99);
        Ok(())
    }

    #[test]
    fn schema_applied_on_open() -> Result<(), StoreError> {
        let dir = tempfile::tempdir().unwrap();
        let db = open(
            &dir.path().join("test.db"),
            "CREATE TABLE IF NOT EXISTS things (id INTEGER PRIMARY KEY);",
        )?;
        db.write(|conn| {
            Ok::<_, StoreError>(conn.execute("INSERT INTO things (id) VALUES (7)", [])?)
        })?;
        let got = db.read(|conn| {
            Ok::<_, StoreError>(
                conn.query_row("SELECT id FROM things", [], |row| row.get::<_, i64>(0))?,
            )
        })?;
        assert_eq!(got, 7);
        Ok(())
    }

    fn open_things(path: &Path, version: i32) -> Result<DbActor, StoreError> {
        let schema = Schema {
            version: NonZeroI32::new(version).unwrap(),
            sql: "CREATE TABLE things (id INTEGER);",
        };
        DbActor::open(path, &schema, Syncs::EachCommit, "test-version")
    }

    fn ids(db: &DbActor) -> Vec<i64> {
        db.read(|conn| {
            let mut statement = conn.prepare_cached("SELECT id FROM things ORDER BY id")?;
            let ids = statement.query_map([], |row| row.get(0))?;
            Ok::<_, StoreError>(ids.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap()
    }

    #[test]
    fn a_new_database_gets_the_schema_and_its_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let db = open_things(&path, 7).unwrap();
        assert_eq!(ids(&db), Vec::<i64>::new());
        let version: i32 = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 7);
    }

    #[test]
    fn a_database_of_the_wanted_version_opens_with_what_it_holds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let db = open_things(&path, 7).unwrap();
        db.write(|tx| Ok::<_, StoreError>(tx.execute("INSERT INTO things VALUES (42)", [])?))
            .unwrap();
        drop(db);
        assert_eq!(ids(&open_things(&path, 7).unwrap()), [42]);
    }

    fn assert_refused(path: &Path, found: i32) {
        let refused = open_things(path, 7).map(drop).unwrap_err();
        assert_eq!(
            refused.to_string(),
            format!(
                "{}: the database has schema version {found}, and this program needs version 7",
                path.display()
            )
        );
        let version: i32 = Connection::open(path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, found);
    }

    #[test]
    fn a_database_of_an_older_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        drop(open_things(&path, 6).unwrap());
        assert_refused(&path, 6);
    }

    #[test]
    fn a_database_of_a_newer_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        drop(open_things(&path, 8).unwrap());
        assert_refused(&path, 8);
    }

    #[test]
    fn a_database_with_tables_and_no_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE things (id INTEGER);")
            .unwrap();
        assert_refused(&path, 0);
    }

    #[test]
    fn a_database_error_is_carried_whole() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir.path().join("test.db"), "").unwrap();
        let err = db
            .read(|conn| {
                Ok::<_, StoreError>(conn.prepare_cached("SELECT * FROM no_such_table").map(drop)?)
            })
            .unwrap_err();
        assert!(
            matches!(&err, StoreError::Database(rusqlite::Error::SqliteFailure(_, Some(text))) if text == "no such table: no_such_table"),
            "{err:?}"
        );
    }

    #[test]
    fn a_call_from_a_runtime_worker_does_not_stop_the_other_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir.path().join("test.db"), "").unwrap();
        let runtime =
            tokio::runtime::Builder::new_multi_thread().worker_threads(1).build().unwrap();
        let (ran, other_ran) = std::sync::mpsc::channel();
        let call = runtime.spawn(async move {
            tokio::spawn(async move { ran.send("the other task ran") });
            db.read(move |_| {
                Ok::<_, StoreError>(other_ran.recv().expect("a word from the other task"))
            })
        });
        assert_eq!(runtime.block_on(call).unwrap().unwrap(), "the other task ran");
    }

    #[test]
    fn a_store_closing_on_one_thread_while_another_opens_it_does_not_deadlock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        for _ in 0..500 {
            let db = open(&path, "").unwrap();
            db.write(|conn| {
                Ok::<_, StoreError>(conn.execute_batch("CREATE TABLE IF NOT EXISTS t (x INTEGER)")?)
            })
            .unwrap();
            drop(db);
            drop(Connection::open(&path).unwrap());
        }
    }

    #[test]
    fn a_connection_waits_for_the_write_lock_however_often_it_has_tried() {
        let mut wait = wait_for_lock("test.db".into());
        assert_eq!([0, 1, 1_000, i32::MAX].map(&mut wait), [true; 4]);
    }

    #[test]
    fn a_read_cannot_write() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir.path().join("test.db"), "CREATE TABLE t (x INTEGER);").unwrap();
        let err = db
            .read(|conn| {
                Ok::<_, StoreError>(conn.prepare_cached("INSERT INTO t VALUES (1)")?.execute([])?)
            })
            .unwrap_err();
        assert!(
            matches!(&err, StoreError::Database(rusqlite::Error::SqliteFailure(failure, _)) if failure.code == rusqlite::ErrorCode::ReadOnly),
            "{err:?}"
        );
        let count = db
            .read(|conn| {
                Ok::<_, StoreError>(
                    conn.query_row("SELECT COUNT(*) FROM t", [], |row| row.get::<_, i64>(0))?,
                )
            })
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn a_failed_write_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir.path().join("test.db"), "CREATE TABLE t (x INTEGER);").unwrap();
        let err = db
            .write(|tx| {
                tx.execute("INSERT INTO t VALUES (1)", [])?;
                Ok::<_, StoreError>(tx.execute("INSERT INTO no_such_table VALUES (1)", [])?)
            })
            .unwrap_err();
        assert!(matches!(err, StoreError::Database(_)), "{err:?}");
        let count = db
            .read(|conn| {
                Ok::<_, StoreError>(
                    conn.query_row("SELECT COUNT(*) FROM t", [], |row| row.get::<_, i64>(0))?,
                )
            })
            .unwrap();
        assert_eq!(count, 0);
        db.write(|tx| Ok::<_, StoreError>(tx.execute("INSERT INTO t VALUES (2)", [])?)).unwrap();
        let sum = db
            .read(|conn| {
                Ok::<_, StoreError>(
                    conn.query_row("SELECT SUM(x) FROM t", [], |row| row.get::<_, i64>(0))?,
                )
            })
            .unwrap();
        assert_eq!(sum, 2);
    }

    #[test]
    fn a_write_waits_for_another_writer_and_reads_what_it_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let db = open(&path, "CREATE TABLE IF NOT EXISTS t (x INTEGER);").unwrap();
        db.write(|tx| Ok::<_, StoreError>(tx.execute("INSERT INTO t VALUES (1)", [])?)).unwrap();
        let other = Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE; UPDATE t SET x = x + 10;").unwrap();
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            let seen = db
                .write(|tx| {
                    let x: i64 = tx.query_row("SELECT x FROM t", [], |row| row.get(0))?;
                    tx.execute("UPDATE t SET x = ?1", [x + 100])?;
                    Ok::<_, StoreError>(x)
                })
                .unwrap();
            let _ = seen_tx.send(seen);
            db
        });
        assert_eq!(
            seen_rx.recv_timeout(std::time::Duration::from_millis(200)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        );
        other.execute_batch("COMMIT;").unwrap();
        assert_eq!(seen_rx.recv(), Ok(11));
        let db = writer.join().unwrap();
        let x = db
            .read(|conn| {
                Ok::<_, StoreError>(
                    conn.query_row("SELECT x FROM t", [], |row| row.get::<_, i64>(0))?,
                )
            })
            .unwrap();
        assert_eq!(x, 111);
    }

    #[test]
    fn an_open_waits_for_another_writer_on_a_database_not_yet_in_wal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let other = Connection::open(&path).unwrap();
        other
            .execute_batch("CREATE TABLE t (x INTEGER); PRAGMA user_version = 1; BEGIN IMMEDIATE;")
            .unwrap();
        let (opened_tx, opened_rx) = std::sync::mpsc::channel();
        let opening = path.clone();
        std::thread::spawn(move || {
            let _ = opened_tx.send(open(&opening, "").map(|_| ()));
        });
        let early = opened_rx.recv_timeout(std::time::Duration::from_millis(200));
        assert!(matches!(early, Err(std::sync::mpsc::RecvTimeoutError::Timeout)), "{early:?}");
        other.execute_batch("COMMIT;").unwrap();
        let opened = opened_rx.recv();
        assert!(matches!(opened, Ok(Ok(()))), "{opened:?}");
        let mode: String = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }

    #[test]
    fn connections_opening_one_new_database_together_all_open_it_in_wal() {
        const ROUNDS: usize = 20;
        const OPENERS: usize = 8;
        for round in 0..ROUNDS {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("test.db");
            let together = std::sync::Arc::new(std::sync::Barrier::new(OPENERS));
            let openers: Vec<_> = (0..OPENERS)
                .map(|_| {
                    let path = path.clone();
                    let together = together.clone();
                    std::thread::spawn(move || {
                        together.wait();
                        open(&path, "CREATE TABLE IF NOT EXISTS t (x INTEGER);").map(|_| ())
                    })
                })
                .collect();
            for opener in openers {
                let opened = opener.join().unwrap();
                assert!(matches!(opened, Ok(())), "round {round}: {opened:?}");
            }
            let mode: String = Connection::open(&path)
                .unwrap()
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                .unwrap();
            assert_eq!(mode, "wal", "round {round}");
        }
    }
}
