// SPDX-License-Identifier: ISC

//! Loom models of a channel's TX thread and the threads that read its
//! state.  The reader sets carrier detect, and mutes it when the mute flag
//! is set.  The service reports the PTT flag.  The models explore every
//! interleaving of these threads.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use loom::sync::atomic::AtomicUsize;

use super::*;
use crate::channel_access::Persistence;

// Every thread that a model checks is one that the model spawns.  Loom 0.7
// interleaves the model's main thread with the others only after the main
// thread's first access, so a check made there would miss interleavings.

/// A simulated radio, which records whether it is keyed and how many times
/// it has been keyed.  Keying uses release ordering, so a thread that sees
/// the radio keyed also sees everything that the TX thread did before it.
#[derive(Clone)]
struct Radio {
    keyed: Arc<AtomicBool>,
    keyings: Arc<AtomicUsize>,
}

impl Radio {
    fn new() -> Self {
        Self { keyed: Arc::new(AtomicBool::new(false)), keyings: Arc::new(AtomicUsize::new(0)) }
    }
}

impl crate::ptt::Ptt for Radio {
    fn key(&mut self) -> anyhow::Result<()> {
        self.keyings.fetch_add(1, Ordering::Relaxed);
        self.keyed.store(true, Ordering::Release);
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        self.keyed.store(false, Ordering::Release);
        Ok(())
    }
}

/// A clock that advances only when the TX thread sleeps.  Sleeping also
/// lets the model run the other threads.
struct Clock {
    start: Instant,
    elapsed: Duration,
}

impl super::Clock for Clock {
    fn now(&self) -> Instant {
        self.start + self.elapsed
    }

    fn sleep(&mut self, duration: Duration) {
        self.elapsed += duration;
        loom::thread::yield_now();
    }
}

/// An audio output that plays everything immediately.
struct Speaker;

impl AudioOutput for Speaker {
    fn write(&mut self, buf: &[f32]) -> usize {
        buf.len()
    }

    fn unplayed(&self) -> Duration {
        Duration::ZERO
    }
}

/// Returns a half-duplex transmitter for `radio`.  Its random draw is
/// always 0, so it keys as soon as the channel is clear.
fn transmitter(
    radio: &Radio,
    dcd: &Arc<AtomicBool>,
    dcd_muted: &Arc<AtomicBool>,
    ptt_active: &Arc<AtomicBool>,
) -> Transmitter {
    Transmitter {
        access: Access { persistence: Persistence(255), ..Access::default() },
        dcd: Arc::clone(dcd),
        dcd_muted: Arc::clone(dcd_muted),
        clock: Box::new(Clock { start: Instant::now(), elapsed: Duration::ZERO }),
        draw: Box::new(|| 0),
        output: Output::new(Box::new(Speaker)),
        ptt: Box::new(radio.clone()),
        ptt_active: Arc::clone(ptt_active),
        stop: Stop::default(),
    }
}

/// Spawns a thread that stands for the reader.  It reads the mute flag, as
/// `run_reader` does, between two reads of the radio's state.  If the radio
/// is keyed at both, the flag must have been set in between.
fn watch(radio: &Radio, dcd_muted: &Arc<AtomicBool>) -> loom::thread::JoinHandle<()> {
    let (radio, dcd_muted) = (radio.clone(), Arc::clone(dcd_muted));
    loom::thread::spawn(move || {
        let before = radio.keyed.load(Ordering::Acquire);
        let muted = dcd_muted.load(Ordering::Acquire);
        let after = radio.keyed.load(Ordering::Acquire);
        assert!(muted || !(before && after), "the radio is keyed while carrier detect listens");
    })
}

/// Spawns a thread that stands for the service.  It reads the radio's state
/// between two reads of the PTT flag, which `GetChannelStats` reports.  If
/// the flag is set at both, the radio must have been keyed in between.
fn report(radio: &Radio, ptt_active: &Arc<AtomicBool>) -> loom::thread::JoinHandle<()> {
    let (radio, ptt_active) = (radio.clone(), Arc::clone(ptt_active));
    loom::thread::spawn(move || {
        let before = ptt_active.load(Ordering::Acquire);
        let keyed = radio.keyed.load(Ordering::Acquire);
        let after = ptt_active.load(Ordering::Acquire);
        assert!(keyed || !(before && after), "PTT is reported on while the radio is unkeyed");
    })
}

/// Runs a TX thread that sends one short frame with `transmitter`.
fn play(mut transmitter: Transmitter) -> crate::tx::TxResult {
    loom::thread::spawn(move || transmitter.play(&[0.0; 4], "loom")).join().expect("the TX thread")
}

const FRAME: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0loom";

/// Returns a request to send a frame with `modulation`, and the receiver
/// for its result.
fn request(
    modulation: Modulation,
) -> (TxRequest, tokio::sync::oneshot::Receiver<crate::tx::TxResult>) {
    let (reply, answer) = tokio::sync::oneshot::channel();
    let request = TxRequest {
        payload: bytes::Bytes::from_static(FRAME),
        framing: config::Framing::Hdlc,
        modulation,
        skip_persistence: false,
        deadline: None,
        reply,
    };
    (request, answer)
}

