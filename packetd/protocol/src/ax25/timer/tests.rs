// SPDX-License-Identifier: MIT

use super::*;

impl JacobsonKarels {
    /// Current smoothed RTT.
    pub fn srtt(&self) -> Duration {
        Duration::from_micros(self.srtt_us)
    }
}

fn baud(rate: u32) -> NonZeroU32 {
    NonZeroU32::new(rate).unwrap()
}

#[test]
fn t1_is_as_configured_unless_a_longest_frame_cannot_round_trip_in_it() {
    // 256 octets each way at 1200 baud is 4096 bits, 3.41 s.
    let floor = Duration::from_nanos(3_413_333_333);
    assert_eq!(
        Timing::new(Duration::from_secs(10), baud(1200), 256).t1(),
        Duration::from_secs(10)
    );
    assert_eq!(
        Timing::new(Duration::from_secs(3), baud(1200), 256).t1(),
        floor,
        "the configured three seconds cannot hold a round trip"
    );
    // Eight times the speed, an eighth of the floor.
    assert_eq!(
        Timing::new(Duration::from_secs(3), baud(9600), 256).t1(),
        Duration::from_secs(3),
    );
    assert_eq!(
        Timing::new(Duration::from_millis(100), baud(9600), 256).t1(),
        Duration::from_nanos(426_666_666),
    );
}

/// T1 adapts to the round trips the link measures: it lengthens
/// when the channel answers slower than the operator assumed, and
/// never shortens below what was configured and what the channel
/// needs (ukza-1nl.10).
#[test]
fn t1_lengthens_to_what_the_link_measures_and_never_shortens_below_the_channel() {
    // 276 octets each way at 1200 baud is 3.68 s, more than the
    // configured three: the least T1 can be.
    let least = Duration::from_millis(3680);
    let mut timing = Timing::new(Duration::from_secs(3), baud(1200), 276);
    assert_eq!(timing.t1(), least);

    // A round trip of five seconds.  RFC 6298 makes the timeout
    // SRTT + 4 * RTTVAR = 5 + 10 = 15 s, and four times the least
    // is as long as T1 goes.
    timing.measured(Duration::from_secs(5));
    assert_eq!(timing.t1(), Duration::from_millis(14_720));

    // Then one of four: SRTT 4.875 s, RTTVAR 2.125 s, 13.375 s.
    timing.measured(Duration::from_secs(4));
    assert_eq!(timing.t1(), Duration::from_millis(13_375));

    // A channel that answers fast never brings T1 under the least.
    for _ in 0..40 {
        timing.measured(Duration::from_millis(100));
    }
    assert_eq!(timing.t1(), least);

    // An enquiry is a short frame answered at once: what it
    // measures is short of a longest frame's air time both ways
    // and the response delay a peer may take over data.
    assert_eq!(
        timing.poll_allowance(Duration::from_millis(500)),
        Duration::from_millis(4180)
    );
}

// --- Jacobson/Karels ---

#[test]
fn jk_first_sample_initializes() {
    let mut jk = JacobsonKarels::new(None, Duration::from_secs(600));
    jk.update(Duration::from_millis(200));
    assert_eq!(jk.srtt(), Duration::from_millis(200));
}

#[test]
fn jk_rfc6298_default_before_sample() {
    let jk = JacobsonKarels::new(None, Duration::from_secs(600));
    assert_eq!(jk.rto(), Duration::from_secs(3));
}

#[test]
fn jk_seeded_from_known_srtt() {
    let jk = JacobsonKarels::new(Some(Duration::from_millis(500)), Duration::from_secs(600));
    assert_eq!(jk.srtt(), Duration::from_millis(500));
}

#[test]
fn jk_rto_includes_variance() {
    let mut jk = JacobsonKarels::new(None, Duration::from_secs(600));
    jk.update(Duration::from_millis(100));
    // After first sample: SRTT=100ms, RTTVAR=50ms.
    // RTO = SRTT + max(1ms, 4*RTTVAR) = 100 + 200 = 300ms.
    assert_eq!(jk.rto(), Duration::from_millis(300));
}

#[test]
fn jk_rto_capped_at_max_rto() {
    let mut jk = JacobsonKarels::new(None, Duration::from_secs(10));
    jk.update(Duration::from_secs(5));
    // RTO = 5 + max(0.001, 4*2.5) = 5 + 10 = 15s, capped at 10s.
    assert_eq!(jk.rto(), Duration::from_secs(10));
}

#[test]
fn jk_convergence() {
    let mut jk = JacobsonKarels::new(None, Duration::from_secs(600));
    // Feed steady 100ms samples.
    for _ in 0..20 {
        jk.update(Duration::from_millis(100));
    }
    // SRTT should converge near 100ms.
    let srtt = jk.srtt().as_millis();
    assert!((95..=105).contains(&srtt), "SRTT={srtt}ms");
}

/// A question is timed by its own size, not by a longest frame's.
///
/// At 1200 baud a 256-octet frame takes 3.4 seconds to go and come
/// back, and that is T1 on a link configured for less.  An XID of
/// some fifty octets takes two thirds of a second, and waiting T1
/// for it is what made negotiating expensive on a slow channel
/// (ukza-7fy.28).
#[test]
fn a_small_question_is_not_waited_for_as_long_as_a_longest_frame() {
    let rtt = Timing::new(
        Duration::from_millis(3000),
        NonZeroU32::new(1200).unwrap(),
        256,
    );
    assert_eq!(rtt.t1(), Duration::from_nanos(3_413_333_333));

    // Fifty octets each way at 1200 baud is 667 ms, and the link
    // allows the peer 500 ms to answer.
    let asked = rtt.t1_for(50, Duration::from_millis(500));
    assert_eq!(asked, Duration::from_nanos(666_666_666 + 500_000_000));

    // A question as long as a longest frame is timed as one, and
    // never longer: T1 is what a link with nothing better falls
    // back to.
    assert_eq!(
        rtt.t1_for(4096, Duration::from_millis(500)),
        rtt.t1(),
        "a frame too big for the channel gets T1 and no more"
    );

    // And it scales with the channel: ten times the speed, a tenth
    // of the air time, with the turnaround allowance unchanged.
    let fast = Timing::new(
        Duration::from_millis(3000),
        NonZeroU32::new(12000).unwrap(),
        256,
    );
    assert_eq!(
        fast.t1_for(50, Duration::from_millis(500)),
        Duration::from_nanos(66_666_666 + 500_000_000)
    );
}
