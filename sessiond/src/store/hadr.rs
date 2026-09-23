// SPDX-License-Identifier: MIT

//! SQLite-backed HADR store.
//!
//! Uses [`DbActor`] to dispatch SQL operations on a
//! dedicated thread.  The `do_*` helper functions contain the actual SQL logic.
//!
//! HADR (History-Assisted Dynamic Routing) tracks forwarding performance per
//! destination/partner pair and uses EWMA-smoothed RTT, success rate, and hop
//! count to auto-select the best forwarding partner.

use crate::store::{column_u64, column_usize, param_u64};
use std::path::Path;
use std::time::Duration;

use crate::types::fwd_history::{DestinationHistory, Outcome, PartnerStats};
use crate::types::station;
use jiff::{SignedDuration, Timestamp};
use log::error;
use rusqlite::{Connection, OptionalExtension, params};

use crate::store::error::StoreError;

use crate::store::actor::DbActor;
use crate::store::schema;

/// Minimum successes before a partner is eligible for selection.
const MIN_SUCCESSES: u32 = 2;
/// Minimum success rate (0.0–1.0) for HADR selection.
const MIN_SUCCESS_RATE: f64 = 0.5;
/// Weight of the new RTT sample in the EWMA calculation (1/10).
const EWMA_ALPHA_NEW: f64 = 0.1;

/// Default staleness threshold for discarding old HADR entries.
pub(crate) const STALE_AFTER: SignedDuration = SignedDuration::from_hours(30 * 24);

/// Handle to the SQLite HADR store.
#[derive(Clone)]
pub struct Handle {
    db: DbActor,
}

impl Handle {
    /// Open a HADR store backed by SQLite at `path`.
    pub(crate) fn open(path: &Path) -> Result<Self, StoreError> {
        let db = DbActor::open(path, schema::HADR_SCHEMA, "hadr-store")?;
        Ok(Self { db })
    }
}

impl Handle {
    /// Record a forwarding attempt result.
    pub(crate) fn record_fwd(
        &self,
        dst: &str,
        partner: &station::Id,
        outcome: Outcome,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let dst = dst.to_string();
        let partner = partner.to_string();
        let now_ts = now.as_second();
        self.db.call(move |conn| do_record_fwd(conn, &dst, &partner, outcome, now_ts))
    }

    /// Update the hop count for a destination/partner pair.
    pub(crate) fn update_hops(
        &self,
        dst: &str,
        partner: &station::Id,
        hops: u8,
    ) -> Result<(), StoreError> {
        let dst = dst.to_string();
        let partner = partner.to_string();
        self.db.call(move |conn| {
            conn.execute(
                "UPDATE partner_stats SET hops = ?1 WHERE dst = ?2 AND partner_call = ?3",
                params![i64::from(hops), dst, partner],
            )
            .map(|_| ())
        })
    }

    /// Force partner reselection on the next `select_partner` call.
    pub fn invalidate(&self, dst: &str) -> Result<(), StoreError> {
        let dst = dst.to_string();
        self.db.call(move |conn| {
            conn.execute(
                "UPDATE destination_meta SET selected_partner = '' WHERE dst = ?1",
                params![dst],
            )
            .map(|_| ())
        })
    }

    /// Discard entries older than `now - stale`.
    pub(crate) fn discard_stale(
        &self,
        now: Timestamp,
        stale: SignedDuration,
    ) -> Result<(), StoreError> {
        let now_ts = now.as_second();
        let stale_secs = stale.as_secs();
        self.db.call(move |conn| do_discard_stale(conn, now_ts, stale_secs))
    }

    /// Select the best forwarding partner for a destination.
    pub(crate) fn select_partner(
        &self,
        dst: &str,
        now: Timestamp,
        reselect: Duration,
    ) -> Result<Option<station::Id>, StoreError> {
        let dst = dst.to_string();
        let now_ts = now.as_second();
        let reselect_secs = i64::try_from(reselect.as_secs()).unwrap_or(i64::MAX);
        self.db.call(move |conn| do_select_partner(conn, &dst, now_ts, reselect_secs))
    }

