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
    pub(super) fn encode(self, bits: &[bool]) -> Vec<bool> {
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
}

impl Viterbi {
    fn push(&mut self, llr: f32) -> Option<bool> {
        match self.pending.take() {
            Some(first) => self.stream.push(first, llr),
            None => {
                self.pending = Some(llr);
                None
            }
        }
    }
}

fn hard_bits(symbols: &[SoftSymbol]) -> impl Iterator<Item = bool> + '_ {
    symbols.iter().flat_map(|symbol| {
        (0..symbol.num_bits)
            .rev()
            .map(move |bit| symbol.bits & (1 << bit) != 0)
    })
}

impl Decoder {
    pub fn decode(&mut self, symbols: &[SoftSymbol]) -> Vec<bool> {
        match self {
            Self::None => hard_bits(symbols).collect(),
            Self::Viterbi(decoder) => symbols
                .iter()
                .flat_map(|symbol| symbol.llr.into_iter().take(usize::from(symbol.num_bits)))
                .filter_map(|llr| decoder.push(llr))
                .collect(),
            Self::Ldpc(decoder) => hard_bits(symbols)
                .filter_map(|bit| decoder.push(bit))
                .flatten()
                .flat_map(|byte| (0..8).rev().map(move |n| byte & (1 << n) != 0))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests;
