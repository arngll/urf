// SPDX-License-Identifier: ISC

use std::f32::consts::TAU;

use twl2::il2p::{FecLevelBit, TrailingCrc};
use twmodem::channel::receive::Receiver;
use twmodem::channel::{Modulation, Samples, Signal, Tx};
use twmodem::framing::{self, Framing};
use twmodem::nrzi::NrziEncoder;
use twmodem::pipeline::{PathSpec, afsk_single_path};
use twmodem::psk::Mode;
use twmodem::psk::coding::Code;
use twmodem::psk::differential::Map;

const SAMPLE_RATE: f32 = 48000.0;

const FRAME: &[u8] =
    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0Sent below the noise of an open squelch";

const OPEN_SQUELCH: f32 = 0.5;

fn noise(seed: u64, amplitude: f32, len: usize) -> Vec<f32> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            amplitude * ((state >> 40) as f32 / (1u64 << 23) as f32 - 1.0)
        })
        .collect()
}

fn frame(framing: Framing) -> Vec<bool> {
    framing::frame(FRAME, framing, FecLevelBit::Clear).unwrap()
}

fn burst(modulation: Modulation, framing: Framing) -> Vec<bool> {
    framing::burst(
        &framing::preamble(framing, modulation, None),
        &[frame(framing)],
        &framing::tail(framing, modulation, None),
    )
}

fn on_air(modulation: Modulation, sample_rate: f32, bits: &[bool], framing: Framing) -> Vec<f32> {
    match Tx::new(modulation, sample_rate).burst(bits, framing) {
        Signal::Real(samples) => samples,
        Signal::Iq(_) => panic!("only FSK is sent as real samples"),
    }
}

fn afsk_burst(sample_rate: f32) -> Vec<f32> {
    let afsk = Modulation::Afsk1200;
    on_air(afsk, sample_rate, &burst(afsk, Framing::Hdlc), Framing::Hdlc)
}

fn received(signal: &[f32], amplitude: f32, residual_noise: f32) -> Vec<f32> {
    signal
        .iter()
        .zip(noise(101, residual_noise, signal.len()))
        .map(|(sample, noise)| amplitude * sample + noise)
        .collect()
}

#[derive(Debug, PartialEq)]
struct Detection {
    asserted_within: bool,
    held_to_the_end: bool,
    released_within: bool,
}

const DETECTED: Detection =
    Detection { asserted_within: true, held_to_the_end: true, released_within: true };

struct Limits {
    samples_per_bit: usize,
    assert_bits: usize,
}

const RELEASE_BITS: usize = 24;

fn detects_after_each_bit(
    receiver: &mut Receiver,
    samples: &[f32],
    samples_per_bit: usize,
) -> Vec<bool> {
    samples
        .chunks(samples_per_bit)
        .map(|bit| {
            receiver.process(Samples::Real(bit));
            receiver.detects_data()
        })
        .collect()
}

fn detection_between_noise(
    mut receiver: Receiver,
    signal: &[f32],
    Limits { samples_per_bit, assert_bits }: Limits,
) -> Detection {
    let before = noise(1, OPEN_SQUELCH, 1200 * samples_per_bit);
    let after = noise(201, OPEN_SQUELCH, 100 * samples_per_bit);
    let clear = detects_after_each_bit(&mut receiver, &before, samples_per_bit);
    assert!(!clear.contains(&true), "noise is not data");
    let during = detects_after_each_bit(&mut receiver, signal, samples_per_bit);
    let after = detects_after_each_bit(&mut receiver, &after, samples_per_bit);
    let asserted = during.iter().position(|&data| data).unwrap_or(during.len());
    Detection {
        asserted_within: asserted < assert_bits,
        held_to_the_end: !during[asserted..].contains(&false),
        released_within: !after[RELEASE_BITS..].contains(&true),
    }
}

fn afsk_receiver(sample_rate: f32) -> Receiver {
    Receiver::new(Modulation::Afsk1200, sample_rate, &[Framing::Hdlc])
}

const AFSK_LIMITS: Limits = Limits { samples_per_bit: 40, assert_bits: 72 };

