// SPDX-License-Identifier: ISC

//! SQLite-backed HADR store.
//!
//! Uses [`DbActor`] to dispatch SQL operations on a
//! dedicated thread.  The `do_*` helper functions contain the actual SQL logic.
//!
//! HADR (Historical Adaptive Dynamic Routing) tracks forwarding performance per
//! destination/partner pair and uses EWMA-smoothed RTT, success rate, and hop
//! count to auto-select the best forwarding partner.

use std::path::Path;
use std::time::Duration;
use urf::store::actor::Reader;

use urf::types::fwd_history::DestinationHistory;

use urf::types::fwd_history::Outcome;

use jiff::{SignedDuration, Timestamp};
use rusqlite::{OptionalExtension, Transaction, params};
use urf::types::fwd_history::PartnerStats;
use urf::types::station;

use urf::store::error::StoreError;

use crate::store::schema;
use urf::store::actor::DbActor;

/// Minimum successes before a partner is eligible for selection.
const MIN_SUCCESSES: u32 = 2;
/// Minimum success rate (0.0–1.0) for HADR selection.
const MIN_SUCCESS_RATE: f64 = 0.5;
/// Weight of the new RTT sample in the EWMA calculation (1/10).
const EWMA_ALPHA_NEW: f64 = 0.1;

/// Handle to the SQLite HADR store.
#[derive(Clone)]
pub struct Handle {
    db: DbActor,
}

impl Handle {
    /// Open a HADR store backed by SQLite at `path`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let db = DbActor::open(path, schema::HADR_SCHEMA, "hadr-store")?;
        let store = Self { db };
        store.nullable_selection()?;
        Ok(store)
    }

    /// Rebuild the table of a store that predates the nullable selection.
    /// Such a store held '' for no selection; the new column is nullable
    /// and '' becomes NULL.
    fn nullable_selection(&self) -> Result<(), StoreError> {
        self.db.write(|conn| {
            let not_null: bool = conn
                .prepare_cached(
                    "SELECT 1 FROM pragma_table_info('destination_meta') \
                     WHERE name = 'selected_partner' AND \"notnull\" = 1",
                )
                .and_then(|mut stmt| stmt.exists([]))?;
            if not_null {
                conn.execute_batch(
                    "CREATE TABLE destination_meta_nullable (\
                         dst TEXT PRIMARY KEY, \
                         selected_partner TEXT, \
                         last_auto_select INTEGER NOT NULL DEFAULT 0);\n\
                     INSERT INTO destination_meta_nullable \
                         SELECT dst, NULLIF(selected_partner, ''), last_auto_select \
                         FROM destination_meta;\n\
                     DROP TABLE destination_meta;\n\
                     ALTER TABLE destination_meta_nullable RENAME TO destination_meta;",
                )?;
            }
            Ok::<(), rusqlite::Error>(())
        })
    }
}

impl Handle {
    /// Record a forwarding attempt result.
    pub fn record_fwd(
        &self,
        dst: &str,
        partner: &station::Id,
        outcome: Outcome,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let dst = dst.to_string();
        let partner = partner.to_string();
        let now_ts = now.as_second();
        self.db.write(move |conn| do_record_fwd(conn, &dst, &partner, outcome, now_ts))
    }

    /// Update the hop count for a destination/partner pair.
    pub fn update_hops(
        &self,
        dst: &str,
        partner: &station::Id,
        hops: u8,
    ) -> Result<(), StoreError> {
        let dst = dst.to_string();
        let partner = partner.to_string();
        self.db.write(move |conn| {
            conn.prepare_cached(
                "UPDATE partner_stats SET hops = ?1 WHERE dst = ?2 AND partner_call = ?3",
            )?
            .execute(params![i64::from(hops), dst, partner])
            .map(|_| ())
        })
    }

    /// Discard entries older than `now - stale`.
    pub fn discard_stale(&self, now: Timestamp, stale: SignedDuration) -> Result<(), StoreError> {
        let now_ts = now.as_second();
        let stale_secs = stale.as_secs();
        self.db.write(move |conn| do_discard_stale(conn, now_ts, stale_secs))
    }

