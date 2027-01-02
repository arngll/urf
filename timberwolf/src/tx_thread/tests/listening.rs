// SPDX-License-Identifier: ISC

use std::sync::Mutex;

use super::*;

const CARRIER_FROM: Duration = Duration::from_millis(50);
const CARRIER_UNTIL: Duration = Duration::from_millis(450);

struct Clock {
    start: Instant,
    elapsed: Arc<Mutex<Duration>>,
    dcd: Arc<AtomicBool>,
}

impl super::Clock for Clock {
    fn now(&self) -> Instant {
        self.start + *self.elapsed.lock().unwrap()
    }

    fn sleep(&mut self, duration: Duration) {
        let mut elapsed = self.elapsed.lock().unwrap();
        *elapsed += duration;
        self.dcd.store((CARRIER_FROM..CARRIER_UNTIL).contains(&*elapsed), Ordering::Relaxed);
    }
}

struct Radio {
    elapsed: Arc<Mutex<Duration>>,
    keyed_at: Arc<Mutex<Vec<Duration>>>,
}

impl crate::ptt::Ptt for Radio {
    fn key(&mut self) -> anyhow::Result<()> {
        self.keyed_at.lock().unwrap().push(*self.elapsed.lock().unwrap());
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
}

struct Requested {
    framing: config::Framing,
    skip_persistence: bool,
    deadline: Option<Duration>,
}

fn hdlc_by(deadline: Option<Duration>) -> Requested {
    Requested { framing: config::Framing::Hdlc, skip_persistence: false, deadline }
}

struct Heard {
    keyed_at: Vec<Duration>,
    answers: Vec<TxResult>,
}

fn keyed_at(
    requested: &[(config::Framing, bool)],
    carrier_at_first: bool,
    wins_from: Duration,
) -> Vec<Duration> {
    let requested: Vec<Requested> = requested
        .iter()
        .map(|&(framing, skip_persistence)| Requested { framing, skip_persistence, deadline: None })
        .collect();
    transmit(&requested, carrier_at_first, wins_from).keyed_at
}

fn transmit(requested: &[Requested], carrier_at_first: bool, wins_from: Duration) -> Heard {
    let start = Instant::now();
    let elapsed = Arc::new(Mutex::new(Duration::ZERO));
    let keyed_at = Arc::new(Mutex::new(Vec::new()));
    let (output, _input) = twaudio::backend::loopback_pair(1 << 21);
    let mut transmitter = on_a_clear_channel(output);
    transmitter.dcd.store(carrier_at_first, Ordering::Relaxed);
    transmitter.clock =
        Box::new(Clock { start, elapsed: elapsed.clone(), dcd: transmitter.dcd.clone() });
    let drawn_at = elapsed.clone();
    transmitter.draw =
        Box::new(move || if *drawn_at.lock().unwrap() < wins_from { 64 } else { 63 });
    transmitter.ptt = Box::new(Radio { elapsed, keyed_at: keyed_at.clone() });

    let (requests, receiver) = std::sync::mpsc::channel();
    let mut responses = Vec::new();
    for &Requested { framing, skip_persistence, deadline } in requested {
        let (reply, response) = tokio::sync::oneshot::channel();
        responses.push(response);
        requests
            .send(TxRequest {
                payload: bytes::Bytes::from_static(
                    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0listening",
                ),
                framing,
                modulation: Modulation::Afsk1200,
                skip_persistence,
                deadline: deadline.map(|deadline| start + deadline),
                reply,
            })
            .unwrap();
    }
    drop(requests);
    let channel = Transmitting {
        channel_id: "listening-test".into(),
        modulations: vec![ModulationConfig::Afsk1200(vec![])],
        stream: MONO,
        tx_delay: None,
        tx_tail: None,
        il2p_fec_level_bit: config::FecLevelBit::Clear,
    };
    run_tx(&channel, transmitter, &receiver);

    let answers = responses.iter_mut().map(|response| response.try_recv().unwrap()).collect();
    let keyed_at = keyed_at.lock().unwrap().clone();
    Heard { keyed_at, answers }
}

const NEVER: Duration = Duration::MAX;

#[test]
fn a_station_listens_for_a_slot_after_a_transmission_before_it_keys_again() {
    let requested = [(config::Framing::Hdlc, false), (config::Framing::Fx25, false)];
    assert_eq!(
        keyed_at(&requested, false, Duration::ZERO),
        [Duration::ZERO, Duration::from_millis(500)]
    );
}

#[test]
fn a_frame_that_skips_persistence_keys_in_the_first_slot_with_no_carrier_whatever_the_draw() {
    let requested = [(config::Framing::Hdlc, true)];
    assert_eq!(keyed_at(&requested, false, NEVER), [Duration::ZERO]);
    assert_eq!(keyed_at(&requested, true, NEVER), [Duration::from_millis(500)]);
}

#[test]
fn a_frame_that_does_not_skip_persistence_waits_out_the_carrier_and_then_the_draw() {
    let requested = [(config::Framing::Hdlc, false)];
    assert_eq!(
        keyed_at(&requested, true, Duration::from_millis(700)),
        [Duration::from_millis(700)]
    );
}

#[test]
fn each_burst_waits_as_its_first_frame_asks() {
    let requested = [(config::Framing::Hdlc, true), (config::Framing::Fx25, false)];
    assert_eq!(
        keyed_at(&requested, true, Duration::from_millis(900)),
        [Duration::from_millis(500), Duration::from_millis(900)]
    );
}

fn over_a_carrier_until_500_ms(deadlines: &[Option<u64>]) -> Heard {
    let requested: Vec<Requested> =
        deadlines.iter().map(|deadline| hdlc_by(deadline.map(Duration::from_millis))).collect();
    transmit(&requested, true, Duration::ZERO)
}

#[test]
fn a_frame_whose_deadline_passes_while_the_channel_is_busy_is_not_sent_and_is_answered_too_late() {
    for deadline in [0, 400, 500] {
        let heard = over_a_carrier_until_500_ms(&[Some(deadline)]);
        assert_eq!(heard.keyed_at, [], "{deadline} ms");
        assert_eq!(heard.answers, [TxResult::TooLate], "{deadline} ms");
    }
}

#[test]
fn a_frame_whose_channel_clears_before_its_deadline_is_sent() {
    let heard = over_a_carrier_until_500_ms(&[Some(501)]);
    assert_eq!(heard.keyed_at, [Duration::from_millis(500)]);
    assert_eq!(heard.answers, [TxResult::Accepted]);
}

#[test]
fn a_frame_with_no_deadline_waits_until_the_channel_is_clear() {
    let heard = over_a_carrier_until_500_ms(&[None]);
    assert_eq!(heard.keyed_at, [Duration::from_millis(500)]);
    assert_eq!(heard.answers, [TxResult::Accepted]);
}

#[test]
fn a_frame_behind_one_that_is_too_late_is_sent_when_the_channel_clears() {
    let heard = over_a_carrier_until_500_ms(&[Some(200), None]);
    assert_eq!(heard.keyed_at, [Duration::from_millis(500)]);
    assert_eq!(heard.answers, [TxResult::TooLate, TxResult::Accepted]);
}

#[test]
fn a_frame_whose_deadline_passed_behind_another_does_not_join_its_burst() {
    let heard = over_a_carrier_until_500_ms(&[None, Some(400), Some(501)]);
    assert_eq!(heard.keyed_at, [Duration::from_millis(500)]);
    assert_eq!(heard.answers, [TxResult::Accepted, TxResult::TooLate, TxResult::Accepted]);
}
