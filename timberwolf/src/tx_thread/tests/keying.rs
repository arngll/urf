// SPDX-License-Identifier: ISC

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::*;
use crate::channel_access::{Access, Duplex, Persistence};

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Slept(Duration),
    Keyed,
    Wrote(usize),
    Unkeyed,
}

struct Air {
    log: Vec<Event>,
    elapsed: Duration,
    busy_slots: usize,
    sounding_until: Duration,
}

type Shared = Arc<Mutex<Air>>;

struct Clock {
    air: Shared,
    start: Instant,
    dcd: Arc<AtomicBool>,
}

impl super::Clock for Clock {
    fn now(&self) -> Instant {
        self.start + self.air.lock().unwrap().elapsed
    }

    fn sleep(&mut self, duration: Duration) {
        let mut air = self.air.lock().unwrap();
        air.log.push(Event::Slept(duration));
        air.elapsed += duration;
        air.busy_slots = air.busy_slots.saturating_sub(1);
        self.dcd.store(air.busy_slots > 0, Ordering::Relaxed);
    }
}

const SAMPLE: Duration = Duration::from_millis(1);

struct Output(Shared);

impl AudioOutput for Output {
    fn write(&mut self, buf: &[f32]) -> usize {
        let mut air = self.0.lock().unwrap();
        air.log.push(Event::Wrote(buf.len()));
        air.sounding_until = air.sounding_until.max(air.elapsed) + SAMPLE * buf.len() as u32;
        buf.len()
    }

    fn unplayed(&self) -> Duration {
        let air = self.0.lock().unwrap();
        air.sounding_until.saturating_sub(air.elapsed)
    }
}

struct Radio(Shared);

impl crate::ptt::Ptt for Radio {
    fn key(&mut self) -> anyhow::Result<()> {
        self.0.lock().unwrap().log.push(Event::Keyed);
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        self.0.lock().unwrap().log.push(Event::Unkeyed);
        Ok(())
    }
}

fn transmit(access: Access, busy_slots: usize, draws: Vec<u8>) -> Vec<Event> {
    let air = Arc::new(Mutex::new(Air {
        log: Vec::new(),
        elapsed: Duration::ZERO,
        busy_slots,
        sounding_until: Duration::ZERO,
    }));
    let dcd = Arc::new(AtomicBool::new(busy_slots > 0));
    let mut draws = draws.into_iter();
    let mut transmitter = Transmitter {
        access,
        dcd: dcd.clone(),
        clock: Box::new(Clock {
            air: air.clone(),
            start: Instant::now(),
            dcd,
        }),
        draw: Box::new(move || draws.next().unwrap()),
        audio: Box::new(Output(air.clone())),
        ptt: Box::new(Radio(air.clone())),
        ptt_active: Arc::new(AtomicBool::new(false)),
    };
    assert!(matches!(
        transmitter.send(&[0.0; 4], "keying-test"),
        TxResult::Accepted
    ));
    drop(transmitter);
    Arc::try_unwrap(air).ok().unwrap().into_inner().unwrap().log
}

const SLOT: Duration = Duration::from_millis(100);

#[test]
#[ignore]
fn a_station_waits_out_a_carrier_then_the_draw() {
    assert_eq!(
        transmit(Access::default(), 2, vec![0, 0, 200, 64, 63]),
        vec![
            Event::Slept(SLOT),
            Event::Slept(SLOT),
            Event::Slept(SLOT),
            Event::Slept(SLOT),
            Event::Keyed,
            Event::Wrote(4),
            Event::Slept(4 * SAMPLE),
            Event::Unkeyed,
        ]
    );
}

#[test]
#[ignore]
fn a_full_duplex_station_keys_over_a_carrier_without_a_draw() {
    let access = Access {
        duplex: Duplex::Full,
        ..Access::default()
    };
    assert_eq!(
        transmit(access, 3, vec![]),
        vec![
            Event::Keyed,
            Event::Wrote(4),
            Event::Slept(4 * SAMPLE),
            Event::Unkeyed
        ]
    );
}

#[test]
#[ignore]
fn a_persistence_of_255_keys_on_the_first_clear_slot() {
    let access = Access {
        persistence: Persistence(255),
        ..Access::default()
    };
    assert_eq!(
        transmit(access, 1, vec![255, 255]),
        vec![
            Event::Slept(SLOT),
            Event::Keyed,
            Event::Wrote(4),
            Event::Slept(4 * SAMPLE),
            Event::Unkeyed
        ]
    );
}
