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

fn keyed_at(
    requested: &[(config::Framing, bool)],
    carrier_at_first: bool,
    wins_from: Duration,
) -> Vec<Duration> {
    let elapsed = Arc::new(Mutex::new(Duration::ZERO));
    let keyed_at = Arc::new(Mutex::new(Vec::new()));
    let (output, _input) = twaudio::backend::loopback_pair(1 << 21);
    let mut transmitter = on_a_clear_channel(output);
    transmitter.dcd.store(carrier_at_first, Ordering::Relaxed);
    transmitter.clock = Box::new(Clock {
        start: Instant::now(),
        elapsed: elapsed.clone(),
        dcd: transmitter.dcd.clone(),
    });
    let drawn_at = elapsed.clone();
    transmitter.draw =
        Box::new(move || if *drawn_at.lock().unwrap() < wins_from { 64 } else { 63 });
    transmitter.ptt = Box::new(Radio { elapsed, keyed_at: keyed_at.clone() });

    let (requests, receiver) = std::sync::mpsc::channel();
    for &(framing, skip_persistence) in requested {
        requests
            .send(TxRequest {
                payload: bytes::Bytes::from_static(
                    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0listening",
                ),
                framing,
                modulation: Modulation::Afsk1200,
                skip_persistence,
                reply: tokio::sync::oneshot::channel().0,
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

    let keyed_at = keyed_at.lock().unwrap();
    keyed_at.clone()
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
