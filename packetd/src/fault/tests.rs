// SPDX-License-Identifier: MIT

use super::*;

/// A channel that loses `loss` of its frames and does nothing else.
fn losing(loss: f64) -> Impairments {
    Impairments {
        loss,
        ..Impairments::default()
    }
}

/// A channel that delivers `duplicate` of its frames twice and does
/// nothing else.
fn doubling(duplicate: f64) -> Impairments {
    Impairments {
        duplicate,
        ..Impairments::default()
    }
}

#[test]
fn which_frames_are_lost_is_decided_by_the_seed_and_nothing_else() {
    // Seed 1, channel 0, a third lost: the same run loses the same
    // frames, and another seed loses others.
    let third = losing(1.0 / 3.0);
    let first: Vec<bool> = (0..12).map(|nth| third.lost(1, 0, nth)).collect();
    assert_eq!(
        first,
        (0..12).map(|nth| third.lost(1, 0, nth)).collect::<Vec<_>>()
    );
    assert!(first.iter().any(|l| *l) && !first.iter().all(|l| *l));
    let other: Vec<bool> = (0..12).map(|nth| third.lost(2, 0, nth)).collect();
    assert_ne!(first, other);
    // Nothing is lost at 0, everything at 1.
    assert!((0..100).all(|nth| !losing(0.0).lost(7, 0, nth)));
    assert!((0..100).all(|nth| losing(1.0).lost(7, 0, nth)));
    // About a third, over many.
    let share = (0..3000).filter(|nth| third.lost(3, 1, *nth)).count();
    assert!((900..=1100).contains(&share), "{share} of 3000");
}

#[test]
fn duplicates_and_jitter_are_decided_by_the_seed_and_each_draw_is_its_own() {
    let twice: Vec<bool> = (0..12)
        .map(|nth| doubling(0.5).copies(1, 0, nth) == 2)
        .collect();
    assert_eq!(
        twice,
        (0..12)
            .map(|nth| doubling(0.5).copies(1, 0, nth) == 2)
            .collect::<Vec<_>>()
    );
    assert!(twice.iter().any(|d| *d) && !twice.iter().all(|d| *d));
    assert!((0..100).all(|nth| doubling(0.0).copies(7, 0, nth) == 1));
    assert!((0..100).all(|nth| doubling(1.0).copies(7, 0, nth) == 2));
    // Losing and duplicating are different draws of the same frame.
    let lost_half: Vec<bool> = (0..64).map(|nth| losing(0.5).lost(3, 1, nth)).collect();
    let twice_half: Vec<bool> = (0..64)
        .map(|nth| doubling(0.5).copies(3, 1, nth) == 2)
        .collect();
    assert_ne!(lost_half, twice_half);

    let air = Impairments {
        delay: Duration::from_millis(10),
        jitter: Duration::from_millis(100),
        ..Impairments::default()
    };
    let waits: Vec<Duration> = (0..8).map(|nth| air.wait(5, 0, nth, 0)).collect();
    assert_eq!(
        waits,
        (0..8).map(|nth| air.wait(5, 0, nth, 0)).collect::<Vec<_>>()
    );
    assert!(
        waits
            .iter()
            .all(|w| (Duration::from_millis(10)..Duration::from_millis(110)).contains(w))
    );
    assert!(
        waits.windows(2).any(|w| w[0] > w[1]),
        "some frame overtakes another"
    );
    assert_ne!(
        air.wait(5, 0, 3, 0),
        air.wait(5, 0, 3, 1),
        "a copy waits its own jitter"
    );
    let still = Impairments {
        delay: Duration::from_millis(10),
        ..Impairments::default()
    };
    assert!((0..8).all(|nth| still.wait(5, 0, nth, 0) == Duration::from_millis(10)));
}
