// SPDX-License-Identifier: ISC

use std::f32::consts::TAU;
use std::ops::Range;

use super::*;
use crate::dcd::DcdTracker;
use crate::signal_meter::SignalMeter;
use crate::signal_meter::tests::noise;
use twmodem::channel::{Modulation, Signal, Tx};
use twmodem::pipeline::afsk_single_path;

const SAMPLE_RATE: f32 = 48000.0;
const HOLD_MS: f64 = 50.0;

const OPEN_SQUELCH: f32 = 0.5;
const QUIET_SQUELCH: f32 = 0.005;

const LEAD: usize = 94;
const BURST: usize = 30;
const FRAME: &[u8] =
    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0Sent below the noise of an open squelch";

fn chunks_of_noise(seed: u64, amplitude: f32, chunks: usize) -> Vec<f32> {
    noise(seed, amplitude, chunks * CHUNK_SIZE)
}

fn frames(count: usize, amplitude: f32) -> Vec<f32> {
    let (framing, modulation) = (config::Framing::Hdlc, Modulation::Afsk1200);
    let frame = twmodem::framing::frame(FRAME, framing, config::FecLevelBit::Clear).unwrap();
    let bits = twmodem::framing::burst(
        &twmodem::framing::preamble(framing, modulation, None),
        &vec![frame; count],
        &twmodem::framing::tail(framing, modulation, None),
    );
    let Signal::Real(samples) = Tx::new(modulation, SAMPLE_RATE).burst(&bits, framing) else {
        panic!("AFSK is sent as real samples");
    };
    samples.iter().map(|sample| amplitude * sample).collect()
}

fn with_noise(signal: &[f32], seed: u64, amplitude: f32) -> Vec<f32> {
    signal
        .iter()
        .zip(noise(seed, amplitude, signal.len()))
        .map(|(sample, noise)| sample + noise)
        .collect()
}

#[derive(Debug, PartialEq)]
struct Heard {
    busy: Vec<Range<usize>>,
    data: Vec<Range<usize>>,
}

fn only(range: Range<usize>) -> Vec<Range<usize>> {
    std::iter::once(range).collect()
}

fn ranges(states: &[bool]) -> Vec<Range<usize>> {
    let mut end = 0;
    states
        .chunk_by(|a, b| a == b)
        .filter_map(|same| {
            let start = end;
            end += same.len();
            same[0].then_some(start..end)
        })
        .collect()
}

fn hear(mut receiver: Receiver, samples: &[f32]) -> Heard {
    let mut meter = SignalMeter::new(SAMPLE_RATE);
    let mut dcd = DcdTracker::new(HOLD_MS, SAMPLE_RATE);
    let (busy, data): (Vec<bool>, Vec<bool>) = samples
        .chunks(CHUNK_SIZE)
        .map(|chunk| {
            meter.process_with_dcd(chunk, receiver.detects_data(), Some(&mut dcd));
            receiver.process(Samples::Real(chunk));
            (dcd.is_active(), receiver.detects_data())
        })
        .unzip();
    Heard { busy: ranges(&busy), data: ranges(&data) }
}

fn afsk() -> Receiver {
    Receiver::new(Modulation::Afsk1200, SAMPLE_RATE, &[config::Framing::Hdlc])
}

fn a_second_of_a_tone() -> Vec<f32> {
    (0..48 * CHUNK_SIZE).map(|i| 0.5 * (TAU * 1000.0 * i as f32 / SAMPLE_RATE).sin()).collect()
}

fn three_seconds_of_voice() -> Vec<f32> {
    (0..144 * CHUNK_SIZE)
        .map(|i| {
            let turn = |hz: f32| (TAU * hz * i as f32 / SAMPLE_RATE).sin();
            let syllable = 0.6 + 0.4 * turn(4.0);
            0.2 * syllable * (turn(600.0) + 0.5 * turn(1300.0) + 0.3 * turn(2400.0))
        })
        .collect()
}

fn assert_a_frame_below_the_noise_is_busy(seed: u64) {
    let frame = frames(1, 0.25);
    assert_eq!(frame.len(), BURST * CHUNK_SIZE);
    let heard = hear(
        afsk(),
        &[
            chunks_of_noise(seed, OPEN_SQUELCH, LEAD),
            with_noise(&frame, seed + 1, 0.1),
            chunks_of_noise(seed + 2, OPEN_SQUELCH, 48),
        ]
        .concat(),
    );
    let end = LEAD + BURST;
    assert_eq!(heard, Heard { busy: only(LEAD + 3..end + 3), data: only(LEAD + 2..end) });
}

#[test]
fn a_frame_below_the_noise_of_an_open_squelch_is_busy_after_64_ms_until_64_ms_after_it() {
    assert_a_frame_below_the_noise_is_busy(1);
}

#[test]
fn a_frame_below_the_noise_from_seed_11_is_busy() {
    assert_a_frame_below_the_noise_is_busy(11);
}

#[test]
fn a_frame_below_the_noise_from_seed_21_is_busy() {
    assert_a_frame_below_the_noise_is_busy(21);
}

#[test]
fn the_noise_that_returns_after_two_seconds_of_quiet_frames_is_not_busy() {
    let samples = [
        chunks_of_noise(4, OPEN_SQUELCH, LEAD),
        with_noise(&frames(5, 0.02), 5, 0.004),
        chunks_of_noise(6, OPEN_SQUELCH, 94),
    ]
    .concat();
    assert_eq!(hear(afsk(), &samples).busy, only(LEAD + 3..201));
}

