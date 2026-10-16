// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::time::Duration;

use crate::types::station;
use jiff::{SignedDuration, Timestamp};
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

use super::{EWMA_ALPHA_NEW, Handle, MIN_SUCCESS_RATE, MIN_SUCCESSES};
use crate::types::fwd_history::{DestinationHistory, Outcome, PartnerStats};

const DSTS: [&str; 4] = ["N7LEM", "VK2DOT", "WW", "AU"];
const PARTNERS: [&str; 4] = ["W1AW", "N0ARY", "VK2DOT-1", "G8BPQ"];

#[derive(Debug, Clone)]
enum Op {
    Record { dst: usize, partner: usize, outcome: Outcome, now: i64 },
    UpdateHops { dst: usize, partner: usize, hops: u8 },
    DiscardStale { now: i64, stale: i64 },
    Select { dst: usize, now: i64, reselect: u64 },
    Reopen,
}

fn now() -> impl Strategy<Value = i64> {
    1_600_000_000i64..1_600_200_000
}

fn outcome() -> impl Strategy<Value = Outcome> {
    let rtt = (0u64..20_000_000).prop_map(Duration::from_micros);
    prop_oneof![
        3 => (rtt.clone(), 0u64..1 << 40).prop_map(|(rtt, bytes)| Outcome::Delivered { rtt, bytes }),
        1 => rtt.prop_map(|rtt| Outcome::Failed { rtt }),
    ]
}

fn op() -> impl Strategy<Value = Op> {
    let dst = 0..DSTS.len();
    let partner = 0..PARTNERS.len();
    prop_oneof![
        8 => (dst.clone(), partner.clone(), outcome(), now())
            .prop_map(|(dst, partner, outcome, now)| Op::Record { dst, partner, outcome, now }),
        2 => (dst.clone(), partner, any::<u8>())
            .prop_map(|(dst, partner, hops)| Op::UpdateHops { dst, partner, hops }),
        1 => (now(), prop_oneof![Just(0i64), 0i64..200_000, Just(30 * 24 * 3600)])
            .prop_map(|(now, stale)| Op::DiscardStale { now, stale }),
        4 => (dst, now(), prop_oneof![Just(0u64), Just(100), Just(3600), 0u64..200_000])
            .prop_map(|(dst, now, reselect)| Op::Select { dst, now, reselect }),
        1 => Just(Op::Reopen),
    ]
}

#[derive(Debug, Clone)]
struct Stats {
    avg_rtt_ms: i64,
    success_count: u32,
    fail_count: u32,
    total_bytes: u64,
    hops: u8,
    last_updated: i64,
}

#[derive(Debug, Default)]
struct Model {
    partners: BTreeMap<(String, String), Stats>,
    selections: BTreeMap<String, (Option<String>, i64)>,
}

fn id(partner: &str) -> station::Id {
    station::Id::parse(partner).unwrap()
}

fn stats_of(partner: &str, s: &Stats) -> PartnerStats {
    PartnerStats {
        id: id(partner),
        avg_rtt: Duration::from_millis(u64::try_from(s.avg_rtt_ms).unwrap()),
        success_count: s.success_count,
        fail_count: s.fail_count,
        total_bytes: s.total_bytes,
        hops: s.hops,
    }
}

impl Model {
    fn record(&mut self, dst: &str, partner: &str, outcome: Outcome, now: i64) {
        let rtt_ms = i64::try_from(outcome.rtt().as_millis()).unwrap();
        let (success, bytes) = match outcome {
            Outcome::Delivered { bytes, .. } => (true, bytes),
            Outcome::Failed { .. } => (false, 0),
        };
        self.partners
            .entry((dst.to_owned(), partner.to_owned()))
            .and_modify(|s| {
                s.avg_rtt_ms = ((s.avg_rtt_ms as f64) * (1.0 - EWMA_ALPHA_NEW)
                    + (rtt_ms as f64) * EWMA_ALPHA_NEW) as i64;
                s.success_count += u32::from(success);
                s.fail_count += u32::from(!success);
                s.total_bytes += bytes;
                s.last_updated = now;
            })
            .or_insert(Stats {
                avg_rtt_ms: rtt_ms,
                success_count: u32::from(success),
                fail_count: u32::from(!success),
                total_bytes: bytes,
                hops: 0,
                last_updated: now,
            });
        self.selections.entry(dst.to_owned()).or_insert((None, 0));
    }

