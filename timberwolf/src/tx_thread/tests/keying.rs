// SPDX-License-Identifier: ISC

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::*;
use crate::channel_access::{Access, Duplex, Persistence};
use crate::ptt::tests::{Interface, logged};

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
    stalled_at: Option<Duration>,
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
        let played_to = air.stalled_at.map_or(air.elapsed, |at| at.min(air.elapsed));
        air.sounding_until.saturating_sub(played_to)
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
    let (result, log) = send(access, busy_slots, draws, None);
    assert_eq!(result, TxResult::Accepted);
    log
}

fn send(
    access: Access,
    busy_slots: usize,
    draws: Vec<u8>,
    stalled_at: Option<Duration>,
) -> (TxResult, Vec<Event>) {
    let air = Arc::new(Mutex::new(Air {
        log: Vec::new(),
        elapsed: Duration::ZERO,
        busy_slots,
        sounding_until: Duration::ZERO,
        stalled_at,
    }));
    let dcd = Arc::new(AtomicBool::new(busy_slots > 0));
    let mut draws = draws.into_iter();
    let mut transmitter = Transmitter {
        access,
        dcd: dcd.clone(),
        dcd_muted: Arc::new(AtomicBool::new(false)),
        clock: Box::new(Clock { air: air.clone(), start: Instant::now(), dcd }),
        draw: Box::new(move || draws.next().unwrap()),
        output: crate::card::Output::new(Box::new(Output(air.clone()))),
        ptt: Box::new(Radio(air.clone())),
        ptt_active: Arc::new(AtomicBool::new(false)),
        stop: Stop::default(),
    };
    let result = {
        transmitter.wait_for_clear_channel("keying-test", transmitter.access.persistence, None);
        transmitter.play(&[0.0; 4], "keying-test")
    };
    drop(transmitter);
    let log = Arc::try_unwrap(air).ok().unwrap().into_inner().unwrap().log;
    (result, log)
}

const SLOT: Duration = Duration::from_millis(100);

#[test]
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

fn logged_while_waiting(busy_slots: usize) -> Vec<(tracing::Level, String)> {
    let access = Access { persistence: Persistence(255), ..Access::default() };
    logged(|| {
        transmit(access, busy_slots, vec![0; busy_slots + 1]);
    })
}

#[test]
fn a_frame_that_waits_a_minute_for_a_busy_channel_is_logged_once() {
    assert_eq!(
        logged_while_waiting(1500),
        [
            (
                tracing::Level::WARN,
                "a frame has waited 60 s for a clear channel; if no station is transmitting, check the receiver's squelch and audio level"
                    .to_owned()
            ),
            (tracing::Level::INFO, "the channel is clear after 150 s".to_owned()),
        ]
    );
}

#[test]
fn a_frame_that_waits_less_than_a_minute_for_a_busy_channel_is_not_logged() {
    assert!(logged_while_waiting(599).is_empty());
}

#[test]
fn a_full_duplex_station_keys_over_a_carrier_without_a_draw() {
    let access = Access { duplex: Duplex::Full, ..Access::default() };
    assert_eq!(
        transmit(access, 3, vec![]),
        vec![Event::Keyed, Event::Wrote(4), Event::Slept(4 * SAMPLE), Event::Unkeyed]
    );
}

#[test]
fn a_persistence_of_255_keys_on_the_first_clear_slot() {
    let access = Access { persistence: Persistence(255), ..Access::default() };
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

#[test]
fn a_frame_the_output_stalls_on_is_cut_off_after_a_second_and_refused() {
    let access = Access { persistence: Persistence(255), ..Access::default() };
    let (result, log) = send(access, 0, vec![0], Some(Duration::ZERO));
    assert_eq!(result, TxResult::Error("the sound card has stopped playing".into()));
    let mut expected = vec![Event::Keyed, Event::Wrote(4)];
    expected.extend((0..250).map(|_| Event::Slept(4 * SAMPLE)));
    expected.push(Event::Unkeyed);
    assert_eq!(log, expected);
}

struct Observed {
    flag: Arc<AtomicBool>,
    seen: Arc<Mutex<Vec<bool>>>,
}

impl crate::ptt::Ptt for Observed {
    fn key(&mut self) -> anyhow::Result<()> {
        let set = self.flag.load(Ordering::Relaxed);
        self.seen.lock().unwrap().push(set);
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        let set = self.flag.load(Ordering::Relaxed);
        self.seen.lock().unwrap().push(set);
        Ok(())
    }
}

#[test]
fn ptt_active_reports_keyed_only_while_ptt_is_keyed() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (output, _input) = twaudio::backend::loopback_pair(16);
    let mut transmitter = on_a_clear_channel(output);
    transmitter.ptt =
        Box::new(Observed { flag: transmitter.ptt_active.clone(), seen: seen.clone() });
    assert_eq!(
        {
            transmitter.wait_for_clear_channel("keying-test", transmitter.access.persistence, None);
            transmitter.play(&[0.0; 4], "keying-test")
        },
        TxResult::Accepted
    );
    assert_eq!(*seen.lock().unwrap(), vec![false, false]);
    assert!(!transmitter.ptt_active.load(Ordering::Relaxed));
}