fn assert_a_minute_of_noise_is_never_busy(seed: u64) {
    let receiver =
        Receiver::afsk(&[afsk_single_path(SAMPLE_RATE)], SAMPLE_RATE, &[config::Framing::Hdlc]);
    let heard = hear(receiver, &noise(seed, 1.0, 60 * SAMPLE_RATE as usize));
    assert_eq!(heard, Heard { busy: vec![], data: vec![] });
}

#[test]
fn a_minute_of_noise_from_seed_1_is_never_busy() {
    assert_a_minute_of_noise_is_never_busy(1);
}

#[test]
fn a_minute_of_noise_from_seed_4_is_never_busy() {
    assert_a_minute_of_noise_is_never_busy(4);
}

#[test]
fn a_minute_of_noise_from_seed_5_is_never_busy() {
    assert_a_minute_of_noise_is_never_busy(5);
}

#[test]
fn a_frame_from_a_closed_squelch_is_busy_from_its_first_chunk() {
    let samples =
        [vec![0.0; LEAD * CHUNK_SIZE], frames(1, 0.5), vec![0.0; 47 * CHUNK_SIZE]].concat();
    assert_eq!(hear(afsk(), &samples).busy, only(LEAD..131));
}

#[test]
fn a_tone_above_the_noise_floor_is_busy_and_is_not_data() {
    let samples = [
        chunks_of_noise(7, QUIET_SQUELCH, LEAD),
        a_second_of_a_tone(),
        chunks_of_noise(8, QUIET_SQUELCH, 47),
    ]
    .concat();
    assert_eq!(hear(afsk(), &samples), Heard { busy: only(LEAD..145), data: vec![] });
}

#[test]
fn voice_above_the_noise_floor_is_busy_and_is_not_data() {
    let samples = [
        chunks_of_noise(7, QUIET_SQUELCH, LEAD),
        three_seconds_of_voice(),
        chunks_of_noise(8, QUIET_SQUELCH, 47),
    ]
    .concat();
    assert_eq!(hear(afsk(), &samples), Heard { busy: only(LEAD..241), data: vec![] });
}

struct Keyed {
    recording: Recording,
    position: usize,
    transmission: Range<usize>,
    muted: Arc<AtomicBool>,
}

impl AudioInput for Keyed {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        self.muted.store(self.transmission.contains(&self.position), Ordering::Release);
        let count = self.recording.read(buf);
        self.position += count;
        count
    }
}

fn edges_and_frames(samples: Vec<f32>, transmission: Range<usize>) -> (Vec<bool>, Vec<Bytes>) {
    let shutdown = Arc::new(AtomicBool::new(false));
    let muted = Arc::new(AtomicBool::new(false));
    let telemetry = Arc::new(Mutex::new(ChannelTelemetry::new()));
    let (dcd_tx, mut dcd_rx) = broadcast::channel::<modem_api::DcdEvent>(64);
    let (frame_tx, mut frame_rx) = broadcast::channel(16);
    let (reader_end, demodulator_end) = demodulator_link(0);
    let input = Keyed {
        recording: Recording { samples, shutdown: shutdown.clone() },
        position: 0,
        transmission,
        muted: muted.clone(),
    };
    std::thread::scope(|scope| {
        let telemetry = &telemetry;
        scope.spawn(move || {
            run_channel(
                &receiving(MONO, &[config::Framing::Hdlc]),
                &config::ModulationConfig::Afsk1200(vec![]),
                &demodulator_end,
                frame_tx,
                telemetry,
            );
        });
        run_reader(
            "test-data",
            MONO,
            card(input),
            &mut SystemClock,
            telemetry,
            &AtomicBool::new(false),
            &dcd_tx,
            &[reader_end],
            &shutdown,
            HOLD_MS,
            Some(muted),
        )
        .unwrap();
    });
    let edges = std::iter::from_fn(|| dcd_rx.try_recv().ok());
    let frames = std::iter::from_fn(|| frame_rx.try_recv().ok());
    (edges.map(|event| event.carrier_detected).collect(), frames.map(|f| f.payload).collect())
}

fn a_frame_below_the_noise() -> Vec<f32> {
    [
        chunks_of_noise(1, OPEN_SQUELCH, LEAD),
        with_noise(&frames(1, 0.25), 2, 0.1),
        chunks_of_noise(3, OPEN_SQUELCH, 48),
    ]
    .concat()
}

#[test]
fn the_reader_reports_the_data_that_its_demodulator_hears_in_the_noise() {
    let (edges, frames) = edges_and_frames(a_frame_below_the_noise(), 0..0);
    assert_eq!(edges, [true, false]);
    assert_eq!(frames, [Bytes::from_static(FRAME)]);
}

#[test]
fn the_channels_own_data_does_not_keep_it_busy_when_the_transmission_ends() {
    let transmission = LEAD * CHUNK_SIZE..(LEAD + BURST) * CHUNK_SIZE;
    let (edges, frames) = edges_and_frames(a_frame_below_the_noise(), transmission);
    assert_eq!(edges, Vec::<bool>::new());
    assert_eq!(frames, [Bytes::from_static(FRAME)]);
}
