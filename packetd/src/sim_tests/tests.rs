// SPDX-License-Identifier: ISC

use super::*;
use urf::packet::wire::Local;
use urf::station::testing::id;

/// Air that does nothing to frames, and no modem that goes away.
fn clean(pieces: u32) -> Plan {
    Plan {
        protocol: Protocol::Ax25,
        pieces,
        air: Impairments::default(),
        resets: false,
        retries: RetriesRestart::OnProgress,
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
        retries: RetriesRestart::OnProgress,
    }
}

/// What must hold of any run.  Each end heard, in order and once, what
/// the other wrote: a run of it from the first piece, unless its link
/// started over under it, and all of it when nothing cut the call
/// short.  Once the call is over, each end has been told so, no
/// station has the call switched through it or a channel held for its
/// clear, and nothing is left running.
fn check(seed: u64, outcome: &Outcome) -> Result<(), String> {
    let restarted = outcome.reset.iter().any(|reset| *reset);
    let cut_short = restarted
        || outcome.modem_resets > 0
        || outcome
            .closed
            .iter()
            .any(|closed| closed.as_ref().is_some_and(|why| !as_the_caller_ended_it(why)));
    for (to, from) in [(0, 1), (1, 0)] {
        check_heard(&outcome.heard[to], &outcome.written[from], restarted, cut_short)
            .map_err(|failure| format!("seed {seed}: end {to} {failure}"))?;
    }
    check_ended(outcome).map_err(|failure| format!("seed {seed}: {failure}"))
}

fn check_heard(
    heard: &[u32],
    written: &[u32],
    restarted: bool,
    cut_short: bool,
) -> Result<(), String> {
    if !heard.windows(2).all(|w| w[0] < w[1]) {
        return Err(format!("heard out of order or twice: {heard:?}"));
    }
    if !heard.iter().all(|n| written.contains(n)) {
        return Err(format!("heard what was not written: {heard:?}"));
    }
    if !restarted && heard[..] != written[..heard.len().min(written.len())] {
        return Err(format!("missed a piece: {heard:?} of {written:?}"));
    }
    if !cut_short && heard != written {
        return Err(format!("heard {heard:?} of {written:?}"));
    }
    Ok(())
}

fn check_ended(outcome: &Outcome) -> Result<(), String> {
    if outcome.closed[0].is_none() {
        return Err("the caller was never told the call ended".to_string());
    }
    if outcome.closed[1].is_none() && !outcome.written[1].is_empty() {
        return Err("the called end was never told the call ended".to_string());
    }
    if outcome.left.iter().any(|left| *left != (0, 0)) {
        return Err(format!("links left running: {:?}", outcome.left));
    }
    if outcome.pairings != 0 {
        return Err(format!(
            "{} switched calls or held channels left once the call was over",
            outcome.pairings
        ));
    }
    Ok(())
}

/// How often tools/sim.sh runs a seed twice: every seed a multiple of
/// it.
const SAMPLE: u64 = 50;

/// What must hold of a seed run again: it ran the same way.
fn repeated(seed: u64, first: &Outcome, again: &Outcome) -> Result<(), String> {
    if first.trace == again.trace {
        Ok(())
    } else {
        Err(format!("seed {seed}: ran otherwise the second time"))
    }
}

#[test]
fn a_clean_channel_carries_everything_both_ways_and_leaves_nothing_behind() {
    let outcome = run(7, clean(50));
    assert_eq!(outcome.heard[1], (0..50).collect::<Vec<u32>>());
    assert_eq!(outcome.heard[0], (1_000_000..1_000_050).collect::<Vec<u32>>());
    assert_eq!(outcome.closed, AS_THE_CALLER_ENDED_IT.map(Some));
    assert_eq!(outcome.left, vec![(0, 0), (0, 0)]);
    assert_eq!(check(7, &outcome), Ok(()));
}

#[test]
fn a_call_completes_over_air_that_loses_a_fifth_of_the_frames_and_delays_the_rest() {
    let air = Impairments { loss: 0.2, delay: Duration::from_millis(20), ..Impairments::default() };
    let outcome = run(7, Plan { air, ..clean(40) });
    assert_eq!(outcome.heard[1], (0..40).collect::<Vec<u32>>());
    assert_eq!(outcome.heard[0], (1_000_000..1_000_040).collect::<Vec<u32>>());
    assert!(outcome.lost > 0, "the air lost nothing, so nothing was retried");
    assert_eq!(check(7, &outcome), Ok(()));
}