#[test]
fn afsk_is_data_from_the_ninth_flag_until_the_noise_returns() {
    let signal = received(&afsk_burst(SAMPLE_RATE), 0.25, 0.1);
    assert_eq!(detection_between_noise(afsk_receiver(SAMPLE_RATE), &signal, AFSK_LIMITS), DETECTED);
}

#[test]
fn afsk_4_db_above_the_noise_that_remains_is_data_from_the_ninth_flag() {
    let signal = received(&afsk_burst(SAMPLE_RATE), 0.25, 0.2);
    assert_eq!(detection_between_noise(afsk_receiver(SAMPLE_RATE), &signal, AFSK_LIMITS), DETECTED);
}

#[test]
fn afsk_is_data_at_44100_samples_a_second() {
    let signal = received(&afsk_burst(44100.0), 0.25, 0.1);
    let limits = Limits { samples_per_bit: 37, assert_bits: 72 };
    assert_eq!(detection_between_noise(afsk_receiver(44100.0), &signal, limits), DETECTED);
}

fn a_path_that_slices_off_center() -> PathSpec {
    let mut path = afsk_single_path(SAMPLE_RATE);
    path.corr.window_len = 6;
    path
}

#[test]
fn afsk_is_data_whatever_paths_decode_it() {
    let receiver =
        Receiver::afsk(&[a_path_that_slices_off_center()], SAMPLE_RATE, &[Framing::Hdlc]);
    let signal = received(&afsk_burst(SAMPLE_RATE), 0.25, 0.1);
    assert_eq!(detection_between_noise(receiver, &signal, AFSK_LIMITS), DETECTED);
}

fn afsk_burst_with_space_over_mark(db: f32) -> Vec<f32> {
    let half = 10f32.powf(db / 40.0);
    let mut nrzi = NrziEncoder::new();
    let mut phase = 0.0f32;
    let mut samples = Vec::new();
    for bit in burst(Modulation::Afsk1200, Framing::Hdlc) {
        let (tone, amplitude) =
            if nrzi.encode(bit) { (1200.0, 1.0 / half) } else { (2200.0, half) };
        for _ in 0..40 {
            samples.push(amplitude * phase.sin());
            phase = (phase + TAU * tone / SAMPLE_RATE) % TAU;
        }
    }
    samples
}

#[test]
fn afsk_whose_space_tone_is_6_db_weaker_is_data() {
    let signal = received(&afsk_burst_with_space_over_mark(-6.0), 0.25, 0.1);
    assert_eq!(detection_between_noise(afsk_receiver(SAMPLE_RATE), &signal, AFSK_LIMITS), DETECTED);
}

#[test]
fn afsk_whose_space_tone_is_6_db_stronger_is_data() {
    let signal = received(&afsk_burst_with_space_over_mark(6.0), 0.25, 0.1);
    assert_eq!(detection_between_noise(afsk_receiver(SAMPLE_RATE), &signal, AFSK_LIMITS), DETECTED);
}

#[test]
fn a_frame_already_under_way_is_data_within_32_bits() {
    let whole = on_air(Modulation::Afsk1200, SAMPLE_RATE, &frame(Framing::Hdlc), Framing::Hdlc);
    let signal = received(&whole[40 * 40..], 0.25, 0.1);
    let limits = Limits { samples_per_bit: 40, assert_bits: 32 };
    assert_eq!(detection_between_noise(afsk_receiver(SAMPLE_RATE), &signal, limits), DETECTED);
}

#[test]
fn an_il2p_preamble_is_data_within_24_bits() {
    let il2p = Framing::Il2p(TrailingCrc::Absent);
    let preamble = framing::preamble(il2p, Modulation::Afsk1200, None);
    let signal = received(&on_air(Modulation::Afsk1200, SAMPLE_RATE, &preamble, il2p), 0.25, 0.1);
    let receiver = Receiver::new(Modulation::Afsk1200, SAMPLE_RATE, &[il2p]);
    let limits = Limits { samples_per_bit: 40, assert_bits: 24 };
    assert_eq!(detection_between_noise(receiver, &signal, limits), DETECTED);
}

