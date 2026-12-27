// SPDX-License-Identifier: ISC

use std::ops::Range;
use std::time::Duration;

use proptest::prelude::*;
use twl2::il2p::{FecLevelBit, TrailingCrc};
use twmodem::channel::receive::{self, Event, Receiver, Receptions};
use twmodem::channel::{Modulation, Samples, Signal, Tx};
use twmodem::framing::{self, Framing};
use twmodem::iq::Iq;
use twmodem::pipeline::afsk_diversity_specs;
use twmodem::psk::Mode;
use twmodem::psk::coding::Code;
use twmodem::psk::differential::Map;

const SAMPLE_RATE: f32 = 48000.0;

const FRAME: &[u8] =
    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0One receiver for every modulation.";

const UA: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\xe1\x73";

const SABM: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\xe0\x9c\x60\x86\x82\x98\x98\x61\x3f";

const RECEIVE_READY: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\xe0\x9c\x60\x86\x82\x98\x98\x61\x41";

const DATA: &[u8] =
    b"\x82\xa0\xa4\xa6\x40\x40\xe0\x9c\x60\x86\x82\x98\x98\x61\x40\xf0sent again after T1";

struct Air {
    modulation: Modulation,
    tx: Tx,
    signal: Signal,
}

impl Air {
    fn new(modulation: Modulation, sample_rate: f32) -> Self {
        let signal = match modulation {
            Modulation::Afsk1200 | Modulation::G3ruh9600 => Signal::Real(Vec::new()),
            Modulation::Psk { .. } | Modulation::Differential { .. } => Signal::Iq(Vec::new()),
        };
        Self { modulation, tx: Tx::new(modulation, sample_rate), signal }
    }

    fn send(&mut self, framing: Framing, frame: &[u8], tx_delay: Option<Duration>) {
        self.key(framing, &[framing::frame(frame, framing, FecLevelBit::Clear).unwrap()], tx_delay);
    }

    fn key(&mut self, framing: Framing, frames: &[Vec<bool>], tx_delay: Option<Duration>) {
        let bits = framing::burst(
            &framing::preamble(framing, self.modulation, tx_delay),
            frames,
            &framing::tail(framing, self.modulation, None),
        );
        match (&mut self.signal, self.tx.burst(&bits, framing)) {
            (Signal::Real(signal), Signal::Real(burst)) => signal.extend(burst),
            (Signal::Iq(signal), Signal::Iq(burst)) => signal.extend(burst),
            _ => unreachable!("one modulation is always sent in the same domain"),
        }
    }

    fn silence(&mut self, samples: usize) {
        match &mut self.signal {
            Signal::Real(signal) => signal.resize(signal.len() + samples, 0.0),
            Signal::Iq(signal) => signal.resize(signal.len() + samples, Iq::default()),
        }
    }
}

/// Returns a burst of `FRAME` with `modulation`, followed by a second of
/// silence so that every receiver has time to finish decoding it.
fn burst(modulation: Modulation) -> Signal {
    sent(modulation, Framing::Hdlc, &[FRAME], 0)
}

fn sent(modulation: Modulation, framing: Framing, frames: &[&[u8]], gap: usize) -> Signal {
    let mut air = Air::new(modulation, SAMPLE_RATE);
    for frame in frames {
        air.send(framing, frame, None);
        air.silence(gap);
    }
    air.silence(SAMPLE_RATE as usize);
    air.signal
}

/// Returns the payloads that `receiver` decodes from `signal`, which it is
/// given 1024 samples at a time.  A receiver returns the frame once,
/// however many paths decode it.
fn decoded(receiver: &mut Receiver, signal: &Signal) -> Vec<Vec<u8>> {
    signal.chunks(1024).flat_map(|samples| payloads(receiver.process(samples))).collect()
}

fn payloads(events: Vec<Event>) -> Vec<Vec<u8>> {
    events
        .into_iter()
        .filter_map(|event| match event {
            Event::Decoded { payload, .. } => Some(payload.to_vec()),
            Event::Rejected(_) => None,
        })
        .collect()
}

const MODULATIONS: [Modulation; 3] = [
    Modulation::Afsk1200,
    Modulation::G3ruh9600,
    Modulation::Psk { mode: Mode::Qpsk, symbol_rate: 1600.0, rrc_alpha: 0.25, coding: Code::None },
];

