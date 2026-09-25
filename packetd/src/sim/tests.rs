// SPDX-License-Identifier: MIT

use super::*;

/// Air that does nothing to frames, and no modem that goes away.
fn clean(pieces: u32) -> Plan {
    Plan {
        protocol: Protocol::Ax25,
        pieces,
        air: Impairments::default(),
        resets: false,
    }
}

/// Air that loses a tenth of the frames, repeats a twentieth, and
/// delays each by 50 to 450 ms, so they overtake one another; and
/// modems that may go away.
fn faulty(pieces: u32) -> Plan {
    Plan {
        protocol: Protocol::Ax25,
        pieces,
        air: Impairments {
            loss: 0.1,
            duplicate: 0.05,
            delay: Duration::from_millis(50),
            jitter: Duration::from_millis(400),
        },
        resets: true,
    }
}

/// What must hold of any run.  Each end heard, in order and once, what
/// the other wrote: a run of it from the first piece, unless its link
/// started over under it, and all of it when nothing cut the call
/// short.  Once the call is over, each end has been told so, and
/// nothing is left running.
fn check(seed: u64, outcome: &Outcome) -> Result<(), String> {
    let restarted = outcome.reset.iter().any(|reset| *reset);
    let cut_short = restarted
        || outcome.modem_resets > 0
        || outcome
            .closed
            .iter()
            .any(|closed| closed.is_some_and(|why| why != session::Closed::Normal));
    for (to, from) in [(0, 1), (1, 0)] {
        let heard = &outcome.heard[to];
        let written = &outcome.written[from];
        if !heard.windows(2).all(|w| w[0] < w[1]) {
            return Err(format!(
                "seed {seed}: end {to} heard out of order or twice: {heard:?}"
            ));
        }
        if !heard.iter().all(|n| written.contains(n)) {
            return Err(format!(
                "seed {seed}: end {to} heard what was not written: {heard:?}"
            ));
        }
        if !restarted && heard[..] != written[..heard.len().min(written.len())] {
            return Err(format!(
                "seed {seed}: end {to} missed a piece: {heard:?} of {written:?}"
            ));
        }
        if !cut_short && heard != written {
            return Err(format!(
                "seed {seed}: end {to} heard {heard:?} of {written:?}"
            ));
        }
    }
    if outcome.closed[0].is_none() {
        return Err(format!(
            "seed {seed}: the caller was never told the call ended"
        ));
    }
    if outcome.closed[1].is_none() && !outcome.written[1].is_empty() {
        return Err(format!(
            "seed {seed}: the called end was never told the call ended"
        ));
    }
    if outcome.left != [(0, 0), (0, 0)] {
        return Err(format!(
            "seed {seed}: links left running: {:?}",
            outcome.left
        ));
    }
    Ok(())
}

#[test]
fn a_clean_channel_carries_everything_both_ways_and_leaves_nothing_behind() {
    let outcome = run(7, clean(50));
    assert_eq!(outcome.heard[1], (0..50).collect::<Vec<u32>>());
    assert_eq!(
        outcome.heard[0],
        (1_000_000..1_000_050).collect::<Vec<u32>>()
    );
    assert_eq!(
        outcome.closed,
        [Some(session::Closed::Normal), Some(session::Closed::Normal)]
    );
    assert_eq!(outcome.left, [(0, 0), (0, 0)]);
    assert_eq!(check(7, &outcome), Ok(()));
}

#[test]
fn a_seed_runs_the_same_way_every_time() {
    let first = run(3, faulty(40));
    let again = run(3, faulty(40));
    assert_eq!(first.trace, again.trace);
    assert_eq!(first.heard, again.heard);
    assert_ne!(
        first.trace,
        run(4, faulty(40)).trace,
        "another seed runs otherwise"
    );
}

/// A few seeds on every build; tools/sim.sh runs hundreds.
#[test]
fn the_first_seeds_hold() {
    for seed in 0..16 {
        let outcome = run(seed, faulty(40));
        assert_eq!(check(seed, &outcome), Ok(()));
    }
}

/// The seeds tools/sim.sh asks for: SIM_FIRST (default 0) and the
/// SIM_SEEDS after it (default 500), each run as an AX.25 link and as
/// a NET/ROM circuit.  A failure names its seed and the protocol.
#[test]
#[ignore = "tools/sim.sh runs the seeds"]
fn seeds() {
    let number = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    let first = number("SIM_FIRST", 0);
    for seed in first..first + number("SIM_SEEDS", 500) {
        if let Err(failure) = check(seed, &run(seed, faulty(40))) {
            panic!("{failure} (AX.25)");
        }
        if let Err(failure) = check(seed, &run(seed, faulty_netrom(40))) {
            panic!("{failure} (NET/ROM)");
        }
    }
}

/// [`clean`], the call a NET/ROM circuit between the nodes.
fn clean_netrom(pieces: u32) -> Plan {
    Plan {
        protocol: Protocol::Netrom,
        ..clean(pieces)
    }
}

/// [`faulty`], the call a NET/ROM circuit between the nodes.
fn faulty_netrom(pieces: u32) -> Plan {
    Plan {
        protocol: Protocol::Netrom,
        ..faulty(pieces)
    }
}

#[test]
fn a_clean_channel_carries_a_circuit_everything_both_ways_and_leaves_nothing_behind() {
    let outcome = run(7, clean_netrom(50));
    assert_eq!(outcome.heard[1], (0..50).collect::<Vec<u32>>());
    assert_eq!(
        outcome.heard[0],
        (1_000_000..1_000_050).collect::<Vec<u32>>()
    );
    assert_eq!(
        outcome.closed,
        [Some(session::Closed::Normal), Some(session::Closed::Normal)]
    );
    assert_eq!(outcome.left, [(0, 0), (0, 0)]);
    assert_eq!(check(7, &outcome), Ok(()));
}

/// A few NET/ROM seeds on every build; tools/sim.sh runs hundreds.
#[test]
fn the_first_circuit_seeds_hold() {
    for seed in 0..16 {
        let outcome = run(seed, faulty_netrom(40));
        assert_eq!(check(seed, &outcome), Ok(()));
    }
}

/// Over air that loses, repeats and delays frames but takes no modem
/// away, a call ends as its caller ends it, whatever it is: each end
/// heard all the other wrote, and both were told the call ended
/// normally.
#[test]
#[ignore = "NET/ROM does not yet: ukza-831.55, ukza-831.56"]
fn without_a_modem_reset_every_call_ends_as_its_caller_ends_it() {
    for seed in 0..16 {
        for plan in [faulty(40), faulty_netrom(40)] {
            let outcome = run(
                seed,
                Plan {
                    resets: false,
                    ..plan
                },
            );
            let protocol = plan.protocol;
            assert_eq!(
                outcome.heard[1], outcome.written[0],
                "seed {seed}, {protocol:?}"
            );
            assert_eq!(
                outcome.heard[0], outcome.written[1],
                "seed {seed}, {protocol:?}"
            );
            assert_eq!(
                outcome.closed,
                [Some(session::Closed::Normal), Some(session::Closed::Normal)],
                "seed {seed}, {protocol:?}"
            );
        }
    }
}
