// SPDX-License-Identifier: ISC

use super::constellation::SoftSymbol;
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
}

pub enum Decoder {
    None,
    Viterbi(Box<Stream>),
    Ldpc(stream::Receiver),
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
                .filter(|symbol| symbol.num_bits == 2)
                .filter_map(|symbol| decoder.push(symbol.llr[0], symbol.llr[1]))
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
