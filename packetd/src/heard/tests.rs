// SPDX-License-Identifier: ISC

use urf::types::station::testing::id;
use urf::wire::link::{Framing, Modulation};

use super::*;

const IL2P: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
const MINUTE: Duration = Duration::from_secs(60);

fn reception(level: f32, snr_db: f32, corrected: Option<u32>) -> Reception {
    Reception { mode: Some(IL2P), level, noise_floor: 0.1, snr_db, corrected }
}

fn at(second: i64) -> jiff::Timestamp {
    jiff::Timestamp::from_second(second).unwrap()
}

fn arrival(bytes: usize, reception: Option<Reception>, now: Instant) -> Arrival {
    Arrival { bytes, reception, at: at(1), now }
}

fn nobody(_: station::Id) -> bool {
    false
}

#[test]
fn a_station_heard_is_learned_with_its_mode_and_what_it_sent_and_was_sent() {
    let start = Instant::now();
    let mut stations = Stations::default();
    stations.sent(id("W1AW"), 99, nobody, start);
    assert_eq!(stations.observed(nobody, start), BTreeMap::new(), "nobody has heard it");

    stations.heard(id("W1AW"), arrival(40, Some(reception(0.5, 12.0, Some(3))), start), nobody);
    let later = Arrival { at: at(9), ..arrival(60, None, start + MINUTE) };
    stations.heard(id("W1AW"), later, nobody);
    stations.sent(id("W1AW"), 25, nobody, start);
    let expected = Observed {
        heard_in: Some(IL2P),
        last_heard: Some(at(9)),
        sent: Carried { frames: 1, bytes: 25 },
        received: Carried { frames: 2, bytes: 100 },
        conditions: Some(Conditions {
            over: MINUTE,
            frames: 1,
            level: 0.5,
            snr_db: 12.0,
            corrected: 3,
            retransmissions: 0,
        }),
    };
    let observed = stations.observed(nobody, start + MINUTE);
    assert_eq!(observed, BTreeMap::from([(id("W1AW"), expected)]));
}

#[test]
fn conditions_are_the_mean_of_the_last_five_to_ten_minutes() {
    let start = Instant::now();
    let mut stations = Stations::default();
    let mut hears = |level, snr_db, minute: u32| {
        let heard = Some(reception(level, snr_db, None));
        stations.heard(id("W1AW"), arrival(10, heard, start + minute * MINUTE), nobody);
        let count = if minute == 7 { 2 } else { 0 };
        stations.sent_again(id("W1AW"), count, start + minute * MINUTE);
        let observed = stations.observed(nobody, start + minute * MINUTE);
        let c = observed[&id("W1AW")].conditions.unwrap();
        (c.over, c.frames, c.level, c.snr_db, c.retransmissions)
    };
    assert_eq!(hears(1.0, 20.0, 0), (Duration::ZERO, 1, 1.0, 20.0, 0));
    assert_eq!(hears(0.5, 10.0, 4), (4 * MINUTE, 2, 0.75, 15.0, 0));
    assert_eq!(hears(0.0, 0.0, 7), (7 * MINUTE, 3, 0.5, 10.0, 2));
    assert_eq!(hears(0.5, 4.0, 13), (6 * MINUTE, 2, 0.25, 2.0, 2), "the first period is past");
    assert_eq!(hears(0.5, 4.0, 40), (Duration::ZERO, 1, 0.5, 4.0, 0));
    let silent = stations.observed(nobody, start + 50 * MINUTE);
    assert_eq!(silent[&id("W1AW")].conditions, None);
    assert_eq!(silent[&id("W1AW")].received.frames, 5);
}

#[test]
fn a_station_is_kept_a_day_after_it_was_last_heard_unless_it_is_configured() {
    let start = Instant::now();
    let mut stations = Stations::default();
    stations.heard(id("W1AW"), arrival(10, None, start), nobody);
    let nearly = start + KEPT_FOR - MINUTE;
    let names = |stations: &Stations, configured: fn(station::Id) -> bool, now| {
        stations.observed(configured, now).into_keys().collect::<Vec<_>>()
    };
    assert_eq!(names(&stations, nobody, nearly), [id("W1AW")]);
    assert_eq!(names(&stations, nobody, start + KEPT_FOR), []);
    assert_eq!(names(&stations, |of| of == id("W1AW"), start + KEPT_FOR), [id("W1AW")]);

    stations.heard(id("N7LEM"), arrival(10, None, start + KEPT_FOR), |of| of == id("W1AW"));
    assert_eq!(stations.by_station.len(), 2, "a configured neighbor's record is not dropped");
    stations.heard(id("K1ABC"), arrival(10, None, start + KEPT_FOR), nobody);
    assert_eq!(names(&stations, |_| true, start + KEPT_FOR), [id("K1ABC"), id("N7LEM")]);
}

#[test]
fn a_full_table_gives_up_the_learned_station_heard_longest_ago() {
    let start = Instant::now();
    let mut stations = Stations::default();
    let configured = |of: station::Id| of == id("AA0AA");
    stations.sent(id("AA0AA"), 10, configured, start);
    let call = |n: usize| id(&format!("K{}{}AA", n / 26 % 10, char::from(b'A' + (n % 26) as u8)));
    for n in 0..MOST_LEARNED {
        let now = start + Duration::from_secs(n as u64);
        stations.heard(call(n), arrival(10, None, now), configured);
    }
    let last = start + Duration::from_secs(MOST_LEARNED as u64);
    stations.heard(call(0), arrival(10, None, last), configured);
    stations.heard(id("W1AW"), arrival(10, None, last), configured);
    let observed = stations.observed(configured, last);
    assert_eq!(observed.len(), MOST_LEARNED + 1);
    assert!(!observed.contains_key(&call(1)));
    let kept = [call(0), call(2), id("W1AW"), id("AA0AA")];
    assert!(kept.iter().all(|kept| observed.contains_key(kept)));
}

#[test]
fn a_report_that_gives_no_mode_leaves_the_last_one_known() {
    let start = Instant::now();
    let mut stations = Stations::default();
    let unstated = Reception { mode: None, ..reception(0.5, 12.0, None) };
    for report in [reception(0.5, 12.0, None), unstated] {
        stations.heard(id("W1AW"), arrival(10, Some(report), start), nobody);
    }
    assert_eq!(stations.observed(nobody, start)[&id("W1AW")].heard_in, Some(IL2P));
}