    /// Select the best forwarding partner for a destination.
    pub fn select_partner(
        &self,
        dst: &str,
        now: Timestamp,
        reselect: Duration,
    ) -> Result<Option<station::Id>, StoreError> {
        let dst = dst.to_string();
        let now_ts = now.as_second();
        let reselect_secs = i64::try_from(reselect.as_secs()).unwrap_or(i64::MAX);
        self.db.write(move |conn| do_select_partner(conn, &dst, now_ts, reselect_secs))
    }

    /// Return all tracked destination histories.
    pub fn destinations(&self) -> Result<Vec<DestinationHistory>, StoreError> {
        self.db.read(do_destinations)
    }

    #[cfg(test)]
    pub(crate) fn plant_for_tests(
        &self,
        dst: &'static str,
        selected: Option<&'static str>,
        partner: &'static str,
    ) -> Result<(), StoreError> {
        self.db.write(move |conn| {
            conn.prepare_cached(
                "INSERT INTO destination_meta (dst, selected_partner) VALUES (?1, ?2)",
            )?
            .execute(params![dst, selected])?;
            conn.prepare_cached("INSERT INTO partner_stats (dst, partner_call) VALUES (?1, ?2)")?
                .execute(params![dst, partner])?;
            Ok::<(), rusqlite::Error>(())
        })
    }
}

// ---------------------------------------------------------------------------
// SQL helpers
// ---------------------------------------------------------------------------

fn do_record_fwd(
    conn: &Transaction<'_>,
    dst: &str,
    partner: &str,
    outcome: Outcome,
    now: i64,
) -> Result<(), StoreError> {
    let rtt_ms = i64::try_from(outcome.rtt().as_millis()).unwrap_or(i64::MAX);
    let (success, bytes) = match outcome {
        Outcome::Delivered { bytes, .. } => (true, bytes),
        Outcome::Failed { .. } => (false, 0),
    };

    let existing: Option<(i64, u32, u32, u64)> = conn
        .prepare_cached(
            "SELECT avg_rtt_ms, success_count, fail_count, total_bytes \
             FROM partner_stats WHERE dst = ?1 AND partner_call = ?2",
        )?
        .query_row(params![dst, partner], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, column_u64(row.get(3)?)?))
        })
        .optional()?;

    if let Some((old_avg, succ, fail, total)) = existing {
        let new_avg =
            ((old_avg as f64) * (1.0 - EWMA_ALPHA_NEW) + (rtt_ms as f64) * EWMA_ALPHA_NEW) as i64;
        let new_succ = if success { succ + 1 } else { succ };
        let new_fail = if success { fail } else { fail + 1 };
        let new_total = total.saturating_add(bytes);

        conn.prepare_cached(
            "UPDATE partner_stats SET \
             last_rtt_ms = ?1, avg_rtt_ms = ?2, last_attempt = ?3, \
             success_count = ?4, fail_count = ?5, total_bytes = ?6, last_updated = ?3 \
             WHERE dst = ?7 AND partner_call = ?8",
        )?
        .execute(params![
            rtt_ms,
            new_avg,
            now,
            new_succ,
            new_fail,
            param_u64(new_total),
            dst,
            partner
        ])?;
    } else {
        conn.prepare_cached(
            "INSERT INTO partner_stats (dst, partner_call, last_rtt_ms, avg_rtt_ms, \
             last_attempt, success_count, fail_count, total_bytes, hops, last_updated) \
             VALUES (?1, ?2, ?3, ?3, ?4, ?5, ?6, ?7, 0, ?4)",
        )?
        .execute(params![
            dst,
            partner,
            rtt_ms,
            now,
            i64::from(success),
            i64::from(!success),
            param_u64(bytes),
        ])?;
    }

    // Ensure destination_meta row exists.
    conn.prepare_cached(
        "INSERT OR IGNORE INTO destination_meta (dst, selected_partner, last_auto_select) \
         VALUES (?1, NULL, 0)",
    )?
    .execute(params![dst])?;

    Ok(())
}