#[test]
fn g3ruh_is_data_within_60_bits() {
    let g3ruh = Modulation::G3ruh9600;
    let bits = burst(g3ruh, Framing::Hdlc);
    let signal = received(&on_air(g3ruh, SAMPLE_RATE, &bits, Framing::Hdlc), 0.3, 0.03);
    let receiver = Receiver::new(g3ruh, SAMPLE_RATE, &[Framing::Hdlc]);
    let limits = Limits { samples_per_bit: 5, assert_bits: 60 };
    assert_eq!(detection_between_noise(receiver, &signal, limits), DETECTED);
}

fn assert_a_minute_of_noise_is_never_data(seed: u64) {
    let mut receiver =
        Receiver::afsk(&[afsk_single_path(SAMPLE_RATE)], SAMPLE_RATE, &[Framing::Hdlc]);
    let minute = noise(seed, 1.0, 60 * SAMPLE_RATE as usize);
    let heard = detects_after_each_bit(&mut receiver, &minute, 40);
    assert_eq!(heard.len(), 72_000);
    assert_eq!(heard.iter().position(|&data| data), None);
}

#[test]
fn a_minute_of_noise_from_seed_1_is_never_data() {
    assert_a_minute_of_noise_is_never_data(1);
}

#[test]
fn a_minute_of_noise_from_seed_2_is_never_data() {
    assert_a_minute_of_noise_is_never_data(2);
}

#[test]
fn a_minute_of_noise_from_seed_3_is_never_data() {
    assert_a_minute_of_noise_is_never_data(3);
}

#[test]
fn ten_seconds_of_noise_are_never_g3ruh() {
    let mut receiver = Receiver::new(Modulation::G3ruh9600, SAMPLE_RATE, &[Framing::Hdlc]);
    let samples = noise(2, 1.0, 10 * SAMPLE_RATE as usize);
    let heard = detects_after_each_bit(&mut receiver, &samples, 5);
    assert_eq!(heard.iter().position(|&data| data), None);
}

#[test]
fn a_steady_tone_is_not_data() {
    let tone: Vec<f32> =
        (0..48000).map(|i| 0.5 * (TAU * 1000.0 * i as f32 / SAMPLE_RATE).sin()).collect();
    let heard = detects_after_each_bit(&mut afsk_receiver(SAMPLE_RATE), &tone, 40);
    assert_eq!(heard.iter().position(|&data| data), None);
}

#[test]
fn data_ends_with_the_signal_when_silence_follows_it() {
    let mut receiver = afsk_receiver(SAMPLE_RATE);
    let during = detects_after_each_bit(&mut receiver, &afsk_burst(SAMPLE_RATE), 40);
    assert_eq!(during.last(), Some(&true));
    let after = detects_after_each_bit(&mut receiver, &[0.0; 100 * 40], 40);
    assert!(!after[RELEASE_BITS..].contains(&true));
}

#[test]
fn a_receiver_told_to_forget_what_it_heard_detects_data_again_only_from_new_transitions() {
    let mut receiver = afsk_receiver(SAMPLE_RATE);
    let signal = afsk_burst(SAMPLE_RATE);
    let (first, rest) = signal.split_at(100 * 40);
    assert_eq!(detects_after_each_bit(&mut receiver, first, 40).last(), Some(&true));
    receiver.forget_transitions();
    assert!(!receiver.detects_data());
    let again = detects_after_each_bit(&mut receiver, rest, 40);
    let asserted = again.iter().position(|&data| data);
    assert!(asserted.is_some_and(|bit| (56..72).contains(&bit)), "{asserted:?}");
}

#[test]
fn psk_receivers_do_not_detect_data() {
    let psk = Modulation::Psk {
        mode: Mode::Qpsk,
        symbol_rate: 1600.0,
        rrc_alpha: 0.25,
        coding: Code::None,
    };
    let differential =
        Modulation::Differential { map: Map::Bpsk, symbol_rate: 1200.0, rrc_alpha: 0.9 };
    for (modulation, framing) in
        [(psk, Framing::Hdlc), (differential, Framing::Il2p(TrailingCrc::Present))]
    {
        let signal = Tx::new(modulation, SAMPLE_RATE).burst(&burst(modulation, framing), framing);
        let mut receiver = Receiver::new(modulation, SAMPLE_RATE, &[framing]);
        for samples in signal.chunks(1024) {
            receiver.process(samples);
            assert!(!receiver.detects_data());
        }
    }
}
