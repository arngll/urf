// SPDX-License-Identifier: ISC

use super::run;

const TWICE_EVERY: u64 = 50;

fn held(seed: u64) -> Result<(), String> {
    let trace = run(seed).map_err(|why| format!("seed {seed}: {why}"))?;
    if !seed.is_multiple_of(TWICE_EVERY) {
        return Ok(());
    }
    let again = run(seed).map_err(|why| format!("seed {seed}: the second run: {why}"))?;
    match trace.iter().zip(&again).position(|(first, second)| first != second) {
        Some(at) => Err(format!(
            "seed {seed}: the second run went another way at step {at}: {:?} then {:?}",
            trace[at], again[at]
        )),
        None if trace.len() != again.len() => Err(format!(
            "seed {seed}: the second run took {} steps, the first {}",
            again.len(),
            trace.len()
        )),
        None => Ok(()),
    }
}

#[test]
fn two_stations_forward_their_mail_over_a_faulty_link_with_each_protocol() {
    for seed in 1..=4 {
        if let Err(failure) = held(seed) {
            panic!("{failure}");
        }
    }
}

#[test]
#[ignore = "the simulation gate: tools/sim.sh runs it"]
fn seeds() {
    let number = |name: &str, default: u64| {
        std::env::var(name).ok().and_then(|value| value.parse().ok()).unwrap_or(default)
    };
    let first = number("SIM_FIRST", 0);
    for seed in first..first + number("SIM_SEEDS", 500) {
        if let Err(failure) = held(seed) {
            panic!("{failure}");
        }
    }
}