#[test]
fn a_receiver_built_from_each_modulation_decodes_what_its_transmitter_sends() {
    for modulation in MODULATIONS {
        let mut receiver = Receiver::new(modulation, SAMPLE_RATE, &[Framing::Hdlc]);
        assert_eq!(decoded(&mut receiver, &burst(modulation)), [FRAME.to_vec()]);
    }
}

#[test]
fn an_afsk_receiver_over_its_own_paths_reports_once_what_the_transmitter_sends_once() {
    let mut receiver =
        Receiver::afsk(&afsk_diversity_specs(SAMPLE_RATE), SAMPLE_RATE, &[Framing::Hdlc]);
    assert_eq!(decoded(&mut receiver, &burst(Modulation::Afsk1200)), [FRAME.to_vec()]);
}

fn heard(modulation: Modulation, framings: &[Framing], signal: &Signal) -> Vec<Vec<u8>> {
    decoded(&mut Receiver::new(modulation, SAMPLE_RATE, framings), signal)
}

#[test]
fn a_frame_sent_again_after_a_second_of_silence_is_reported_again() {
    let signal = sent(Modulation::Afsk1200, Framing::Hdlc, &[DATA, DATA], 48000);
    assert_eq!(
        heard(Modulation::Afsk1200, &[Framing::Hdlc], &signal),
        [DATA.to_vec(), DATA.to_vec()]
    );
}

#[test]
fn a_frame_sent_again_directly_after_its_first_transmission_is_reported_again() {
    let signal = sent(Modulation::Afsk1200, Framing::Hdlc, &[UA, UA], 0);
    assert_eq!(heard(Modulation::Afsk1200, &[Framing::Hdlc], &signal), [UA.to_vec(), UA.to_vec()]);
}

#[test]
fn a_frame_sent_twice_in_one_burst_with_one_flag_between_is_reported_twice() {
    let first = framing::frame(UA, Framing::Hdlc, FecLevelBit::Clear).unwrap();
    let second = first[8..].to_vec();
    let mut air = Air::new(Modulation::Afsk1200, SAMPLE_RATE);
    air.key(Framing::Hdlc, &[first, second], None);
    air.silence(48000);
    assert_eq!(
        heard(Modulation::Afsk1200, &[Framing::Hdlc], &air.signal),
        [UA.to_vec(), UA.to_vec()]
    );
}

#[test]
fn the_ua_that_answers_a_disc_is_reported_after_the_same_ua_that_answered_the_sabm() {
    let signal = sent(Modulation::Afsk1200, Framing::Hdlc, &[UA, RECEIVE_READY, UA], 4800);
    assert_eq!(
        heard(Modulation::Afsk1200, &[Framing::Hdlc], &signal),
        [UA.to_vec(), RECEIVE_READY.to_vec(), UA.to_vec()]
    );
}

#[test]
fn a_recording_given_to_the_receiver_whole_is_reported_as_it_is_in_slices() {
    let signal = sent(Modulation::Afsk1200, Framing::Hdlc, &[UA, RECEIVE_READY, UA], 0);
    let Signal::Real(samples) = &signal else { unreachable!() };
    let mut receiver = Receiver::new(Modulation::Afsk1200, SAMPLE_RATE, &[Framing::Hdlc]);
    assert_eq!(
        payloads(receiver.process(Samples::Real(samples))),
        [UA.to_vec(), RECEIVE_READY.to_vec(), UA.to_vec()]
    );
}

fn receivers_with_one_path_each() -> [Receiver; 2] {
    let paths = afsk_diversity_specs(SAMPLE_RATE);
    [&paths[3], &paths[6]]
        .map(|path| Receiver::afsk(std::slice::from_ref(path), SAMPLE_RATE, &[Framing::Hdlc]))
}

fn heard_by_two_receivers(signal: &Signal) -> Vec<Vec<u8>> {
    let receptions = Receptions::default();
    let [mut first, mut second] =
        receivers_with_one_path_each().map(|receiver| receiver.sharing(receptions.clone()));
    let mut heard = Vec::new();
    for samples in signal.chunks(1024) {
        heard.extend(payloads(first.process(samples)));
        heard.extend(payloads(second.process(samples)));
    }
    heard
}

#[test]
fn a_transmission_that_two_receivers_of_a_channel_decode_is_reported_once() {
    let signal = burst(Modulation::Afsk1200);
    for mut alone in receivers_with_one_path_each() {
        assert_eq!(decoded(&mut alone, &signal), [FRAME.to_vec()]);
    }
    assert_eq!(heard_by_two_receivers(&signal), [FRAME.to_vec()]);
}

