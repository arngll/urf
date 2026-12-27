// SPDX-License-Identifier: ISC

use super::clock::{ends, stretch};
use super::{Event, Frames, SampleClock};
use crate::framing::Framing;
use crate::iq::Iq;
use crate::psk::{
    Mode,
    coding::{self, Fit},
    constellation::{Bit, SoftSymbol},
    dsss,
    quadrants::Quadrants,
};
use std::num::NonZeroU32;
use twl2::ieee802154::Ieee802154Decoder;

pub struct Psk {
    demod: Quadrants,
    hypotheses: Hypotheses,
}

impl Psk {
    pub fn new(
        mode: Mode,
        symbol_rate: f32,
        sample_rate: f32,
        rrc_alpha: f32,
        coding: coding::Code,
        framings: &[Framing],
    ) -> Self {
        let demod = demodulator(mode, symbol_rate, sample_rate, rrc_alpha, coding, framings);
        let samples_per_symbol = sample_rate / symbol_rate;
        let hypotheses =
            Hypotheses::new(&coding, mode, framings, samples_per_symbol, demod.hypotheses());
        Self { demod, hypotheses }
    }

    pub fn process(&mut self, samples: &[Iq]) -> Vec<Event> {
        let mut events = Vec::new();
        let hypotheses = &mut self.hypotheses;
        hypotheses.clock.advance(samples.len());
        self.demod.process(samples, |hypothesis, soft| {
            hypotheses.hear(hypothesis, soft, &mut events);
        });
        self.hypotheses.settle(&mut events);
        events
    }

    pub(super) fn block_began(&self) -> Option<u64> {
        let paths = self.hypotheses.paths.iter();
        paths.filter_map(|path| path.deframer.frames.block_began()).min()
    }
}

fn demodulator(
    mode: Mode,
    symbol_rate: f32,
    sample_rate: f32,
    rrc_alpha: f32,
    coding: coding::Code,
    framings: &[Framing],
) -> Quadrants {
    if framings == [Framing::Ieee802154] {
        Quadrants::spread(mode, symbol_rate, sample_rate, rrc_alpha)
    } else {
        Quadrants::new(mode, symbol_rate, sample_rate, rrc_alpha, coding)
    }
}

struct Hypotheses {
    /// The paths of all the hypotheses.  Each hypothesis has one path for
    /// each way of splitting its bits into code symbols.
    paths: Vec<Path>,
    each: usize,
    clock: SampleClock,
    hold: Hold,
    heard: Vec<Frame>,
    held: Vec<Frame>,
    framed: Vec<Span>,
}

const FLAG_BITS: u64 = 8;

struct Frame {
    span: Span,
    event: Event,
}

#[derive(Clone, Copy)]
struct Span {
    path: usize,
    opened: u64,
    closed: u64,
    flags: NonZeroU32,
}

impl Span {
    fn opened_by_a_lone_flag(&self) -> bool {
        self.flags.get() == 1
    }

    fn outranks(&self, other: &Self) -> bool {
        self.path != other.path && self.flags > other.flags
    }

    fn flags_began(&self) -> u64 {
        self.opened.saturating_sub(FLAG_BITS * u64::from(self.flags.get()))
    }

    fn opened_within(&self, other: &Self) -> bool {
        other.opened < self.flags_began() && self.opened < other.closed
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.opened < other.closed && other.opened < self.closed
    }
}

#[derive(Clone, Copy)]
enum Hold {
    OpenedByALoneFlag,
    Every,
}

impl Hold {
    fn of(coding: &coding::Code) -> Self {
        match coding {
            coding::Code::None | coding::Code::LdpcTc512 => Self::OpenedByALoneFlag,
            coding::Code::ViterbiK7 => Self::Every,
        }
    }

    fn holds(self, span: &Span) -> bool {
        match self {
            Self::OpenedByALoneFlag => span.opened_by_a_lone_flag(),
            Self::Every => true,
        }
    }
}