    /// Return the number of tracked destinations.
    pub fn destination_count(&self) -> Result<usize, StoreError> {
        self.db.call(|conn| {
            conn.query_row("SELECT COUNT(DISTINCT dst) FROM partner_stats", [], |row| {
                row.get::<_, i64>(0).and_then(column_usize)
            })
        })
    }

    /// Return all tracked destination histories.
    pub(crate) fn destinations(&self) -> Result<Vec<DestinationHistory>, StoreError> {
        self.db.call(do_destinations)
    }
}

// ---------------------------------------------------------------------------
// SQL helpers
// ---------------------------------------------------------------------------

fn do_record_fwd(
    conn: &Connection,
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
        .query_row(
            "SELECT avg_rtt_ms, success_count, fail_count, total_bytes \
             FROM partner_stats WHERE dst = ?1 AND partner_call = ?2",
            params![dst, partner],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, column_u64(row.get(3)?)?)),
        )
        .optional()?;

    if let Some((old_avg, succ, fail, total)) = existing {
        let new_avg =
            ((old_avg as f64) * (1.0 - EWMA_ALPHA_NEW) + (rtt_ms as f64) * EWMA_ALPHA_NEW) as i64;
        let new_succ = if success { succ + 1 } else { succ };
        let new_fail = if success { fail } else { fail + 1 };
        let new_total = total + bytes;

        conn.execute(
            "UPDATE partner_stats SET \
             last_rtt_ms = ?1, avg_rtt_ms = ?2, last_attempt = ?3, \
             success_count = ?4, fail_count = ?5, total_bytes = ?6, last_updated = ?3 \
             WHERE dst = ?7 AND partner_call = ?8",
            params![rtt_ms, new_avg, now, new_succ, new_fail, param_u64(new_total), dst, partner],
        )?;
    } else {
        conn.execute(
            "INSERT INTO partner_stats (dst, partner_call, last_rtt_ms, avg_rtt_ms, \
             last_attempt, success_count, fail_count, total_bytes, hops, last_updated) \
             VALUES (?1, ?2, ?3, ?3, ?4, ?5, ?6, ?7, 0, ?4)",
            params![
                dst,
                partner,
                rtt_ms,
                now,
                if success { 1_i64 } else { 0 },
                if success { 0_i64 } else { 1 },
                param_u64(bytes),
            ],
        )?;
    }

    // Ensure destination_meta row exists.
    conn.execute(
        "INSERT OR IGNORE INTO destination_meta (dst, selected_partner, last_auto_select) \
         VALUES (?1, '', 0)",
        params![dst],
    )?;

    Ok(())
}

fn do_discard_stale(conn: &Connection, now: i64, stale_secs: i64) -> Result<(), StoreError> {
    let cutoff = now - stale_secs;
    conn.execute("DELETE FROM partner_stats WHERE last_updated < ?1", params![cutoff])?;

    conn.execute(
        "DELETE FROM destination_meta WHERE dst NOT IN (SELECT DISTINCT dst FROM partner_stats)",
        [],
    )?;

    Ok(())
}

