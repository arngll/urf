// SPDX-License-Identifier: ISC

use super::constellation::{Constellation, SoftSymbol};
use super::viterbi::{ConvEncoder, Stream};
use crate::fec::ldpc::stream;

#[derive(Clone, Copy)]
pub enum Code {
    None,
    ViterbiK7,
    LdpcTc512,
}

impl Code {
    pub(crate) fn encode(self, bits: &[bool]) -> Vec<bool> {
        match self {
            Self::None => bits.to_vec(),
            Self::LdpcTc512 => stream::encode_bits(bits),
            Self::ViterbiK7 => {
                let mut encoder = ConvEncoder::new();
                bits.iter()
                    .copied()
                    .chain([false; 6])
                    .flat_map(|bit| {
                        let (a, b) = encoder.encode_bit(bit);
                        [a, b]
                    })
                    .collect()
            }
        }
    }

    /// The symbols a preamble's pattern repeats over.
    pub(super) fn qpsk_symbols_per_octet(self) -> f32 {
        match self {
            Self::None | Self::LdpcTc512 => 4.0,
            Self::ViterbiK7 => 8.0,
        }
    }

    /// How many channel bits `encode` makes of `bits` data bits.
    pub(crate) fn coded_len(self, bits: usize) -> usize {
        match self {
            Self::None => bits,
            Self::ViterbiK7 => 2 * (bits + 6),
            Self::LdpcTc512 => stream::coded_len(bits),
        }
    }

    pub fn decoder(self) -> Decoder {
        match self {
            Self::None => Decoder::None,
            Self::ViterbiK7 => Decoder::Viterbi(Box::default()),
            Self::LdpcTc512 => Decoder::Ldpc(stream::Receiver::default()),
        }
    }

    /// A decoder for each way a receiver of `constellation`'s symbols can
    /// split its channel bits into the code's symbols: one, but for the
    /// K=7 code on BPSK, whose bit pairs can start on either symbol.
    pub fn decoders(self, constellation: Constellation) -> Vec<Decoder> {
        match (self, constellation) {
            (Self::ViterbiK7, Constellation::Bpsk) => vec![
                Decoder::Viterbi(Box::default()),
                Decoder::Viterbi(Box::new(Viterbi {
                    // An erasure, so that pairs start a bit later.
                    pending: Some(0.0),
                    ..Viterbi::default()
                })),
            ],
            _ => vec![self.decoder()],
        }
    }
}

pub enum Decoder {
    None,
    Viterbi(Box<Viterbi>),
    Ldpc(stream::Receiver),
}

/// The streaming Viterbi decoder fed one channel LLR at a time: a BPSK
/// symbol carries one, so a code symbol's pair can span two.
#[derive(Default)]
pub struct Viterbi {
    stream: Stream,
    pending: Option<f32>,
    agreement: Agreement,
}

impl Viterbi {
    fn push(&mut self, llr: f32) -> Option<bool> {
        match self.pending.take() {
            Some(first) => {
                let bit = self.stream.push(first, llr);
                self.agreement.push(self.stream.gain(), first.abs() + llr.abs());
                bit
            }
            None => {
                self.pending = Some(llr);
                None
            }
        }
    }
}

const AGREEMENT_STEPS: f32 = 256.0;

const AGREEING_ABOVE: f32 = 0.85;

const NOISE_FITS_UP_TO: f32 = 0.875;

#[derive(Default)]
struct Agreement {
    path: f32,
    symbols: f32,
}

impl Agreement {
    fn push(&mut self, gain: f32, magnitude: f32) {
        let kept = 1.0 - 1.0 / AGREEMENT_STEPS;
        self.path = self.path * kept + gain;
        self.symbols = self.symbols * kept + magnitude;
    }

    fn fit(&self) -> Fit {
        if self.path <= AGREEING_ABOVE * self.symbols {
            Fit::Disagrees
        } else if self.path <= NOISE_FITS_UP_TO * self.symbols {
            Fit::AsNoise
        } else {
            Fit::Agrees
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Disagrees,
    AsNoise,
    Agrees,
}

pub struct Decided {
    pub value: bool,
    pub fit: Fit,
}

impl Decided {
    fn agreed(value: bool) -> Self {
        Self { value, fit: Fit::Agrees }
    }
}

fn hard_bits(symbols: &[SoftSymbol]) -> impl Iterator<Item = bool> + '_ {
    symbols.iter().flat_map(SoftSymbol::decisions).map(|bit| bit.value)
}

impl Decoder {
    pub fn in_step(&self) -> bool {
        match self {
            Self::None | Self::Viterbi(_) => true,
            Self::Ldpc(_) => false,
        }
    }

    pub fn decode(&mut self, symbols: &[SoftSymbol]) -> Vec<bool> {
        self.decide(symbols).into_iter().map(|decided| decided.value).collect()
    }

    pub fn decide(&mut self, symbols: &[SoftSymbol]) -> Vec<Decided> {
        match self {
            Self::Viterbi(decoder) => symbols
                .iter()
                .flat_map(|symbol| symbol.llr.into_iter().take(usize::from(symbol.num_bits)))
                .filter_map(|llr| {
                    decoder.push(llr).map(|value| Decided { value, fit: decoder.agreement.fit() })
                })
                .collect(),
            Self::None => hard_bits(symbols).map(Decided::agreed).collect(),
            Self::Ldpc(decoder) => hard_bits(symbols)
                .filter_map(|bit| decoder.push(bit))
                .flatten()
                .flat_map(|byte| (0..8).rev().map(move |n| byte & (1 << n) != 0))
                .map(Decided::agreed)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests;