    fn update_hops(&mut self, dst: &str, partner: &str, hops: u8) {
        if let Some(s) = self.partners.get_mut(&(dst.to_owned(), partner.to_owned())) {
            s.hops = hops;
        }
    }

    fn discard_stale(&mut self, now: i64, stale: i64) {
        let cutoff = now - stale;
        self.partners.retain(|_, s| s.last_updated >= cutoff);
        let partners = &self.partners;
        self.selections.retain(|dst, _| partners.keys().any(|(d, _)| d == dst));
    }

    fn select(&mut self, dst: &str, now: i64, reselect: u64) -> Option<station::Id> {
        let reselect = i64::try_from(reselect).unwrap();
        if let Some((Some(selected), chosen_at)) = self.selections.get(dst)
            && now - chosen_at < reselect
        {
            return Some(id(selected));
        }
        let mut best: Option<(&str, f64, u64)> = None;
        for ((d, partner), s) in &self.partners {
            if d != dst || s.success_count < MIN_SUCCESSES {
                continue;
            }
            let rate = f64::from(s.success_count) / f64::from(s.success_count + s.fail_count);
            if rate < MIN_SUCCESS_RATE {
                continue;
            }
            let score = (s.avg_rtt_ms as f64 + f64::from(s.hops) * 100.0) / rate;
            let better = best.is_none_or(|(_, best_score, best_bytes)| {
                score < best_score || (score == best_score && s.total_bytes > best_bytes)
            });
            if better {
                best = Some((partner, score, s.total_bytes));
            }
        }
        let (chosen, _, _) = best?;
        let chosen = chosen.to_owned();
        self.selections.insert(dst.to_owned(), (Some(chosen.clone()), now));
        Some(id(&chosen))
    }

    fn destinations(&self) -> Vec<DestinationHistory> {
        self.selections
            .iter()
            .map(|(dst, (selected, _))| DestinationHistory {
                dst: dst.clone(),
                partners: self
                    .partners
                    .iter()
                    .filter(|((d, _), _)| d == dst)
                    .map(|((_, partner), s)| stats_of(partner, s))
                    .collect(),
                selected_partner: selected.as_deref().map(id),
            })
            .collect()
    }
}

fn at(secs: i64) -> Timestamp {
    Timestamp::from_second(secs).unwrap()
}

fn apply(
    op: &Op,
    model: &mut Model,
    store: &mut Handle,
    path: &std::path::Path,
) -> Result<(), TestCaseError> {
    match op {
        Op::Record { dst, partner, outcome, now } => {
            model.record(DSTS[*dst], PARTNERS[*partner], *outcome, *now);
            store.record_fwd(DSTS[*dst], &id(PARTNERS[*partner]), *outcome, at(*now)).unwrap();
        }
        Op::UpdateHops { dst, partner, hops } => {
            model.update_hops(DSTS[*dst], PARTNERS[*partner], *hops);
            store.update_hops(DSTS[*dst], &id(PARTNERS[*partner]), *hops).unwrap();
        }
        Op::DiscardStale { now, stale } => {
            model.discard_stale(*now, *stale);
            store.discard_stale(at(*now), SignedDuration::from_secs(*stale)).unwrap();
        }
        Op::Select { dst, now, reselect } => {
            let want = model.select(DSTS[*dst], *now, *reselect);
            let got =
                store.select_partner(DSTS[*dst], at(*now), Duration::from_secs(*reselect)).unwrap();
            prop_assert_eq!(got, want);
        }
        Op::Reopen => *store = Handle::open(path).unwrap(),
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn every_read_of_the_hadr_store_agrees_with_a_model_across_reopening(
        ops in proptest::collection::vec(op(), 1..=50)
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hadr.db");
        let mut store = Handle::open(&path).unwrap();
        let mut model = Model::default();
        for op in &ops {
            apply(op, &mut model, &mut store, &path)?;
            prop_assert_eq!(store.destinations().unwrap(), model.destinations());
        }
    }
}