fn do_select_partner(
    conn: &Connection,
    dst: &str,
    now: i64,
    reselect_secs: i64,
) -> Result<Option<station::Id>, StoreError> {
    // A choice already made stands until it is due to be made again.
    let meta: Option<(String, i64)> = conn
        .query_row(
            "SELECT selected_partner, last_auto_select FROM destination_meta WHERE dst = ?1",
            params![dst],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;

    if let Some((selected, chosen_at)) = meta
        && now - chosen_at < reselect_secs
        && let Ok(id) = station::Id::parse(&selected)
    {
        return Ok(Some(id));
    }

    // Score all partners: score = (avg_rtt + hops * 100) / success_rate (lower is better).
    let mut stmt = conn.prepare(
        "SELECT partner_call, avg_rtt_ms, success_count, fail_count, hops, total_bytes \
             FROM partner_stats WHERE dst = ?1",
    )?;

    let partners: Vec<Candidate> = stmt
        .query_map(params![dst], |row| {
            Ok(Candidate {
                call: row.get("partner_call")?,
                avg_rtt_ms: row.get("avg_rtt_ms")?,
                successes: row.get("success_count")?,
                failures: row.get("fail_count")?,
                hops: row.get("hops")?,
                total_bytes: row.get("total_bytes")?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let best = partners
        .iter()
        .filter_map(|partner| partner.score().map(|score| (partner, score)))
        .min_by(|(a, score_a), (b, score_b)| {
            score_a.total_cmp(score_b).then_with(|| b.total_bytes.cmp(&a.total_bytes))
        });
    let Some((chosen, _)) = best else {
        return Ok(None);
    };
    let selected = chosen.call.as_str();
    let id = station::Id::parse(selected).map_err(|e| {
        StoreError::Database(crate::store::error::corrupt(format!(
            "partner_stats.partner_call {selected:?}: {e}"
        )))
    })?;

    // Store selection.
    conn.execute(
        "INSERT OR REPLACE INTO destination_meta (dst, selected_partner, last_auto_select) \
         VALUES (?1, ?2, ?3)",
        params![dst, selected, now],
    )?;

    Ok(Some(id))
}

struct Candidate {
    call: String,
    avg_rtt_ms: i64,
    successes: u32,
    failures: u32,
    hops: i64,
    total_bytes: i64,
}

impl Candidate {
    fn score(&self) -> Option<f64> {
        if self.successes < MIN_SUCCESSES {
            return None;
        }
        let success_rate = f64::from(self.successes) / f64::from(self.successes + self.failures);
        (success_rate >= MIN_SUCCESS_RATE)
            .then(|| (self.avg_rtt_ms as f64 + self.hops as f64 * 100.0) / success_rate)
    }
}

struct Row {
    dst: String,
    selected_partner: String,
    last_auto_select: i64,
    partner_call: Option<String>,
    last_rtt: Option<u64>,
    avg_rtt: Option<u64>,
    last_attempt: Option<i64>,
    succ: Option<u32>,
    fail: Option<u32>,
    bytes: Option<u64>,
    hops: Option<u8>,
    updated: Option<i64>,
}
fn do_destinations(conn: &Connection) -> Result<Vec<DestinationHistory>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT m.dst, m.selected_partner, m.last_auto_select, \
             p.partner_call, p.last_rtt_ms, p.avg_rtt_ms, p.last_attempt, \
             p.success_count, p.fail_count, p.total_bytes, p.hops, p.last_updated \
             FROM destination_meta m \
             LEFT JOIN partner_stats p ON m.dst = p.dst \
             ORDER BY m.dst, p.partner_call",
    )?;

    let rows: Vec<Row> = stmt
        .query_map([], |row| {
            Ok(Row {
                dst: row.get(0)?,
                selected_partner: row.get(1)?,
                last_auto_select: row.get(2)?,
                partner_call: row.get(3)?,
                last_rtt: row.get::<_, Option<i64>>(4)?.map(column_u64).transpose()?,
                avg_rtt: row.get::<_, Option<i64>>(5)?.map(column_u64).transpose()?,
                last_attempt: row.get(6)?,
                succ: row.get(7)?,
                fail: row.get(8)?,
                bytes: row.get::<_, Option<i64>>(9)?.map(column_u64).transpose()?,
                hops: row.get(10)?,
                updated: row.get(11)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut result: Vec<DestinationHistory> = Vec::new();
    for Row {
        dst,
        selected_partner,
        last_auto_select,
        partner_call,
        last_rtt,
        avg_rtt,
        last_attempt,
        succ,
        fail,
        bytes,
        hops,
        updated,
    } in rows
    {
        // Start a new destination group when the dst changes.
        if result.last().is_none_or(|d| d.dst != dst) {
            let sp = if selected_partner.is_empty() {
                None
            } else {
                match station::Id::parse(&selected_partner) {
                    Ok(id) => Some(id),
                    Err(e) => {
                        error!("HADR invalid selected_partner {selected_partner:?}: {e}");
                        None
                    }
                }
            };
            result.push(DestinationHistory {
                dst,
                partners: Vec::new(),
                selected_partner: sp,
                last_auto_select: Timestamp::from_second(last_auto_select)
                    .unwrap_or(Timestamp::UNIX_EPOCH),
            });
        }
        // LEFT JOIN produces a NULL partner_call when a destination has no
        // partners — skip those rows.
        if let Some(call) = partner_call {
            match station::Id::parse(&call) {
                Ok(id) => {
                    result.last_mut().unwrap().partners.push(PartnerStats {
                        id,
                        last_rtt: Duration::from_millis(last_rtt.unwrap_or(0)),
                        avg_rtt: Duration::from_millis(avg_rtt.unwrap_or(0)),
                        last_attempt: Timestamp::from_second(last_attempt.unwrap_or(0))
                            .unwrap_or(Timestamp::UNIX_EPOCH),
                        success_count: succ.unwrap_or(0),
                        fail_count: fail.unwrap_or(0),
                        total_bytes: bytes.unwrap_or(0),
                        hops: hops.unwrap_or(0),
                        last_updated: Timestamp::from_second(updated.unwrap_or(0))
                            .unwrap_or(Timestamp::UNIX_EPOCH),
                    });
                }
                Err(e) => {
                    error!("HADR invalid partner_call {call:?}: {e}");
                }
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::station;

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

    // ── basic operations ─────────────────────────────────────

    #[test]
    fn empty_store() {
        let store = open_store();
        assert_eq!(store.destination_count().unwrap(), 0);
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
        assert_eq!(store.destination_count().unwrap(), 1);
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
        assert_eq!(store.destination_count().unwrap(), 2);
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
        assert_eq!(dests[0].partners[0].last_rtt.as_millis(), 500);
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
        assert_eq!(store.select_partner("N7LEM", ts(200), RESELECT).unwrap(), Some(w1aw.clone()));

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

    // ── invalidate ───────────────────────────────────────────

    #[test]
    fn invalidate_forces_reselection() {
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
        store.invalidate("N7LEM").unwrap();

        // After invalidate, selection should re-run (still picks W1AW since it's the only partner).
        let sel = store.select_partner("N7LEM", ts(300), RESELECT).unwrap();
        assert_eq!(sel, Some(partner("W1AW")));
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

        assert_eq!(store.destination_count().unwrap(), 1);
        let dests = store.destinations().unwrap();
        assert_eq!(dests[0].dst, "FRESH");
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
        assert_eq!(store.destination_count().unwrap(), 0);
        let dests = store.destinations().unwrap();
        assert!(dests.is_empty());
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
}

#[test]
fn a_partner_scores_only_after_enough_successes_at_a_fair_rate() {
    let candidate = |successes, failures, avg_rtt_ms, hops| Candidate {
        call: "N7LEM".into(),
        avg_rtt_ms,
        successes,
        failures,
        hops,
        total_bytes: 0,
    };
    assert_eq!(candidate(1, 0, 100, 0).score(), None, "one success is not a record");
    assert_eq!(candidate(2, 3, 100, 0).score(), None, "two of five is below the fair rate");
    assert_eq!(candidate(2, 2, 100, 1).score(), Some(400.0), "(100 + 1 * 100) / 0.5");
    assert_eq!(candidate(4, 0, 50, 0).score(), Some(50.0));
}