impl Hypotheses {
    fn new(
        coding: &coding::Code,
        mode: Mode,
        framings: &[Framing],
        samples_per_symbol: f32,
        count: usize,
    ) -> Self {
        let clock = SampleClock::new(samples_per_symbol);
        let samples_per_channel_bit =
            clock.samples_per_symbol() / f64::from(mode.constellation().bits_per_symbol());
        let paths: Vec<Path> = (0..count)
            .flat_map(|_| Path::each(coding, mode, framings, samples_per_channel_bit))
            .collect();
        Self {
            each: paths.len() / count,
            paths,
            clock,
            hold: Hold::of(coding),
            heard: Vec::new(),
            held: Vec::new(),
            framed: Vec::new(),
        }
    }

    fn hear(&mut self, hypothesis: usize, soft: &[SoftSymbol], events: &mut Vec<Event>) {
        let first = hypothesis * self.each;
        for (index, path) in (first..).zip(&mut self.paths[first..first + self.each]) {
            path.process(soft, index, &self.clock, events, &mut self.heard);
        }
    }

    fn settle(&mut self, events: &mut Vec<Event>) {
        for heard in self.heard.drain(..) {
            self.framed.push(heard.span);
            if self.hold.holds(&heard.span) {
                self.held.push(heard);
            } else {
                events.push(heard.event);
            }
        }
        let open: Vec<Span> =
            self.paths.iter().enumerate().filter_map(|(index, path)| path.open(index)).collect();
        self.decide(&open, events);
        let since = open
            .iter()
            .chain(self.held.iter().map(|held| &held.span))
            .map(|span| span.opened)
            .min();
        self.framed.retain(|span| since.is_some_and(|since| span.closed > since));
    }

    fn decide(&mut self, open: &[Span], events: &mut Vec<Event>) {
        for held in std::mem::take(&mut self.held) {
            let span = held.span;
            if self.framed.iter().any(|other| other.outranks(&span) && other.overlaps(&span)) {
                continue;
            }
            if open.iter().any(|other| other.outranks(&span) && other.opened_within(&span)) {
                self.held.push(held);
            } else {
                events.push(held.event);
            }
        }
    }
}

struct Path {
    fec: coding::Decoder,
    deframer: Deframer,
    ieee: Option<Ieee>,
}

impl Path {
    fn each(
        coding: &coding::Code,
        mode: Mode,
        framings: &[Framing],
        samples_per_channel_bit: f64,
    ) -> Vec<Self> {
        coding
            .decoders(mode.constellation())
            .into_iter()
            .map(|fec| Self::new(fec, framings, samples_per_channel_bit))
            .collect()
    }

    fn new(fec: coding::Decoder, framings: &[Framing], samples_per_channel_bit: f64) -> Self {
        let in_step = fec.in_step();
        let samples_per_bit = samples_per_channel_bit * fec.channel_bits_per_data_bit();
        Self {
            fec,
            deframer: Deframer {
                frames: Frames::new(framings, samples_per_bit),
                clock: 0,
                in_step,
            },
            ieee: framings
                .contains(&Framing::Ieee802154)
                .then(|| Ieee::new(samples_per_channel_bit)),
        }
    }

    fn process(
        &mut self,
        soft: &[SoftSymbol],
        index: usize,
        clock: &SampleClock,
        events: &mut Vec<Event>,
        heard: &mut Vec<Frame>,
    ) {
        self.deframe(soft, clock, &mut Hearing { index, events, heard });
        if let Some(ieee) = &mut self.ieee {
            ieee.process(soft, clock, events);
        }
    }

    fn open(&self, index: usize) -> Option<Span> {
        self.deframer.open_in_step(index)
    }

    fn deframe(&mut self, soft: &[SoftSymbol], clock: &SampleClock, hearing: &mut Hearing) {
        for (symbol, ended) in soft.iter().zip(clock.symbol_ends(soft.len())) {
            match &mut self.fec {
                coding::Decoder::None => self.deframer.push_soft(symbol, ended, hearing),
                fec => {
                    let decided = fec.decide(std::slice::from_ref(symbol));
                    self.deframer.push_decided(&decided, ended, hearing);
                }
            }
        }
    }
}

struct Deframer {
    frames: Frames,
    clock: u64,
    in_step: bool,
}