#[test]
fn a_frame_sent_twice_to_two_receivers_of_a_channel_is_reported_twice() {
    let signal = sent(Modulation::Afsk1200, Framing::Hdlc, &[UA, UA], 0);
    assert_eq!(heard_by_two_receivers(&signal), [UA.to_vec(), UA.to_vec()]);
}

const HDLC_AND_FX25: [Framing; 2] = [Framing::Hdlc, Framing::Fx25];

#[test]
fn an_fx25_transmission_that_the_hdlc_decoder_also_decodes_is_reported_once() {
    let signal = sent(Modulation::Afsk1200, Framing::Fx25, &[UA], 0);
    let Signal::Real(samples) = &signal else { unreachable!() };
    let mut path =
        receive::Afsk::new(&afsk_diversity_specs(SAMPLE_RATE)[..1], SAMPLE_RATE, &HDLC_AND_FX25);
    let decoders: Vec<Framing> = path
        .process(samples)
        .into_iter()
        .filter_map(|event| match event {
            Event::Decoded { framing, .. } => Some(framing),
            Event::Rejected(_) => None,
        })
        .collect();
    assert_eq!(decoders, HDLC_AND_FX25);
    assert_eq!(heard(Modulation::Afsk1200, &HDLC_AND_FX25, &signal), [UA.to_vec()]);
}

#[test]
fn an_fx25_transmission_sent_twice_is_reported_twice() {
    let signal = sent(Modulation::Afsk1200, Framing::Fx25, &[UA, UA], 0);
    assert_eq!(heard(Modulation::Afsk1200, &HDLC_AND_FX25, &signal), [UA.to_vec(), UA.to_vec()]);
}

#[test]
fn a_frame_too_long_for_a_block_is_reported_between_two_fx25_blocks_of_one_burst() {
    let long = [&FRAME[..16], &[b'x'; 255][..]].concat();
    let frames = [UA, &long, RECEIVE_READY]
        .map(|frame| framing::frame(frame, Framing::Fx25, FecLevelBit::Clear).unwrap());
    let mut air = Air::new(Modulation::Afsk1200, SAMPLE_RATE);
    air.key(Framing::Fx25, &frames, None);
    air.silence(SAMPLE_RATE as usize);
    assert_eq!(
        heard(Modulation::Afsk1200, &HDLC_AND_FX25, &air.signal),
        [UA.to_vec(), long, RECEIVE_READY.to_vec()]
    );
}

type Report = (Framing, Option<usize>, Vec<u8>);

fn reports(events: Vec<Event>) -> Vec<Report> {
    events
        .into_iter()
        .filter_map(|event| match event {
            Event::Decoded { framing, payload, corrections, .. } => {
                Some((framing, corrections, payload.to_vec()))
            }
            Event::Rejected(_) => None,
        })
        .collect()
}

fn keyed(framing: Framing, frames: &[Vec<bool>]) -> Signal {
    let mut air = Air::new(Modulation::Afsk1200, SAMPLE_RATE);
    air.key(framing, frames, None);
    air.silence(2 * SAMPLE_RATE as usize);
    air.signal
}

fn on_one_path(framings: &[Framing]) -> Receiver {
    Receiver::afsk(&afsk_diversity_specs(SAMPLE_RATE)[..1], SAMPLE_RATE, framings)
}

fn reported_on_one_path(framings: &[Framing], signal: &Signal) -> Vec<Report> {
    let mut receiver = on_one_path(framings);
    signal.chunks(1024).flat_map(|samples| reports(receiver.process(samples))).collect()
}

const TAG_BITS: usize = 64;

fn ua_in_a_block_with_errors_in(octets: Range<usize>) -> Vec<bool> {
    let mut block = framing::frame(UA, Framing::Fx25, FecLevelBit::Clear).unwrap();
    assert_eq!(block.len(), TAG_BITS + 48 * 8);
    for octet in octets {
        block[TAG_BITS + 8 * octet] ^= true;
    }
    block
}

#[test]
fn an_fx25_transmission_is_reported_once_as_fx25_whether_or_not_the_channel_lists_hdlc() {
    let signal = keyed(Framing::Fx25, &[ua_in_a_block_with_errors_in(0..0)]);
    let expected = [(Framing::Fx25, Some(0), UA.to_vec())];
    assert_eq!(reported_on_one_path(&[Framing::Fx25], &signal), expected);
    assert_eq!(reported_on_one_path(&HDLC_AND_FX25, &signal), expected);
}