#[test]
fn carrier_detect_is_muted_from_before_key_up_until_after_unkey() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (output, _input) = twaudio::backend::loopback_pair(16);
    let mut transmitter = on_a_clear_channel(output);
    transmitter.ptt =
        Box::new(Observed { flag: transmitter.dcd_muted.clone(), seen: seen.clone() });
    assert_eq!(transmitter.play(&[0.0; 4], "keying-test"), TxResult::Accepted);
    assert_eq!(*seen.lock().unwrap(), vec![true, true]);
    assert!(!transmitter.dcd_muted.load(Ordering::Relaxed));
}

struct Jammed;

impl crate::ptt::Ptt for Jammed {
    fn key(&mut self) -> anyhow::Result<()> {
        Err(anyhow::anyhow!("the relay is jammed").context("RTS assert failed"))
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
}

#[test]
fn a_radio_that_fails_to_key_leaves_carrier_detect_listening() {
    let (output, _input) = twaudio::backend::loopback_pair(16);
    let mut transmitter = on_a_clear_channel(output);
    transmitter.ptt = Box::new(Jammed);
    assert_eq!(
        transmitter.play(&[0.0; 4], "keying-test"),
        TxResult::Error("PTT key: RTS assert failed: the relay is jammed".into())
    );
    assert!(!transmitter.dcd_muted.load(Ordering::Relaxed));
}

#[test]
fn a_transmission_whose_card_has_closed_is_refused_without_keying() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (output, _input) = twaudio::backend::loopback_pair(16);
    let mut transmitter = on_a_clear_channel(output);
    transmitter.ptt =
        Box::new(Observed { flag: transmitter.dcd_muted.clone(), seen: seen.clone() });
    transmitter.output.close();
    assert_eq!(
        transmitter.play(&[0.0; 4], "keying-test"),
        TxResult::Error("the sound card is not open".into())
    );
    assert_eq!(*seen.lock().unwrap(), Vec::<bool>::new());
    assert!(!transmitter.dcd_muted.load(Ordering::Relaxed));
}

struct Stuck;

impl crate::ptt::Ptt for Stuck {
    fn key(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        Err(anyhow::anyhow!("the relay is stuck"))
    }
}

#[test]
fn a_radio_that_fails_to_unkey_is_reported_keyed() {
    let (output, _input) = twaudio::backend::loopback_pair(16);
    let mut transmitter = on_a_clear_channel(output);
    transmitter.ptt = Box::new(Stuck);
    assert_eq!(transmitter.play(&[0.0; 4], "keying-test"), TxResult::Accepted);
    assert!(transmitter.ptt_active.load(Ordering::Relaxed));
}

#[test]
fn a_radio_that_fails_to_unkey_keeps_carrier_detect_muted() {
    let (output, _input) = twaudio::backend::loopback_pair(16);
    let mut transmitter = on_a_clear_channel(output);
    transmitter.ptt = Box::new(Stuck);
    assert_eq!(transmitter.play(&[0.0; 4], "keying-test"), TxResult::Accepted);
    assert!(transmitter.dcd_muted.load(Ordering::Relaxed));
}

struct JammedAndStuck;

impl crate::ptt::Ptt for JammedAndStuck {
    fn key(&mut self) -> anyhow::Result<()> {
        Err(anyhow::anyhow!("the relay is jammed"))
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        Err(anyhow::anyhow!("the relay is stuck"))
    }
}

#[test]
fn a_radio_that_fails_to_key_and_then_to_unkey_is_reported_keyed_and_stays_muted() {
    let (output, _input) = twaudio::backend::loopback_pair(16);
    let mut transmitter = on_a_clear_channel(output);
    transmitter.ptt = Box::new(JammedAndStuck);
    assert_eq!(
        transmitter.play(&[0.0; 4], "keying-test"),
        TxResult::Error("PTT key: the relay is jammed".into())
    );
    assert!(transmitter.ptt_active.load(Ordering::Relaxed));
    assert!(transmitter.dcd_muted.load(Ordering::Relaxed));
}

struct UnpluggedWhilePlaying(Option<Interface>);

impl AudioOutput for UnpluggedWhilePlaying {
    fn write(&mut self, buf: &[f32]) -> usize {
        if let Some(interface) = self.0.take() {
            assert!(interface.is_keyed());
            interface.unplug();
        }
        buf.len()
    }

    fn unplayed(&self) -> Duration {
        Duration::ZERO
    }
}

#[test]
fn a_channel_whose_ptt_port_went_while_keyed_reads_unkeyed_and_transmits_once_it_is_back() {
    let interface = Interface::default();
    let mut transmitter = on_a_clear_channel(UnpluggedWhilePlaying(Some(interface.clone())));
    transmitter.ptt = Box::new(interface.ptt());

    assert_eq!(transmitter.play(&[0.0; 4], "keying-test"), TxResult::Accepted);
    assert!(!transmitter.ptt_active.load(Ordering::Relaxed));
    assert!(!transmitter.dcd_muted.load(Ordering::Relaxed));

    assert_eq!(
        transmitter.play(&[0.0; 4], "keying-test"),
        TxResult::Error("PTT key: no such file".into())
    );
    assert!(!transmitter.ptt_active.load(Ordering::Relaxed));
    assert!(!transmitter.dcd_muted.load(Ordering::Relaxed));

    interface.plug_in();
    assert_eq!(transmitter.play(&[0.0; 4], "keying-test"), TxResult::Accepted);
    assert!(!interface.is_keyed());
}