struct Hearing<'a> {
    index: usize,
    events: &'a mut Vec<Event>,
    heard: &'a mut Vec<Frame>,
}

impl Deframer {
    fn push_soft(&mut self, symbol: &SoftSymbol, ended: f64, hearing: &mut Hearing) {
        for bit in symbol.decisions() {
            self.push(bit, ended, hearing);
        }
    }

    fn push_decided(&mut self, decided: &[coding::Decided], last: f64, hearing: &mut Hearing) {
        let ends = ends(last, decided.len(), self.frames.samples_per_bit());
        for (decided, ended) in decided.iter().zip(ends) {
            let open = self.open_in_step(hearing.index);
            let from = hearing.events.len();
            self.frames.push(decided.value, decided.value, ended, hearing.events);
            self.take(open, from, decided.fit, hearing);
        }
    }

    fn open_in_step(&self, index: usize) -> Option<Span> {
        if self.in_step { self.open(index) } else { None }
    }

    fn open(&self, index: usize) -> Option<Span> {
        self.frames.hdlc_opening().map(|opening| Span {
            path: index,
            opened: self.clock - u64::from(opening.age),
            closed: self.clock,
            flags: opening.flags,
        })
    }

    fn push(&mut self, bit: Bit, ended: f64, hearing: &mut Hearing) {
        let open = self.open_in_step(hearing.index);
        let from = hearing.events.len();
        self.frames.push_soft(bit.value, bit.reliability, ended, hearing.events);
        self.take(open, from, Fit::Agrees, hearing);
    }

    fn take(&mut self, open: Option<Span>, from: usize, fit: Fit, hearing: &mut Hearing) {
        self.clock += 1;
        if hearing.events.len() == from {
            return;
        }
        if fit == Fit::Disagrees {
            refuse_decoded(hearing.events, from);
            return;
        }
        let closed = self.clock;
        let heard = &mut *hearing.heard;
        let rest: Vec<Event> = hearing
            .events
            .drain(from..)
            .filter_map(|event| match (event, open) {
                (Event::Decoded { framing: Framing::Hdlc, .. }, Some(span))
                    if fit == Fit::AsNoise && span.opened_by_a_lone_flag() =>
                {
                    None
                }
                (event @ Event::Decoded { framing: Framing::Hdlc, .. }, Some(span)) => {
                    heard.push(Frame { span: Span { closed, ..span }, event });
                    None
                }
                (event, _) => Some(event),
            })
            .collect();
        hearing.events.extend(rest);
    }
}

fn refuse_decoded(events: &mut Vec<Event>, from: usize) {
    let kept: Vec<Event> =
        events.drain(from..).filter(|event| !matches!(event, Event::Decoded { .. })).collect();
    events.extend(kept);
}

struct Ieee {
    decoder: Ieee802154Decoder,
    dsss: dsss::receiver::Receiver,
    chips_since_start: usize,
    samples_per_chip: f64,
    buffer: [u8; 256],
}

impl Ieee {
    fn new(samples_per_chip: f64) -> Self {
        Self {
            decoder: Ieee802154Decoder::new(),
            dsss: dsss::receiver::Receiver::default(),
            chips_since_start: 0,
            samples_per_chip,
            buffer: [0; 256],
        }
    }

    fn process(&mut self, soft: &[SoftSymbol], clock: &SampleClock, events: &mut Vec<Event>) {
        for (symbol, ended) in soft.iter().zip(clock.symbol_ends(soft.len())) {
            for llr in &symbol.llr[..usize::from(symbol.num_bits)] {
                self.push_chip(-llr, ended, events);
            }
        }
    }

    fn push_chip(&mut self, chip: f32, ended: f64, events: &mut Vec<Event>) {
        self.chips_since_start += 1;
        let byte = match self.dsss.push(chip) {
            None => return,
            Some(dsss::receiver::Event::Start) => {
                self.chips_since_start = 0;
                self.decoder = Ieee802154Decoder::new();
                let _ = self.decoder.push_byte(0, &mut self.buffer);
                0xa7
            }
            Some(dsss::receiver::Event::Byte(byte)) => byte,
        };
        self.push(byte, ended, events);
    }