#[test]
fn a_seed_runs_the_same_way_every_time() {
    for plan in [faulty(40), faulty_netrom(40), faulty_rose(40), faulty_rose_transit(40)] {
        let protocol = plan.protocol;
        let first = run(3, plan);
        let again = run(3, plan);
        assert_eq!(first.trace, again.trace, "{protocol:?}");
        assert_eq!(first.heard, again.heard, "{protocol:?}");
        assert_ne!(first.trace, run(4, plan).trace, "another seed runs otherwise, {protocol:?}");
    }
}

#[test]
fn a_seed_that_runs_otherwise_the_second_time_is_named() {
    let first = run(3, clean(1));
    let again = run(3, clean(1));
    assert_eq!(repeated(3, &first, &again), Ok(()));
    let otherwise = Outcome { trace: first.trace ^ 1, ..run(3, clean(1)) };
    assert_eq!(
        repeated(3, &first, &otherwise),
        Err("seed 3: ran otherwise the second time".to_string())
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

#[test]
fn the_first_seeds_hold_with_retries_counted_as_the_sdl_counts_them() {
    for seed in 0..16 {
        let outcome = run(seed, Plan { retries: RetriesRestart::WhenRecovered, ..faulty(40) });
        assert_eq!(check(seed, &outcome), Ok(()));
    }
}

/// The seeds tools/sim.sh asks for: SIM_FIRST (default 0) and the
/// SIM_SEEDS after it (default 500), each run as an AX.25 link, as a
/// NET/ROM circuit, as a ROSE call and as a ROSE call switched through
/// a third station, and each of every [`SAMPLE`]th seed's runs again
/// to see that it runs the same way.  A failure names its seed and the
/// protocol.
#[test]
#[ignore = "tools/sim.sh runs the seeds"]
fn seeds() {
    let first = number("SIM_FIRST", 0);
    for seed in first..first + number("SIM_SEEDS", 500) {
        for (plan, protocol) in [
            (faulty(40), "AX.25"),
            (faulty_netrom(40), "NET/ROM"),
            (faulty_rose(40), "ROSE"),
            (faulty_rose_transit(40), "ROSE transit"),
        ] {
            if let Err(failure) = held(seed, plan) {
                panic!("{failure} ({protocol})");
            }
        }
    }
}

fn number(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|value| value.parse().ok()).unwrap_or(default)
}

fn held(seed: u64, plan: Plan) -> Result<(), String> {
    let outcome = run(seed, plan);
    check(seed, &outcome).and_then(|()| match seed % SAMPLE {
        0 => repeated(seed, &outcome, &run(seed, plan)),
        _ => Ok(()),
    })
}

/// [`clean`], the call a NET/ROM circuit between the nodes.
fn clean_netrom(pieces: u32) -> Plan {
    Plan { protocol: Protocol::Netrom, ..clean(pieces) }
}

/// [`faulty`], the call a NET/ROM circuit between the nodes.
fn faulty_netrom(pieces: u32) -> Plan {
    Plan { protocol: Protocol::Netrom, ..faulty(pieces) }
}

#[test]
fn a_clean_channel_carries_a_circuit_everything_both_ways_and_leaves_nothing_behind() {
    let outcome = run(7, clean_netrom(50));
    assert_eq!(outcome.heard[1], (0..50).collect::<Vec<u32>>());
    assert_eq!(outcome.heard[0], (1_000_000..1_000_050).collect::<Vec<u32>>());
    assert_eq!(outcome.closed, AS_THE_CALLER_ENDED_IT.map(Some));
    assert_eq!(outcome.left, vec![(0, 0), (0, 0)]);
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
/// normally, the caller of a ROSE call that it cleared it.
#[test]
fn without_a_modem_reset_every_call_ends_as_its_caller_ends_it() {
    for seed in (0..16).chain([36, 46]) {
        check_ends_without_a_modem_reset(seed, ended);
    }
}

#[test]
fn a_called_end_that_missed_the_callers_disc_hears_dm_for_all_it_sent_acknowledged() {
    for seed in [139, 214] {
        check_ends_without_a_modem_reset(seed, |protocol| match protocol {
            Protocol::Ax25 => [Reason::Shutdown, Reason::AllAcknowledged].map(Cause::Protocol),
            Protocol::Netrom | Protocol::Rose | Protocol::RoseTransit => ended(protocol),
        });
    }
}

fn check_ends_without_a_modem_reset(seed: u64, ended: fn(Protocol) -> [Cause<Reason>; 2]) {
    for plan in [faulty(40), faulty_netrom(40), faulty_rose(40), faulty_rose_transit(40)] {
        let outcome = run(seed, Plan { resets: false, ..plan });
        let protocol = plan.protocol;
        assert_eq!(outcome.heard[1], outcome.written[0], "seed {seed}, {protocol:?}");
        assert_eq!(outcome.heard[0], outcome.written[1], "seed {seed}, {protocol:?}");
        assert_eq!(outcome.closed, ended(protocol).map(Some), "seed {seed}, {protocol:?}");
    }
}

#[test]
fn a_called_end_whose_last_text_was_never_acknowledged_hears_a_reset_where_the_caller_hung_up() {
    for seed in [109, 148] {
        let outcome = run(seed, Plan { resets: false, ..faulty(40) });
        assert_eq!(outcome.heard[1], outcome.written[0], "seed {seed}");
        assert_eq!(outcome.heard[0], outcome.written[1], "seed {seed}");
        let closed = [Reason::Shutdown, Reason::Reset].map(Cause::Protocol).map(Some);
        assert_eq!(outcome.closed, closed, "seed {seed}");
    }
}

fn as_the_caller_ended_it(why: &Cause<Reason>) -> bool {
    matches!(
        why,
        Cause::Protocol(Reason::Shutdown | Reason::Disconnected | Reason::AllAcknowledged)
    )
}

fn ended(protocol: Protocol) -> [Cause<Reason>; 2] {
    match protocol {
        Protocol::Rose | Protocol::RoseTransit => CLEARED,
        Protocol::Ax25 | Protocol::Netrom => AS_THE_CALLER_ENDED_IT,
    }
}

const AS_THE_CALLER_ENDED_IT: [Cause<Reason>; 2] =
    [Cause::Protocol(Reason::Shutdown), Cause::Protocol(Reason::Disconnected)];

const CLEARED: [Cause<Reason>; 2] = [
    Cause::Protocol(Reason::Cleared {
        cause: urf::rose::codec::packet::Cause::DteOriginated,
        diagnostic: 0,
        failed_at: None,
        local: true,
    }),
    Cause::Protocol(Reason::Disconnected),
];

/// [`clean`], the call a ROSE call between the stations' switches.
fn clean_rose(pieces: u32) -> Plan {
    Plan { protocol: Protocol::Rose, ..clean(pieces) }
}

/// [`faulty`], the call a ROSE call between the stations' switches.
fn faulty_rose(pieces: u32) -> Plan {
    Plan { protocol: Protocol::Rose, ..faulty(pieces) }
}

#[test]
fn a_clean_channel_carries_a_rose_call_everything_both_ways_and_leaves_nothing_behind() {
    let outcome = run(7, clean_rose(50));
    assert_eq!(outcome.heard[1], (0..50).collect::<Vec<u32>>());
    assert_eq!(outcome.heard[0], (1_000_000..1_000_050).collect::<Vec<u32>>());
    assert_eq!(outcome.closed, CLEARED.map(Some));
    assert_eq!(outcome.left, vec![(0, 0), (0, 0)]);
    assert_eq!(check(7, &outcome), Ok(()));
}

/// A few ROSE seeds on every build; tools/sim.sh runs hundreds.
#[test]
fn the_first_rose_seeds_hold() {
    for seed in 0..16 {
        let outcome = run(seed, faulty_rose(40));
        assert_eq!(check(seed, &outcome), Ok(()));
    }
}
#[test]
fn counted_as_the_sdl_counts_them_retries_end_a_rose_call_whose_links_delivered_every_piece() {
    let plan = Plan { retries: RetriesRestart::WhenRecovered, resets: false, ..faulty_rose(40) };
    let outcome = run(1070, plan);
    assert_eq!(outcome.heard[1], (0..40).collect::<Vec<u32>>());
    assert_eq!(outcome.heard[0], (1_000_000..1_000_040).collect::<Vec<u32>>());
    assert_eq!(
        outcome.closed,
        [Some(Cause::Local(Local::PortDown)), Some(Cause::Local(Local::PortDown))]
    );
}

/// An I-frame from N7LEM to NJ7P at modulo 128: N(S) 5, N(R) 3, no
/// poll, no layer 3, and the piece 1.
const MOD128_I: [u8; 21] = [
    0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, 0x0A, 0x06,
    0xF0, 0x00, 0x00, 0x00, 0x01,
];

#[test]
fn a_frame_is_shown_at_the_modulus_given() {
    assert_eq!(
        shown(Duration::from_millis(1500), Passage::Sent, "N7LEM", &MOD128_I, Modulus::Mod128),
        "   1.500 sent    N7LEM Frame { path: Path { \
         dst: WireId { id: Id { call: Callsign(\"NJ7P\"), ssid: S0 }, c_or_h: true, reserved: 3 }, \
         src: WireId { id: Id { call: Callsign(\"N7LEM\"), ssid: S0 }, c_or_h: false, reserved: 3 }, \
         digipeaters: [] }, \
         body: I { ns: Seq { value: 5, modulus: Mod128 }, nr: Seq { value: 3, modulus: Mod128 }, poll: NoPoll, \
         pid: NoLayer3, info: b\"\\0\\0\\0\\x01\" } }"
    );
}

#[test]
fn a_frame_is_shown_at_its_links_modulus() {
    let mut run = Run::new(7, clean(1), false);
    run.call();
    run.until(run.start + TALK, Run::talked);
    let frame = Addressed::parse(&MOD128_I).expect("an addressed frame");
    assert_eq!(run.modulus(0, Passage::Sent, &frame), Modulus::Mod128);
    assert_eq!(run.modulus(1, Passage::Arrived, &frame), Modulus::Mod128);
    let unlinked = Addressed::parse(
        &Frame::command_u(
            id("W1AW"),
            id("N7LEM"),
            urf::ax25::codec::Unnumbered::Sabm,
            urf_protocol::ax25::Poll::Poll,
        )
        .encode(),
    )
    .expect("an addressed frame");
    assert_eq!(run.modulus(0, Passage::Sent, &unlinked), Modulus::Mod8);
}

#[test]
fn showing_the_frames_leaves_the_trace_alone() {
    assert_eq!(
        Run::new(3, faulty(40), true).play().trace,
        Run::new(3, faulty(40), false).play().trace
    );
}

/// [`clean`], the call a ROSE call switched through VK3XX, which
/// tries a neighbor that is not there first.
fn clean_rose_transit(pieces: u32) -> Plan {
    Plan { protocol: Protocol::RoseTransit, ..clean(pieces) }
}

/// [`faulty`], the call a ROSE call switched through VK3XX.
fn faulty_rose_transit(pieces: u32) -> Plan {
    Plan { protocol: Protocol::RoseTransit, ..faulty(pieces) }
}

/// A call switched through a third station, after its first choice of
/// neighbor never answered, carries everything both ways and leaves
/// nothing switched or running.
#[test]
fn a_clean_channel_carries_a_switched_rose_call_and_leaves_nothing_behind() {
    let outcome = run(7, clean_rose_transit(50));
    assert_eq!(outcome.heard[1], (0..50).collect::<Vec<u32>>());
    assert_eq!(outcome.heard[0], (1_000_000..1_000_050).collect::<Vec<u32>>());
    assert_eq!(outcome.closed, CLEARED.map(Some));
    assert_eq!(outcome.left, vec![(0, 0), (0, 0), (0, 0)]);
    assert_eq!(outcome.pairings, 0);
    assert_eq!(check(7, &outcome), Ok(()));
}

/// A few seeds of a switched ROSE call on every build; tools/sim.sh
/// runs hundreds.
#[test]
fn the_first_switched_rose_seeds_hold() {
    for seed in 0..16 {
        let outcome = run(seed, faulty_rose_transit(40));
        assert_eq!(check(seed, &outcome), Ok(()));
    }
}

fn first_link_down_after_a_call(protocol: Protocol, seconds: u64) -> Option<u64> {
    let mut run = Run::new(7, Plan { protocol, ..clean(1) }, false);
    let limit = run.start + TALK;
    run.call();
    run.until(limit, Run::talked);
    run.hang_up();
    run.until(limit, Run::over);
    assert!(run.over());
    let over_at = run.now;
    (0..=seconds).find(|&second| {
        run.now = over_at + Duration::from_secs(second);
        while run.round() {}
        run.stations.iter().any(|station| station.links.links.is_empty())
    })
}

#[test]
fn the_link_to_a_neighbor_a_rose_route_names_is_kept_past_the_kill_timeout() {
    assert_eq!(first_link_down_after_a_call(Protocol::Rose, 7200), None);
}

#[test]
fn the_link_to_a_neighbor_a_netrom_route_names_is_kept_past_the_kill_timeout() {
    assert_eq!(first_link_down_after_a_call(Protocol::Netrom, 7200), None);
}
