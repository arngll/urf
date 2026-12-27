// SPDX-License-Identifier: ISC

use super::constellation::{Constellation, SoftSymbol};
use super::viterbi::{self, Stream, TAIL};
use crate::fec::ldpc::stream;

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::Display, strum::EnumString)]
#[strum(serialize_all = "kebab-case")]
pub enum Code {
    None,
    ViterbiK7,
    LdpcTc512,
}

impl Code {
    pub fn encoder(self) -> Encoder {
        match self {
            Self::None => Encoder::None,
            Self::ViterbiK7 => Encoder::Viterbi(viterbi::Encoder::default()),
            Self::LdpcTc512 => Encoder::Ldpc(stream::Encoder::default()),
        }
    }

    #[cfg(test)]
    pub(crate) fn encode(self, bits: &[bool]) -> Vec<bool> {
        let mut encoder = self.encoder();
        let mut sent = encoder.encode(bits);
        sent.extend(encoder.finish());
        sent
    }

    /// Returns the period of a preamble's pattern, in QPSK symbols.
    pub(super) fn qpsk_symbols_per_octet(self) -> f32 {
        match self {
            Self::None | Self::LdpcTc512 => 4.0,
            Self::ViterbiK7 => 8.0,
        }
    }

    /// Returns the number of channel bits that an encoder produces for
    /// `bits` data bits.
    pub(crate) fn coded_len(self, bits: usize) -> usize {
        match self {
            Self::None => bits,
            Self::ViterbiK7 => 2 * (bits + TAIL),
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

    /// Returns a decoder for each way that a receiver of `constellation`'s
    /// symbols can split the channel bits into code symbols.  There is only
    /// one way, except for the K=7 code on BPSK, where a pair of bits can
    /// start on either symbol.
    pub fn decoders(self, constellation: Constellation) -> Vec<Decoder> {
        match (self, constellation) {
            (Self::ViterbiK7, Constellation::Bpsk) => vec![
                Decoder::Viterbi(Box::default()),
                Decoder::Viterbi(Box::new(Viterbi {
                    // Fill the first half of the first pair with an erasure, so
                    // that every pair starts one bit later.
                    pending: Some(0.0),
                    ..Viterbi::default()
                })),
            ],
            _ => vec![self.decoder()],
        }
    }
}

pub enum Encoder {
    None,
    Viterbi(viterbi::Encoder),
    Ldpc(stream::Encoder),
}

impl Encoder {
    pub fn encode(&mut self, bits: &[bool]) -> Vec<bool> {
        match self {
            Self::None => bits.to_vec(),
            Self::Viterbi(encoder) => coded_pairs(encoder, bits),
            Self::Ldpc(encoder) => encoder.encode(bits),
        }
    }

    pub fn finish(&mut self) -> Vec<bool> {
        match self {
            Self::None => Vec::new(),
            Self::Viterbi(encoder) => coded_pairs(encoder, &[false; TAIL]),
            Self::Ldpc(encoder) => encoder.finish(),
        }
    }
}

fn coded_pairs(encoder: &mut viterbi::Encoder, bits: &[bool]) -> Vec<bool> {
    bits.iter()
        .flat_map(|&bit| {
            let (first, second) = encoder.push(bit);
            [first, second]
        })
        .collect()
}

pub enum Decoder {
    None,
    Viterbi(Box<Viterbi>),
    Ldpc(stream::Receiver),
}

/// A streaming Viterbi decoder whose input is one channel LLR at a time.  A
/// BPSK symbol gives only one LLR, so the pair of LLRs for one code symbol
/// comes from two BPSK symbols.
#[derive(Default)]
pub struct Viterbi {
    stream: Stream,
    pending: Option<f32>,
    agreement: Agreement,
}

impl Viterbi {
    fn push(&mut self, llr: f32) -> Option<bool> {
        let Some(first) = self.pending.take() else {
            self.pending = Some(llr);
            return None;
        };
        let bit = self.stream.push(first, llr);
        self.agreement.push(self.stream.gain(), first.abs() + llr.abs());
        bit
    }
}

const AGREEMENT_STEPS: f32 = 256.0;

const AGREEING_ABOVE: f32 = 0.85;

const NOISE_FITS_UP_TO: f32 = 0.88;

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

    pub fn channel_bits_per_data_bit(&self) -> f64 {
        match self {
            Self::None => 1.0,
            Self::Viterbi(_) => 2.0,
            Self::Ldpc(_) => stream::BLOCK_CHANNEL_BITS as f64 / stream::BLOCK_DATA_BITS as f64,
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
                .flat_map(twl2::bits::msb_first_of)
                .map(Decided::agreed)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests;
