// SPDX-License-Identifier: ISC

//! Every interleaving of a channel's TX thread with the threads that
//! read its keying and carrier state: the reader, which sets carrier
//! detect and mutes it by the mute flag, and the service, which reports
//! the PTT flag.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use loom::sync::atomic::AtomicUsize;

use super::*;
use crate::channel_access::Persistence;

// Every thread the model checks runs on a thread of its own: loom 0.7
// interleaves the model's main thread with the others only after its
// first access, so a check made there misses interleavings.

/// The radio as the air sees it: keyed or not, and how many times it
/// has been keyed.  Keying publishes everything the TX thread did
/// before it, as the transmitter going on the air would.
#[derive(Clone)]
struct Radio {
    keyed: Arc<AtomicBool>,
    keyings: Arc<AtomicUsize>,
}

impl Radio {
    fn new() -> Self {
        Self {
            keyed: Arc::new(AtomicBool::new(false)),
            keyings: Arc::new(AtomicUsize::new(0)),
        }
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

/// A clock that only moves when the TX thread waits, and lets the
/// model run the other threads when it does.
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

/// An output that plays what it is given at once.
struct Speaker;

impl AudioOutput for Speaker {
    fn write(&mut self, buf: &[f32]) -> usize {
        buf.len()
    }

    fn unplayed(&self) -> Duration {
        Duration::ZERO
    }
}

/// A half-duplex transmitter keying `radio` that always draws to send
/// once the channel is clear.
fn transmitter(
    radio: &Radio,
    dcd: &Arc<AtomicBool>,
    dcd_muted: &Arc<AtomicBool>,
    ptt_active: &Arc<AtomicBool>,
) -> Transmitter {
    Transmitter {
        access: Access {
            persistence: Persistence(255),
            slot_time: Duration::from_millis(100),
            duplex: Duplex::Half,
        },
        dcd: Arc::clone(dcd),
        dcd_muted: Arc::clone(dcd_muted),
        clock: Box::new(Clock {
            start: Instant::now(),
            elapsed: Duration::ZERO,
        }),
        draw: Box::new(|| 0),
        audio: Box::new(Speaker),
        ptt: Box::new(radio.clone()),
        ptt_active: Arc::clone(ptt_active),
    }
}

/// The reader, reading the flag it mutes carrier detect by, as
/// `run_reader` does, between two looks at the radio: when the radio
/// is keyed at both, the flag between them is set.
fn watch(radio: &Radio, dcd_muted: &Arc<AtomicBool>) -> loom::thread::JoinHandle<()> {
    let (radio, dcd_muted) = (radio.clone(), Arc::clone(dcd_muted));
    loom::thread::spawn(move || {
        let before = radio.keyed.load(Ordering::Acquire);
        let muted = dcd_muted.load(Ordering::Acquire);
        let after = radio.keyed.load(Ordering::Acquire);
        assert!(
            muted || !(before && after),
            "the radio is keyed while carrier detect listens"
        );
    })
}

/// The service, reading the PTT flag it reports, as `GetChannelStats`
/// does, between two looks at the radio: when the flag is set at both,
/// the radio between them is keyed.
fn report(radio: &Radio, ptt_active: &Arc<AtomicBool>) -> loom::thread::JoinHandle<()> {
    let (radio, ptt_active) = (radio.clone(), Arc::clone(ptt_active));
    loom::thread::spawn(move || {
        let before = ptt_active.load(Ordering::Acquire);
        let keyed = radio.keyed.load(Ordering::Acquire);
        let after = ptt_active.load(Ordering::Acquire);
        assert!(
            keyed || !(before && after),
            "PTT is reported on while the radio is unkeyed"
        );
    })
}

/// The TX thread, keying `transmitter` for one short frame.
fn play(mut transmitter: Transmitter) -> crate::tx::TxResult {
    loom::thread::spawn(move || transmitter.play(&[0.0; 4], "loom"))
        .join()
        .expect("the TX thread")
}

const FRAME: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0loom";

/// A frame for `modulation`, and where its answer arrives.
fn request(
    modulation: Modulation,
) -> (
    TxRequest,
    tokio::sync::oneshot::Receiver<crate::tx::TxResult>,
) {
    let (reply, answer) = tokio::sync::oneshot::channel();
    let request = TxRequest {
        payload: bytes::Bytes::from_static(FRAME),
        framing: config::Framing::Hdlc,
        modulation,
        reply,
    };
    (request, answer)
}

/// The reader never hears its own transmitter: carrier detect is
/// muted before the radio keys and until after it unkeys.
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

/// The service reports PTT on only while the radio is keyed: the flag
/// is set once the radio has keyed and cleared before it unkeys.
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

/// A TX thread given one frame it can send and one it cannot keys
/// the radio once, for the frame, and leaves it released with PTT
/// reported off, while the service looks on.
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
                Transmitting {
                    channel_id: "loom".into(),
                    modulations: vec![ModulationConfig::Afsk1200(vec![])],
                    sample_rate: 48000,
                    tx_delay: None,
                    tx_tail: None,
                },
                transmitter,
                queue,
            );
        })
        .join()
        .expect("the TX thread");
        service.join().expect("the service");

        assert_eq!(radio.keyings.load(Ordering::Relaxed), 1);
        assert!(!radio.keyed.load(Ordering::Relaxed));
        assert!(!ptt_active.load(Ordering::Relaxed));
        assert!(!dcd_muted.load(Ordering::Relaxed));
        assert!(matches!(
            refused.blocking_recv(),
            Ok(crate::tx::TxResult::Error(_))
        ));
        assert_eq!(accepted.blocking_recv(), Ok(crate::tx::TxResult::Accepted));
    });
}

/// A transmitter deferring to a carrier keys exactly once, after the
/// reader sees the carrier drop, however the two threads interleave.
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
                transmitter.wait_for_clear_channel();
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