fn do_discard_stale(conn: &Transaction<'_>, now: i64, stale_secs: i64) -> Result<(), StoreError> {
    let cutoff = now.saturating_sub(stale_secs);
    conn.prepare_cached("DELETE FROM partner_stats WHERE last_updated < ?1")?
        .execute(params![cutoff])?;

    conn.prepare_cached(
        "DELETE FROM destination_meta WHERE dst NOT IN (SELECT DISTINCT dst FROM partner_stats)",
    )?
    .execute([])?;

    Ok(())
}

fn do_select_partner(
    conn: &Transaction<'_>,
    dst: &str,
    now: i64,
    reselect_secs: i64,
) -> Result<Option<station::Id>, StoreError> {
    // An existing selection stands until it is due for reselection.
    let meta: Option<(Option<String>, i64)> = conn
        .prepare_cached(
            "SELECT selected_partner, last_auto_select FROM destination_meta WHERE dst = ?1",
        )?
        .query_row(params![dst], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;

    if let Some((Some(selected), chosen_at)) = meta
        && now - chosen_at < reselect_secs
    {
        return Ok(Some(id_column("destination_meta.selected_partner", &selected)?));
    }

    // Score all partners: score = (avg_rtt + hops * 100) / success_rate (lower is better).
    let mut stmt = conn.prepare_cached(
        "SELECT partner_call, avg_rtt_ms, success_count, fail_count, hops, total_bytes \
             FROM partner_stats WHERE dst = ?1 ORDER BY partner_call",
    )?;

    let partners: Vec<PartnerStats> = stmt
        .query_map(params![dst], |row| {
            let call: String = row.get("partner_call")?;
            Ok(PartnerStats {
                id: id_column("partner_stats.partner_call", &call)?,
                avg_rtt: Duration::from_millis(
                    row.get::<_, i64>("avg_rtt_ms").and_then(column_u64)?,
                ),
                success_count: row.get("success_count")?,
                fail_count: row.get("fail_count")?,
                total_bytes: row.get::<_, i64>("total_bytes").and_then(column_u64)?,
                hops: row.get("hops")?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let best = partners
        .iter()
        .filter_map(|partner| score(partner).map(|score| (partner, score)))
        .min_by(|(a, score_a), (b, score_b)| {
            score_a.total_cmp(score_b).then_with(|| b.total_bytes.cmp(&a.total_bytes))
        });
    let Some((chosen, _)) = best else {
        return Ok(None);
    };
    let id = chosen.id;
    let selected = id.to_string();

    // Store selection.
    conn.prepare_cached(
        "INSERT OR REPLACE INTO destination_meta (dst, selected_partner, last_auto_select) \
         VALUES (?1, ?2, ?3)",
    )?
    .execute(params![dst, selected, now])?;

    Ok(Some(id))
}

/// A partner's cost, where lower is better, or `None` if it has too few
/// successes or too low a success rate to be chosen.
fn score(stats: &PartnerStats) -> Option<f64> {
    if stats.success_count < MIN_SUCCESSES {
        return None;
    }
    let success_rate = stats.success_rate()?;
    (success_rate >= MIN_SUCCESS_RATE)
        .then(|| (stats.avg_rtt.as_millis() as f64 + f64::from(stats.hops) * 100.0) / success_rate)
}

/// Parse a station ID read from `column`.  A value that does not parse is
/// reported as a corrupt row.
fn id_column(column: &str, text: &str) -> rusqlite::Result<station::Id> {
    station::Id::parse(text)
        .map_err(|e| urf::store::error::corrupt(format!("{column} {text:?}: {e}")))
}

fn column_u64(n: i64) -> rusqlite::Result<u64> {
    u64::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, n))
}

fn param_u64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

struct Row {
    dst: String,
    selected_partner: Option<station::Id>,
    partner: Option<PartnerStats>,
}

fn do_destinations(conn: &Reader<'_>) -> Result<Vec<DestinationHistory>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT m.dst, m.selected_partner, p.partner_call, p.avg_rtt_ms, \
             p.success_count, p.fail_count, p.total_bytes, p.hops \
             FROM destination_meta m \
             LEFT JOIN partner_stats p ON m.dst = p.dst \
             ORDER BY m.dst, p.partner_call",
    )?;

    let rows: Vec<Row> = stmt
        .query_map([], |row| {
            let selected: Option<String> = row.get(1)?;
            let partner = match row.get::<_, Option<String>>(2)? {
                None => None,
                Some(call) => Some(PartnerStats {
                    id: id_column("partner_stats.partner_call", &call)?,
                    avg_rtt: Duration::from_millis(column_u64(row.get(3)?)?),
                    success_count: row.get(4)?,
                    fail_count: row.get(5)?,
                    total_bytes: column_u64(row.get(6)?)?,
                    hops: row.get(7)?,
                }),
            };
            Ok(Row {
                dst: row.get(0)?,
                selected_partner: selected
                    .map(|selected| id_column("destination_meta.selected_partner", &selected))
                    .transpose()?,
                partner,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut result: Vec<DestinationHistory> = Vec::new();
    for Row { dst, selected_partner, partner } in rows {
        if result.last().is_none_or(|d| d.dst != dst) {
            result.push(DestinationHistory { dst, partners: Vec::new(), selected_partner });
        }
        if let (Some(partner), Some(last)) = (partner, result.last_mut()) {
            last.partners.push(partner);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod model;

#[cfg(test)]
mod tests {
    use super::*;
    use urf::types::station;

    const RESELECT: Duration = Duration::from_secs(3600);

    fn open_store() -> Handle {
        Handle::open(Path::new(":memory:")).unwrap()
    }

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    fn partner(call: &str) -> station::Id {
        station::Id::parse(call).unwrap()
    }

    fn delivered_once(dst: &str, via: &str, rtt_ms: u64, bytes: u64) -> DestinationHistory {
        DestinationHistory {
            dst: dst.into(),
            partners: vec![PartnerStats {
                id: partner(via),
                avg_rtt: Duration::from_millis(rtt_ms),
                success_count: 1,
                fail_count: 0,
                total_bytes: bytes,
                hops: 0,
            }],
            selected_partner: None,
        }
    }

    // ── basic operations ─────────────────────────────────────

    #[test]
    fn a_destination_row_that_will_not_read_is_an_error_not_a_gap() {
        for (selected, partner) in [(None, "not a call"), (Some("not a call"), "W1AW")] {
            let store = open_store();
            store.plant_for_tests("N7LEM", selected, partner).unwrap();
            assert!(
                matches!(store.destinations(), Err(StoreError::Database(_))),
                "{selected:?} {partner:?}"
            );
        }
    }

    #[test]
    fn a_store_that_wrote_empty_selections_opens_with_none_selected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hadr.db");
        let old = rusqlite::Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE destination_meta (dst TEXT PRIMARY KEY, \
             selected_partner TEXT NOT NULL DEFAULT '', \
             last_auto_select INTEGER NOT NULL DEFAULT 0);\
             INSERT INTO destination_meta VALUES ('N7LEM', '', 0), ('VK2DOT', 'W1AW', 5);",
        )
        .unwrap();
        drop(old);
        let store = Handle::open(&path).unwrap();
        let selected: Vec<_> = store
            .destinations()
            .unwrap()
            .into_iter()
            .map(|d| (d.dst, d.selected_partner))
            .collect();
        assert_eq!(selected, [("N7LEM".into(), None), ("VK2DOT".into(), Some(partner("W1AW")))]);
        let nullable: bool = rusqlite::Connection::open(&path)
            .unwrap()
            .query_row(
                "SELECT \"notnull\" = 0 FROM pragma_table_info('destination_meta') \
                 WHERE name = 'selected_partner'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(nullable, "no selection is NULL, not ''");
    }

    #[test]
    fn empty_store() {
        let store = open_store();
        assert_eq!(store.destinations().unwrap(), vec![]);
        assert!(store.select_partner("N7LEM", ts(1000), RESELECT).unwrap().is_none());
    }

    #[test]
    fn record_fwd_creates_entry() {
        let store = open_store();
        store
            .record_fwd(
                "N7LEM",
                &partner("W1AW"),
                Outcome::Delivered { rtt: Duration::from_millis(500), bytes: 1024 },
                ts(1000),
            )
            .unwrap();
        assert_eq!(store.destinations().unwrap(), vec![delivered_once("N7LEM", "W1AW", 500, 1024)]);
    }

    #[test]
    fn multiple_destinations() {
        let store = open_store();
        store
            .record_fwd(
                "N7LEM",
                &partner("W1AW"),
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                ts(1000),
            )
            .unwrap();
        store
            .record_fwd(
                "VK2DOT",
                &partner("W1AW"),
                Outcome::Delivered { rtt: Duration::from_millis(200), bytes: 200 },
                ts(1001),
            )
            .unwrap();
        assert_eq!(
            store.destinations().unwrap(),
            vec![
                delivered_once("N7LEM", "W1AW", 100, 100),
                delivered_once("VK2DOT", "W1AW", 200, 200),
            ]
        );
    }

    // ── EWMA calculation ─────────────────────────────────────

    #[test]
    fn ewma_smoothing() {
        let store = open_store();
        let p = partner("W1AW");

        // First sample: avg_rtt = 1000 ms (initial value, no smoothing).
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(1000), bytes: 100 },
                ts(1000),
            )
            .unwrap();

        // Second sample: 500 ms.
        // EWMA: 1000 * 0.9 + 500 * 0.1 = 900 + 50 = 950.
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(500), bytes: 100 },
                ts(1001),
            )
            .unwrap();

        let dests = store.destinations().unwrap();
        assert_eq!(dests.len(), 1);
        assert_eq!(dests[0].partners.len(), 1);
        assert_eq!(dests[0].partners[0].avg_rtt.as_millis(), 950);
    }

    #[test]
    fn ewma_multiple_samples() {
        let store = open_store();
        let p = partner("W1AW");

        // Initial: 1000 ms.
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(1000), bytes: 100 },
                ts(100),
            )
            .unwrap();

        // After 500: 1000 * 0.9 + 500 * 0.1 = 950.
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(500), bytes: 100 },
                ts(101),
            )
            .unwrap();

        // After 200: 950 * 0.9 + 200 * 0.1 = 855 + 20 = 875.
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(200), bytes: 100 },
                ts(102),
            )
            .unwrap();

        let dests = store.destinations().unwrap();
        assert_eq!(dests[0].partners[0].avg_rtt.as_millis(), 875);
    }

    // ── success / failure tracking ───────────────────────────

    #[test]
    fn success_and_failure_counts() {
        let store = open_store();
        let p = partner("W1AW");
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                ts(100),
            )
            .unwrap();
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                ts(101),
            )
            .unwrap();
        store
            .record_fwd("N7LEM", &p, Outcome::Failed { rtt: Duration::from_millis(100) }, ts(102))
            .unwrap();

        let dests = store.destinations().unwrap();
        assert_eq!(dests[0].partners[0].success_count, 2);
        assert_eq!(dests[0].partners[0].fail_count, 1);
    }

    #[test]
    fn total_bytes_accumulated() {
        let store = open_store();
        let p = partner("W1AW");
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 500 },
                ts(100),
            )
            .unwrap();
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 300 },
                ts(101),
            )
            .unwrap();

        let dests = store.destinations().unwrap();
        assert_eq!(dests[0].partners[0].total_bytes, 800);
    }

    // ── partner selection ────────────────────────────────────

    #[test]
    fn select_partner_needs_min_successes() {
        let store = open_store();
        let p = partner("W1AW");

        // Only 1 success — below MIN_SUCCESSES (2).
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                ts(100),
            )
            .unwrap();

        assert!(store.select_partner("N7LEM", ts(200), RESELECT).unwrap().is_none());
    }

    #[test]
    fn partners_that_tie_are_chosen_between_by_callsign() {
        let store = open_store();
        for call in ["W1AW", "KZ2X"] {
            for at in [100, 101] {
                let delivered = Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 };
                store.record_fwd("N7LEM", &partner(call), delivered, ts(at)).unwrap();
            }
        }
        assert_eq!(
            store.select_partner("N7LEM", ts(200), RESELECT).unwrap(),
            Some(partner("KZ2X"))
        );
    }

    #[test]
    fn select_partner_with_sufficient_successes() {
        let store = open_store();
        let p = partner("W1AW");

        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                ts(100),
            )
            .unwrap();
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                ts(101),
            )
            .unwrap();

        let selected = store.select_partner("N7LEM", ts(200), RESELECT).unwrap();
        assert_eq!(selected, Some(partner("W1AW")));
    }

    #[test]
    fn select_partner_best_score() {
        let store = open_store();
        let fast = partner("FAST");
        let slow = partner("SLOW");

        // Fast partner: 100 ms RTT.
        for i in 0..3 {
            store
                .record_fwd(
                    "N7LEM",
                    &fast,
                    Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                    ts(100 + i),
                )
                .unwrap();
        }

        // Slow partner: 1000 ms RTT.
        for i in 0..3 {
            store
                .record_fwd(
                    "N7LEM",
                    &slow,
                    Outcome::Delivered { rtt: Duration::from_millis(1000), bytes: 100 },
                    ts(200 + i),
                )
                .unwrap();
        }

        let selected = store.select_partner("N7LEM", ts(300), RESELECT).unwrap();
        assert_eq!(selected, Some(partner("FAST")));
    }

    #[test]
    fn select_partner_low_success_rate_rejected() {
        let store = open_store();
        let p = partner("FLAKY");

        // 2 successes, 3 failures = 40% success rate < MIN_SUCCESS_RATE (50%).
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                ts(100),
            )
            .unwrap();
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                ts(101),
            )
            .unwrap();
        store
            .record_fwd("N7LEM", &p, Outcome::Failed { rtt: Duration::from_millis(100) }, ts(102))
            .unwrap();
        store
            .record_fwd("N7LEM", &p, Outcome::Failed { rtt: Duration::from_millis(100) }, ts(103))
            .unwrap();
        store
            .record_fwd("N7LEM", &p, Outcome::Failed { rtt: Duration::from_millis(100) }, ts(104))
            .unwrap();

        assert!(store.select_partner("N7LEM", ts(200), RESELECT).unwrap().is_none());
    }

    #[test]
    fn select_partner_cached() {
        let store = open_store();
        let p = partner("W1AW");
        for i in 0..3 {
            store
                .record_fwd(
                    "N7LEM",
                    &p,
                    Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                    ts(100 + i),
                )
                .unwrap();
        }

        // First call selects and caches.
        let sel1 = store.select_partner("N7LEM", ts(200), RESELECT).unwrap();
        // Second call returns cached.
        let sel2 = store.select_partner("N7LEM", ts(201), RESELECT).unwrap();
        assert_eq!(sel1, sel2);
    }

    #[test]
    fn a_choice_stands_for_the_reselect_interval_and_is_then_made_again() {
        let store = open_store();
        let (w1aw, k1abc) = (partner("W1AW"), partner("K1ABC"));
        let delivered = Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 };
        for i in 0..3 {
            store.record_fwd("N7LEM", &w1aw, delivered, ts(100 + i)).unwrap();
        }
        assert_eq!(store.select_partner("N7LEM", ts(200), RESELECT).unwrap(), Some(w1aw));

        for i in 0..3 {
            store
                .record_fwd("N7LEM", &w1aw, Outcome::Failed { rtt: Duration::ZERO }, ts(300 + i))
                .unwrap();
            store.record_fwd("N7LEM", &k1abc, delivered, ts(300 + i)).unwrap();
        }
        assert_eq!(
            store.select_partner("N7LEM", ts(400), RESELECT).unwrap(),
            Some(w1aw),
            "the choice stands while it is fresh"
        );
        assert_eq!(
            store.select_partner("N7LEM", ts(200 + 3600), RESELECT).unwrap(),
            Some(k1abc),
            "and is made again from what the sessions taught"
        );
    }

    // ── update_hops ──────────────────────────────────────────

    #[test]
    fn update_hops() {
        let store = open_store();
        let p = partner("W1AW");
        store
            .record_fwd(
                "N7LEM",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                ts(100),
            )
            .unwrap();

        store.update_hops("N7LEM", &p, 3).unwrap();

        let dests = store.destinations().unwrap();
        assert_eq!(dests[0].partners[0].hops, 3);
    }

    #[test]
    fn hops_affect_scoring() {
        let store = open_store();
        let near = partner("NEAR");
        let far = partner("FAR");

        // Same RTT (100 ms), but different hop counts.
        for i in 0..3 {
            store
                .record_fwd(
                    "N7LEM",
                    &near,
                    Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                    ts(100 + i),
                )
                .unwrap();
            store
                .record_fwd(
                    "N7LEM",
                    &far,
                    Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                    ts(200 + i),
                )
                .unwrap();
        }

        // score = (avg_rtt + hops * 100) / success_rate
        // near: hops=1, score = (100 + 100) / 1.0 = 200
        // far:  hops=5, score = (100 + 500) / 1.0 = 600
        store.update_hops("N7LEM", &near, 1).unwrap();
        store.update_hops("N7LEM", &far, 5).unwrap();

        let sel = store.select_partner("N7LEM", ts(400), RESELECT).unwrap();
        assert_eq!(sel, Some(partner("NEAR")));
    }

    // ── discard_stale ────────────────────────────────────────

    #[test]
    fn discard_stale_removes_old_entries() {
        let store = open_store();
        let p = partner("W1AW");

        // Old entry.
        store
            .record_fwd(
                "OLD",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                ts(1_000),
            )
            .unwrap();
        // Fresh entry.
        store
            .record_fwd(
                "FRESH",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                ts(100_000),
            )
            .unwrap();

        store.discard_stale(ts(100_000), SignedDuration::from_secs(10_000)).unwrap();

        assert_eq!(store.destinations().unwrap(), vec![delivered_once("FRESH", "W1AW", 100, 100)]);
    }

    #[test]
    fn discard_stale_cleans_up_orphaned_meta() {
        let store = open_store();
        let p = partner("W1AW");
        store
            .record_fwd(
                "GONE",
                &p,
                Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                ts(1_000),
            )
            .unwrap();

        // Discard everything older than now (200_000).
        store.discard_stale(ts(200_000), SignedDuration::from_secs(1_000)).unwrap();

        // No destinations remain.
        assert_eq!(store.destinations().unwrap(), vec![]);
    }

    // ── destinations ─────────────────────────────────────────

    #[test]
    fn destinations_groups_by_dst() {
        let store = open_store();
        let p1 = partner("W1AW");
        let p2 = partner("VK2DOT");

        for i in 0..2 {
            store
                .record_fwd(
                    "N7LEM",
                    &p1,
                    Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                    ts(100 + i),
                )
                .unwrap();
            store
                .record_fwd(
                    "N7LEM",
                    &p2,
                    Outcome::Delivered { rtt: Duration::from_millis(200), bytes: 200 },
                    ts(200 + i),
                )
                .unwrap();
        }

        let dests = store.destinations().unwrap();
        assert_eq!(dests.len(), 1);
        assert_eq!(dests[0].dst, "N7LEM");
        assert_eq!(dests[0].partners.len(), 2);
    }

    #[test]
    fn destinations_includes_selected_partner() {
        let store = open_store();
        let p = partner("W1AW");
        for i in 0..3 {
            store
                .record_fwd(
                    "N7LEM",
                    &p,
                    Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 100 },
                    ts(100 + i),
                )
                .unwrap();
        }

        store.select_partner("N7LEM", ts(200), RESELECT).unwrap();

        let dests = store.destinations().unwrap();
        assert_eq!(dests[0].selected_partner, Some(partner("W1AW")));
    }

    #[test]
    fn a_partner_scores_only_after_enough_successes_at_a_fair_rate() {
        let stats = |success_count, fail_count, avg_rtt_ms, hops| PartnerStats {
            id: station::Id::parse("N7LEM").unwrap(),
            avg_rtt: Duration::from_millis(avg_rtt_ms),
            success_count,
            fail_count,
            total_bytes: 0,
            hops,
        };
        assert_eq!(score(&stats(1, 0, 100, 0)), None, "one success is not a record");
        assert_eq!(score(&stats(2, 3, 100, 0)), None, "two of five is below the fair rate");
        assert_eq!(score(&stats(2, 2, 100, 1)), Some(400.0), "(100 + 1 * 100) / 0.5");
        assert_eq!(score(&stats(4, 0, 50, 0)), Some(50.0));
    }
}