/// The reader never hears its own transmitter, because carrier detect is
/// muted from before the radio keys until after it unkeys.
#[test]
fn carrier_detect_is_muted_whenever_the_radio_is_keyed() {
    loom::model(|| {
        let radio = Radio::new();
        let dcd = Arc::new(AtomicBool::new(false));
        let dcd_muted = Arc::new(AtomicBool::new(false));
        let ptt_active = Arc::new(AtomicBool::new(false));
        let reader = watch(&radio, &dcd_muted);
        let result = play(transmitter(&radio, &dcd, &dcd_muted, &ptt_active));
        reader.join().expect("the reader");
        assert_eq!(result, crate::tx::TxResult::Accepted);
    });
}

/// The service reports PTT on only while the radio is keyed, because the
/// flag is set after the radio keys and cleared before it unkeys.
#[test]
fn ptt_is_reported_on_only_while_the_radio_is_keyed() {
    loom::model(|| {
        let radio = Radio::new();
        let dcd = Arc::new(AtomicBool::new(false));
        let dcd_muted = Arc::new(AtomicBool::new(false));
        let ptt_active = Arc::new(AtomicBool::new(false));
        let service = report(&radio, &ptt_active);
        let result = play(transmitter(&radio, &dcd, &dcd_muted, &ptt_active));
        service.join().expect("the service");
        assert_eq!(result, crate::tx::TxResult::Accepted);
    });
}

/// The TX thread is given one frame that it can send and one that it
/// cannot.  It keys the radio once, for the first, and leaves it unkeyed
/// with PTT reported off.  The service reads the flag at the same time.
#[test]
fn the_radio_keys_once_per_burst_and_is_always_released() {
    loom::model(|| {
        let radio = Radio::new();
        let dcd = Arc::new(AtomicBool::new(false));
        let dcd_muted = Arc::new(AtomicBool::new(false));
        let ptt_active = Arc::new(AtomicBool::new(false));
        let (requests, queue) = std::sync::mpsc::channel();
        let (unsendable, refused) = request(Modulation::G3ruh9600);
        let (sendable, accepted) = request(Modulation::Afsk1200);
        requests.send(unsendable).expect("the queue");
        requests.send(sendable).expect("the queue");
        drop(requests);

        let service = report(&radio, &ptt_active);
        let transmitter = transmitter(&radio, &dcd, &dcd_muted, &ptt_active);
        loom::thread::spawn(move || {
            run_tx(
                &Transmitting {
                    channel_id: "loom".into(),
                    modulations: vec![ModulationConfig::Afsk1200(vec![])],
                    stream: StreamConfig {
                        sample_rate: 48000,
                        channels: twaudio::backend::Channels::Mono,
                    },
                    tx_delay: None,
                    tx_tail: None,
                    il2p_fec_level_bit: config::FecLevelBit::Clear,
                },
                transmitter,
                &queue,
            );
        })
        .join()
        .expect("the TX thread");
        service.join().expect("the service");

        assert_eq!(radio.keyings.load(Ordering::Relaxed), 1);
        assert!(!radio.keyed.load(Ordering::Relaxed));
        assert!(!ptt_active.load(Ordering::Relaxed));
        assert!(!dcd_muted.load(Ordering::Relaxed));
        assert!(matches!(refused.blocking_recv(), Ok(crate::tx::TxResult::Error(_))));
        assert_eq!(accepted.blocking_recv(), Ok(crate::tx::TxResult::Accepted));
    });
}

/// A transmitter that is waiting for a carrier to drop keys exactly once,
/// after the reader has seen the carrier drop, in every interleaving of the
/// two threads.
#[test]
fn a_transmitter_deferring_to_a_carrier_keys_once_it_drops() {
    loom::model(|| {
        let radio = Radio::new();
        let dcd = Arc::new(AtomicBool::new(true));
        let dcd_muted = Arc::new(AtomicBool::new(false));
        let ptt_active = Arc::new(AtomicBool::new(false));
        let reader = {
            let dcd = Arc::clone(&dcd);
            loom::thread::spawn(move || dcd.store(false, Ordering::Relaxed))
        };
        let mut transmitter = transmitter(&radio, &dcd, &dcd_muted, &ptt_active);
        let result = {
            let dcd = Arc::clone(&dcd);
            loom::thread::spawn(move || {
                transmitter.wait_for_clear_channel("loom", transmitter.access.persistence, None);
                assert!(!dcd.load(Ordering::Relaxed), "keyed over a carrier");
                transmitter.play(&[0.0; 4], "loom")
            })
        }
        .join()
        .expect("the TX thread");
        reader.join().expect("the reader");
        assert_eq!(result, crate::tx::TxResult::Accepted);
        assert_eq!(radio.keyings.load(Ordering::Relaxed), 1);
        assert!(!radio.keyed.load(Ordering::Relaxed));
    });
}