fn heard_as(modulation: Modulation, signal: &Signal) -> Vec<(Framing, Vec<u8>)> {
    let mut receiver = Receiver::new(modulation, SAMPLE_RATE, &[Framing::Fx25]);
    signal
        .chunks(1024)
        .flat_map(|samples| reports(receiver.process(samples)))
        .map(|(framing, _, payload)| (framing, payload))
        .collect()
}

#[test]
fn an_fx25_transmission_that_every_afsk_path_hears_is_reported_once_as_fx25() {
    let signal = keyed(Framing::Fx25, &[ua_in_a_block_with_errors_in(0..0)]);
    assert_eq!(heard_as(Modulation::Afsk1200, &signal), [(Framing::Fx25, UA.to_vec())]);
}

#[test]
fn errors_corrected_inside_the_frame_of_an_fx25_block_are_counted() {
    let signal = keyed(Framing::Fx25, &[ua_in_a_block_with_errors_in(3..6)]);
    assert_eq!(
        reported_on_one_path(&[Framing::Fx25], &signal),
        [(Framing::Fx25, Some(3), UA.to_vec())]
    );
}

#[test]
fn errors_corrected_in_the_check_octets_alone_are_counted() {
    let signal = keyed(Framing::Fx25, &[ua_in_a_block_with_errors_in(32..40)]);
    assert_eq!(
        reported_on_one_path(&[Framing::Fx25], &signal),
        [(Framing::Fx25, Some(8), UA.to_vec())]
    );
}

#[test]
fn an_intact_frame_in_a_block_that_cannot_be_corrected_is_reported_once_as_hdlc() {
    let signal = keyed(Framing::Fx25, &[ua_in_a_block_with_errors_in(32..41)]);
    assert_eq!(
        reported_on_one_path(&[Framing::Fx25], &signal),
        [(Framing::Hdlc, None, UA.to_vec())]
    );
}

fn slices_until_reported(framings: &[Framing], signal: &Signal) -> (usize, Vec<Report>) {
    let mut receiver = on_one_path(framings);
    signal
        .chunks(1024)
        .map(|samples| reports(receiver.process(samples)))
        .enumerate()
        .find(|(_, reports)| !reports.is_empty())
        .unwrap()
}

#[test]
fn a_plain_hdlc_frame_is_reported_as_soon_on_an_fx25_channel_as_on_an_hdlc_channel() {
    let frame = framing::frame(UA, Framing::Hdlc, FecLevelBit::Clear).unwrap();
    let signal = keyed(Framing::Hdlc, &[frame]);
    let on_fx25 = slices_until_reported(&[Framing::Fx25], &signal);
    assert_eq!(on_fx25.1, [(Framing::Hdlc, None, UA.to_vec())]);
    assert_eq!(on_fx25, slices_until_reported(&[Framing::Hdlc], &signal));
}

#[test]
fn plain_hdlc_frames_after_a_tag_that_no_block_follows_are_reported_in_order() {
    let largest_block = twl2::fx25::TAGS[0].value.to_le_bytes();
    let tag: Vec<bool> = twl2::bits::lsb_first(&largest_block).collect();
    let [ua, sabm] =
        [UA, SABM].map(|frame| framing::frame(frame, Framing::Hdlc, FecLevelBit::Clear).unwrap());
    let signal = keyed(Framing::Hdlc, &[tag, ua, sabm]);
    assert_eq!(
        reported_on_one_path(&[Framing::Fx25], &signal),
        [(Framing::Hdlc, None, UA.to_vec()), (Framing::Hdlc, None, SABM.to_vec())]
    );
}

#[test]
fn a_block_sent_within_one_slice_of_samples_is_reported_once_as_fx25() {
    let modulation = Modulation::Psk {
        mode: Mode::Qpsk,
        symbol_rate: 16000.0,
        rrc_alpha: 0.25,
        coding: Code::None,
    };
    let signal = sent(modulation, Framing::Fx25, &[UA], 0);
    assert_eq!(heard_as(modulation, &signal), [(Framing::Fx25, UA.to_vec())]);
}

fn assert_a_repeat_is_reported(modulation: Modulation, framing: Framing, sample_rate: f32) {
    let mut air = Air::new(modulation, sample_rate);
    for frame in [UA, RECEIVE_READY, RECEIVE_READY, UA] {
        air.send(framing, frame, None);
    }
    air.silence(sample_rate as usize);
    let mut receiver = Receiver::new(modulation, sample_rate, &[framing]);
    assert_eq!(
        decoded(&mut receiver, &air.signal),
        [UA.to_vec(), RECEIVE_READY.to_vec(), RECEIVE_READY.to_vec(), UA.to_vec()]
    );
}

