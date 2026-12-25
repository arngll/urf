// SPDX-License-Identifier: ISC

use std::num::NonZeroU64;

use rusqlite::{Transaction, params};

use urf::store::actor::{DbActor, Reader};
use urf::store::error::{StoreError, corrupt};
use userd_client::sessions::Number;

#[derive(Clone)]
pub struct Handle {
    db: DbActor,
}

impl Handle {
    pub(in crate::store) fn on(db: DbActor) -> Self {
        Self { db }
    }

    pub(crate) fn take_block(&self, size: u64) -> Result<NonZeroU64, StoreError> {
        self.db.write(move |tx| {
            let first = bound(&Reader::of(tx))?;
            set_bound(tx, first.get().saturating_add(size))?;
            Ok(first)
        })
    }

    pub(crate) fn raise_above(&self, number: Number) -> Result<(), StoreError> {
        if number.get() < self.db.read(|conn| Ok::<_, StoreError>(bound(conn)?))?.get() {
            return Ok(());
        }
        self.db.write(move |tx| {
            let raised = bound(&Reader::of(tx))?.get().max(number.get().saturating_add(1));
            set_bound(tx, raised)?;
            Ok(())
        })
    }
}

fn bound(conn: &Reader<'_>) -> rusqlite::Result<NonZeroU64> {
    let stored: i64 = conn
        .prepare_cached("SELECT bound FROM session_numbers")?
        .query_row([], |row| row.get("bound"))?;
    u64::try_from(stored)
        .ok()
        .and_then(NonZeroU64::new)
        .ok_or_else(|| corrupt(format!("the bound of the session numbers, {stored}")))
}

fn set_bound(tx: &Transaction<'_>, bound: u64) -> rusqlite::Result<()> {
    let bound =
        i64::try_from(bound).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    tx.prepare_cached("UPDATE session_numbers SET bound = ?1")?.execute(params![bound]).map(|_| ())
}
