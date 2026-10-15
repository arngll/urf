// SPDX-License-Identifier: ISC

use super::{Event, Frames};
use crate::framing::Framing;
use crate::iq::Iq;
use crate::psk::{Mode, coding, constellation::SoftSymbol, dsss, quadrants::Quadrants};
use twl2::ieee802154::Ieee802154Decoder;

pub struct Psk {
    demod: Quadrants,
    /// Each hypothesis's paths, one for each way of splitting its bits
    /// into code symbols.
    paths: Vec<Vec<Path>>,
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
        let paths = (0..demod.hypotheses()).map(|_| Path::each(&coding, mode, framings)).collect();
        Self { demod, paths }
    }

    pub fn process(&mut self, samples: &[Iq]) -> Vec<Event> {
        let mut events = Vec::new();
        let paths = &mut self.paths;
        self.demod.process(samples, |hypothesis, soft| {
            Path::process_each(&mut paths[hypothesis], soft, &mut events);
        });
        events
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

struct Path {
    fec: coding::Decoder,
    frames: Frames,
    ieee: Option<Ieee>,
}

impl Path {
    fn each(coding: &coding::Code, mode: Mode, framings: &[Framing]) -> Vec<Self> {
        coding
            .decoders(mode.constellation())
            .into_iter()
            .map(|fec| Self::new(fec, framings))
            .collect()
    }

    fn process_each(paths: &mut [Self], soft: &[SoftSymbol], events: &mut Vec<Event>) {
        for path in paths {
            path.process(soft, events);
        }
    }

    fn new(fec: coding::Decoder, framings: &[Framing]) -> Self {
        Self {
            fec,
            frames: Frames::new(framings),
            ieee: framings.contains(&Framing::Ieee802154).then(Ieee::new),
        }
    }

    fn process(&mut self, soft: &[SoftSymbol], events: &mut Vec<Event>) {
        self.deframe(soft, events);
        if let Some(ieee) = &mut self.ieee {
            ieee.process(soft, events);
        }
    }

    fn deframe(&mut self, soft: &[SoftSymbol], events: &mut Vec<Event>) {
        match &mut self.fec {
            coding::Decoder::None => {
                for bit in soft.iter().flat_map(SoftSymbol::decisions) {
                    self.frames.push_soft(bit.value, bit.reliability, events);
                }
            }
            fec => {
                for decided in fec.decide(soft) {
                    let from = events.len();
                    self.frames.push(decided.value, decided.value, events);
                    if !decided.agreeing {
                        refuse_decoded(events, from);
                    }
                }
            }
        }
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
    buffer: [u8; 256],
}

impl Ieee {
    fn new() -> Self {
        Self {
            decoder: Ieee802154Decoder::new(),
            dsss: dsss::receiver::Receiver::default(),
            buffer: [0; 256],
        }
    }

    fn process(&mut self, soft: &[SoftSymbol], events: &mut Vec<Event>) {
        for chip in soft
            .iter()
            .flat_map(|symbol| symbol.llr[..usize::from(symbol.num_bits)].iter().map(|llr| -llr))
        {
            let Some(event) = self.dsss.push(chip) else {
                continue;
            };
            let byte = match event {
                dsss::receiver::Event::Start => {
                    self.decoder = Ieee802154Decoder::new();
                    let _ = self.decoder.push_byte(0, &mut self.buffer);
                    0xa7
                }
                dsss::receiver::Event::Byte(byte) => byte,
            };
            self.push(byte, events);
        }
    }

    fn push(&mut self, byte: u8, events: &mut Vec<Event>) {
        match self.decoder.push_byte(byte, &mut self.buffer) {
            Ok(Some(payload)) => {
                self.dsss.reset();
                events.push(Event::Decoded {
                    framing: Framing::Ieee802154,
                    payload,
                    corrections: 0,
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
    use twl2::il2p::TrailingCrc;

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
        let mut path = Path::new(coding::Code::None.decoder(), &[IL2P_CRC]);
        let mut events = Vec::new();
        path.process(symbols, &mut events);
        events
            .into_iter()
            .map(|event| match event {
                Event::Decoded { payload, .. } => Ok(payload.to_vec()),
                Event::Rejected(framing) => Err(framing),
            })
            .collect()
    }

    fn damaged(positions: &[usize]) -> Vec<bool> {
        let mut bits = framing::frame(UI_FRAME, IL2P_CRC).unwrap();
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

    fn k7_keying(every: Option<usize>) -> Vec<SoftSymbol> {
        let qpsk = crate::channel::Modulation::Psk {
            mode: Mode::Qpsk,
            symbol_rate: 16000.0,
            rrc_alpha: 0.25,
            coding: coding::Code::ViterbiK7,
        };
        let mut bits = framing::preamble(Framing::Hdlc, qpsk, None);
        bits.extend(framing::frame(UI_FRAME, Framing::Hdlc).unwrap());
        bits.extend(framing::tail(Framing::Hdlc, qpsk, None));
        let mut coded = coding::Code::ViterbiK7.encode(&bits);
        if let Some(every) = every {
            coded.iter_mut().step_by(every).for_each(|bit| *bit = !*bit);
        }
        symbols(&coded, &[])
    }

    fn heard_k7(symbols: &[SoftSymbol]) -> Vec<Vec<u8>> {
        let mut path = Path::new(coding::Code::ViterbiK7.decoder(), &[Framing::Hdlc]);
        let mut events = Vec::new();
        path.process(symbols, &mut events);
        events
            .into_iter()
            .filter_map(|event| match event {
                Event::Decoded { payload, .. } => Some(payload.to_vec()),
                Event::Rejected(_) => None,
            })
            .collect()
    }

    #[test]
    fn a_k7_path_takes_a_frame_from_a_codeword_stream_and_none_from_a_stream_that_is_no_codeword() {
        assert_eq!(heard_k7(&k7_keying(None)), vec![UI_FRAME.to_vec()]);
        assert_eq!(heard_k7(&k7_keying(Some(8))), Vec::<Vec<u8>>::new());
    }

    const SEED_179_KEYINGS: &str = "50464661a139865f9f9f9f9fabda817046a5e3e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e41052565020207390661411919868286df3f3f3f3f3f0";

    const RECEIVE_READY: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\xe0\x9c\x60\x86\x82\x98\x98\x61\x41";

    fn hex_bits(hex: &str) -> Vec<bool> {
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1))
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

    fn heard_by_each_quadrant(bits: &[bool]) -> Vec<Vec<u8>> {
        let quadrants: Vec<Vec<SoftSymbol>> =
            (0..4).map(|quarters| turned(bits, quarters)).collect();
        let mut hypotheses = Hypotheses::new(&coding::Code::None, Mode::Qpsk, &[Framing::Hdlc], 4);
        let mut events = Vec::new();
        for at in 0..bits.len() / 2 {
            for (hypothesis, symbols) in quadrants.iter().enumerate() {
                hypotheses.hear(hypothesis, &symbols[at..=at], &mut events);
            }
            hypotheses.settle(&mut events);
        }
        events
            .into_iter()
            .filter_map(|event| match event {
                Event::Decoded { payload, .. } => Some(payload.to_vec()),
                Event::Rejected(_) => None,
            })
            .collect()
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
            bits.extend(framing::frame(frame, Framing::Hdlc).unwrap());
        }
        bits.extend(framing::tail(Framing::Hdlc, qpsk, None));
        assert_eq!(heard_by_each_quadrant(&bits), frames);
    }
}