const fn oqpsk(symbol_rate: f32, coding: Code) -> Modulation {
    Modulation::Psk { mode: Mode::Oqpsk, symbol_rate, rrc_alpha: 0.25, coding }
}

#[test]
fn a_repeat_on_g3ruh_9600_is_reported() {
    assert_a_repeat_is_reported(Modulation::G3ruh9600, Framing::Hdlc, SAMPLE_RATE);
}

#[test]
fn a_repeat_on_uncoded_oqpsk_is_reported() {
    assert_a_repeat_is_reported(oqpsk(1600.0, Code::None), Framing::Hdlc, SAMPLE_RATE);
}

#[test]
fn a_repeat_on_k7_oqpsk_is_reported() {
    assert_a_repeat_is_reported(oqpsk(1600.0, Code::ViterbiK7), Framing::Hdlc, SAMPLE_RATE);
}

#[test]
fn a_repeat_on_ldpc_oqpsk_is_reported() {
    assert_a_repeat_is_reported(oqpsk(1600.0, Code::LdpcTc512), Framing::Hdlc, SAMPLE_RATE);
}

#[test]
fn a_repeat_of_a_spread_ieee_802_15_4_frame_is_reported() {
    assert_a_repeat_is_reported(oqpsk(16000.0, Code::None), Framing::Ieee802154, SAMPLE_RATE);
}

#[test]
fn a_repeat_on_differential_bpsk_is_reported() {
    assert_a_repeat_is_reported(
        Modulation::Differential { map: Map::Bpsk, symbol_rate: 1200.0, rrc_alpha: 0.9 },
        Framing::Il2p(TrailingCrc::Present),
        7200.0,
    );
}

#[test]
fn an_afsk_receiver_reports_each_diversity_path_s_frames_apart() {
    let mut receiver =
        receive::Afsk::new(&afsk_diversity_specs(SAMPLE_RATE), SAMPLE_RATE, &[Framing::Hdlc]);
    let Signal::Real(samples) = burst(Modulation::Afsk1200) else { unreachable!() };
    let mut paths: Vec<Vec<Vec<u8>>> = vec![Vec::new(); 10];
    for chunk in samples.chunks(1024) {
        for (path, events) in receiver.paths(chunk).into_iter().enumerate() {
            paths[path].extend(events.into_iter().filter_map(|event| match event {
                Event::Decoded { payload, .. } => Some(payload.to_vec()),
                Event::Rejected(_) => None,
            }));
        }
    }
    assert!(paths.iter().all(|decoded| decoded.is_empty() || *decoded == [FRAME.to_vec()]));
    assert!(paths.iter().filter(|decoded| !decoded.is_empty()).count() > 1, "{paths:?}");
}

#[test]
#[should_panic(expected = "the transmitter and receiver of one modulation share a domain")]
fn samples_of_the_other_domain_are_a_programming_error() {
    let mut receiver = Receiver::new(Modulation::Afsk1200, SAMPLE_RATE, &[Framing::Hdlc]);
    let _ =
        burst(MODULATIONS[2]).chunks(1024).flat_map(|samples| receiver.process(samples)).count();
}

const SHORT_FRAMES: [&[u8]; 3] = [UA, SABM, RECEIVE_READY];

const LOWEST_AFSK_RATE: f32 = 7200.0;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_receiver_reports_exactly_the_frames_transmitted_in_order(
        transmissions in prop::collection::vec((prop::sample::select(&SHORT_FRAMES[..]), 0..400usize), 2..=4)
    ) {
        let eight_flags = Some(Duration::from_millis(53));
        let mut air = Air::new(Modulation::Afsk1200, LOWEST_AFSK_RATE);
        for (frame, gap) in &transmissions {
            air.send(Framing::Hdlc, frame, eight_flags);
            air.silence(*gap);
        }
        let paths = afsk_diversity_specs(LOWEST_AFSK_RATE);
        let mut receiver =
            Receiver::afsk(&[paths[3].clone(), paths[6].clone()], LOWEST_AFSK_RATE, &[Framing::Hdlc]);
        let transmitted: Vec<Vec<u8>> =
            transmissions.iter().map(|(frame, _)| frame.to_vec()).collect();
        prop_assert_eq!(decoded(&mut receiver, &air.signal), transmitted);
    }
}