    fn push(&mut self, byte: u8, ended: f64, events: &mut Vec<Event>) {
        match self.decoder.push_byte(byte, &mut self.buffer) {
            Ok(Some(payload)) => {
                self.dsss.reset();
                events.push(Event::Decoded {
                    framing: Framing::Ieee802154,
                    payload,
                    corrections: None,
                    samples: stretch(ended, self.chips_since_start, self.samples_per_chip),
                });
            }
            Ok(None) => {}
            Err(_) => {
                self.dsss.reset();
                events.push(Event::Rejected(Framing::Ieee802154));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framing;
    use crate::iq::iq;
    use crate::psk::constellation::{Constellation, demap};
    use twl2::il2p::{FecLevelBit, TrailingCrc};

    const IL2P_CRC: Framing = Framing::Il2p(TrailingCrc::Present);

    const UI_FRAME: &[u8] =
        b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0hello";

    fn symbols(bits: &[bool], weak: &[usize]) -> Vec<SoftSymbol> {
        bits.as_chunks::<2>()
            .0
            .iter()
            .enumerate()
            .map(|(n, pair)| {
                let rail = |at: usize| {
                    let magnitude = if weak.contains(&(2 * n + at)) { 0.1 } else { 1.0 };
                    if pair[at] { -magnitude } else { magnitude }
                };
                demap(Constellation::Qpsk, iq(rail(0), rail(1)))
            })
            .collect()
    }

    fn heard(symbols: &[SoftSymbol]) -> Vec<Result<Vec<u8>, Framing>> {
        let mut path = Path::new(coding::Code::None.decoder(), &[IL2P_CRC], 1.5);
        let mut events = Vec::new();
        path.process(symbols, 0, &SampleClock::new(3.0), &mut events, &mut Vec::new());
        events.into_iter().map(Event::outcome).collect()
    }

    fn damaged(positions: &[usize]) -> Vec<bool> {
        let mut bits = framing::frame(UI_FRAME, IL2P_CRC, FecLevelBit::Clear).unwrap();
        for &position in positions {
            bits[position] = !bits[position];
        }
        bits.resize(bits.len().next_multiple_of(2) + 16, false);
        bits
    }

    #[test]
    fn an_uncoded_il2p_header_damaged_apart_at_its_least_reliable_bits_is_corrected_with_the_trailing_crc()
     {
        let weak = [43, 97, 99, 100, 102];
        assert_eq!(heard(&symbols(&damaged(&weak), &weak)), vec![Ok(UI_FRAME.to_vec())]);
    }

    #[test]
    fn an_uncoded_il2p_header_damaged_in_three_bytes_at_full_reliability_is_rejected() {
        assert_eq!(heard(&symbols(&damaged(&[27, 67, 107]), &[])), vec![Err(IL2P_CRC)]);
    }

    const K7_QPSK: crate::channel::Modulation = crate::channel::Modulation::Psk {
        mode: Mode::Qpsk,
        symbol_rate: 16000.0,
        rrc_alpha: 0.25,
        coding: coding::Code::ViterbiK7,
    };

    fn k7_keying_bits(frame: &[u8]) -> Vec<bool> {
        let mut bits = framing::preamble(Framing::Hdlc, K7_QPSK, None);
        bits.extend(framing::frame(frame, Framing::Hdlc, FecLevelBit::Clear).unwrap());
        bits.extend(framing::tail(Framing::Hdlc, K7_QPSK, None));
        coding::Code::ViterbiK7.encode(&bits)
    }

    fn contradicted(mut coded: Vec<bool>, every: Option<usize>) -> Vec<SoftSymbol> {
        if let Some(every) = every {
            coded.iter_mut().step_by(every).for_each(|bit| *bit = !*bit);
        }
        symbols(&coded, &[])
    }

    fn k7_keying(every: Option<usize>) -> Vec<SoftSymbol> {
        contradicted(k7_keying_bits(UI_FRAME), every)
    }

    fn decoded(events: Vec<Event>) -> Vec<Vec<u8>> {
        events
            .into_iter()
            .filter_map(|event| match event {
                Event::Decoded { payload, .. } => Some(payload.to_vec()),
                Event::Rejected(_) => None,
            })
            .collect()
    }

    fn heard_k7(symbols: &[SoftSymbol]) -> Vec<Vec<u8>> {
        let mut hypotheses =
            Hypotheses::new(&coding::Code::ViterbiK7, Mode::Qpsk, &[Framing::Hdlc], 3.0, 1);
        let mut events = Vec::new();
        hypotheses.hear(0, symbols, &mut events);
        hypotheses.settle(&mut events);
        decoded(events)
    }

    #[test]
    fn a_k7_path_takes_a_frame_from_a_codeword_stream_and_none_from_a_stream_that_is_no_codeword() {
        assert_eq!(heard_k7(&k7_keying(None)), vec![UI_FRAME.to_vec()]);
        assert_eq!(heard_k7(&k7_keying(Some(8))), Vec::<Vec<u8>>::new());
    }

    const FLAG: [bool; 8] = [false, true, true, true, true, true, true, false];

    fn k7_frame_after_zeros(flags: usize, every: Option<usize>) -> Vec<SoftSymbol> {
        let mut bits = vec![false; 400];
        bits.extend(std::iter::repeat_n(FLAG, flags - 1).flatten());
        bits.extend(framing::frame(UI_FRAME, Framing::Hdlc, FecLevelBit::Clear).unwrap());
        bits.extend([false; 200]);
        contradicted(coding::Code::ViterbiK7.encode(&bits), every)
    }

    #[test]
    fn a_k7_path_fitting_its_symbols_as_noise_does_takes_a_frame_two_flags_opened_and_none_a_lone_flag_opened()
     {
        assert_eq!(heard_k7(&k7_frame_after_zeros(1, None)), vec![UI_FRAME.to_vec()]);
        assert_eq!(heard_k7(&k7_frame_after_zeros(1, Some(14))), Vec::<Vec<u8>>::new());
        assert_eq!(heard_k7(&k7_frame_after_zeros(2, Some(14))), vec![UI_FRAME.to_vec()]);
    }

    const HALF_TURNED_FRAME: &[u8] = b"\x1f\x76\x3b\x81hello, world";

    fn heard_by_each_k7_quadrant(
        first: &[bool],
        second: &[bool],
        quadrants: usize,
    ) -> Vec<Vec<u8>> {
        let symbols: Vec<Vec<SoftSymbol>> = (0..quadrants)
            .map(|quarters| [turned(first, quarters), turned(second, quarters + 2)].concat())
            .collect();
        heard_by_each(coding::Code::ViterbiK7, &symbols)
    }

    #[test]
    fn a_k7_quadrant_takes_its_frame_though_another_hears_more_of_its_keyings_flags_end_later() {
        let frame = framing::frame(UI_FRAME, Framing::Hdlc, FecLevelBit::Clear).unwrap();
        let early: Vec<bool> =
            [vec![false; 8 * 19], FLAG.repeat(10), frame.clone(), vec![false; 300]].concat();
        let mut late: Vec<bool> =
            [vec![false; 4], FLAG.repeat(30), frame[..frame.len() - 8].to_vec(), vec![false; 300]]
                .concat();
        late.truncate(early.len());
        let symbols =
            [early, late].map(|bits| symbols(&coding::Code::ViterbiK7.encode(&bits), &[]));
        assert_eq!(heard_by_each(coding::Code::ViterbiK7, &symbols), vec![UI_FRAME.to_vec()]);
    }

    #[test]
    fn a_k7_quadrant_takes_no_frame_its_keyings_tail_opened_across_a_keying_half_a_turn_away() {
        let (first, second) = (k7_keying_bits(UI_FRAME), k7_keying_bits(HALF_TURNED_FRAME));
        assert_eq!(heard_by_each_k7_quadrant(&first, &second, 1), vec![UI_FRAME.to_vec()]);
        assert_eq!(
            heard_by_each_k7_quadrant(&first, &second, 4),
            vec![UI_FRAME.to_vec(), HALF_TURNED_FRAME.to_vec()]
        );
    }

    const HALF_TURNED_FRAME_CLOSING_ONE_BEFORE_IT: &[u8] = b"?_d#\x81hello, world";

    #[test]
    fn a_k7_quadrant_gives_up_a_frame_its_keyings_tail_opened_to_the_quadrant_that_heard_the_flags_in_it()
     {
        let second = HALF_TURNED_FRAME_CLOSING_ONE_BEFORE_IT;
        let (first_bits, second_bits) = (k7_keying_bits(UI_FRAME), k7_keying_bits(second));
        let opened_by_the_tail = [&[0x40][..], &[0x60; 32], &[0x20, 0x68, 0xb0]].concat();
        assert_eq!(
            heard_by_each_k7_quadrant(&first_bits, &second_bits, 1),
            vec![UI_FRAME.to_vec(), opened_by_the_tail]
        );
        assert_eq!(
            heard_by_each_k7_quadrant(&first_bits, &second_bits, 4),
            vec![UI_FRAME.to_vec(), second.to_vec()]
        );
    }

    const SEED_179_KEYINGS: &str = "50464661a139865f9f9f9f9fabda817046a5e3e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e41052565020207390661411919868286df3f3f3f3f3f0";

    const RECEIVE_READY: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\xe0\x9c\x60\x86\x82\x98\x98\x61\x41";

    fn hex_bits(hex: &str) -> Vec<bool> {
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .flat_map(twl2::bits::msb_first_of)
            .collect()
    }

    fn turned(bits: &[bool], quarters: usize) -> Vec<SoftSymbol> {
        let rail = |bit: bool| if bit { -1.0 } else { 1.0 };
        bits.as_chunks::<2>()
            .0
            .iter()
            .map(|&[i, q]| {
                let point =
                    (0..quarters).fold(iq(rail(i), rail(q)), |point, _| iq(-point.im, point.re));
                demap(Constellation::Qpsk, point)
            })
            .collect()
    }

    fn heard_by_each(code: coding::Code, quadrants: &[Vec<SoftSymbol>]) -> Vec<Vec<u8>> {
        let mut hypotheses =
            Hypotheses::new(&code, Mode::Qpsk, &[Framing::Hdlc], 3.0, quadrants.len());
        let mut events = Vec::new();
        for at in 0..quadrants[0].len() {
            for (hypothesis, symbols) in quadrants.iter().enumerate() {
                hypotheses.hear(hypothesis, &symbols[at..=at], &mut events);
            }
            hypotheses.settle(&mut events);
        }
        decoded(events)
    }

    fn heard_by_each_quadrant(bits: &[bool]) -> Vec<Vec<u8>> {
        let quadrants: Vec<Vec<SoftSymbol>> =
            (0..4).map(|quarters| turned(bits, quarters)).collect();
        heard_by_each(coding::Code::None, &quadrants)
    }

    #[test]
    fn a_quadrant_takes_no_frame_a_lone_flag_opened_across_a_keying_another_quadrant_heard_the_flags_and_frame_of()
     {
        assert_eq!(
            heard_by_each_quadrant(&hex_bits(SEED_179_KEYINGS)),
            vec![RECEIVE_READY.to_vec()]
        );
    }

    #[test]
    fn a_quadrant_takes_its_frames_though_a_turned_quadrant_hears_flags_in_them() {
        let qpsk = crate::channel::Modulation::Psk {
            mode: Mode::Qpsk,
            symbol_rate: 16000.0,
            rrc_alpha: 0.25,
            coding: coding::Code::None,
        };
        let frames = [[UI_FRAME, &[b'0'; 48]].concat(), [UI_FRAME, b"!", &[b'0'; 48]].concat()];
        let mut bits = framing::preamble(Framing::Hdlc, qpsk, None);
        for frame in &frames {
            bits.extend(framing::frame(frame, Framing::Hdlc, FecLevelBit::Clear).unwrap());
        }
        bits.extend(framing::tail(Framing::Hdlc, qpsk, None));
        assert_eq!(heard_by_each_quadrant(&bits), frames);
    }
}
