// SPDX-License-Identifier: ISC

use super::{LDPCCode, decode, encode};

const MARKER: u64 = 0x0347_76c7_2728_95b0;

/// Wire bits `encode_bits` makes of `bits`: a marker and a codeword for
/// each 256 bits begun, then 8 zero octets.
pub fn coded_len(bits: usize) -> usize {
    if bits == 0 {
        return 0;
    }
    bits.div_ceil(256) * (8 + 64) * 8 + 64
}

pub fn encode_bits(bits: &[bool]) -> Vec<bool> {
    let mut wire = Vec::new();
    for chunk in bits.chunks(256) {
        let mut data = [0u8; 32];
        for (index, bit) in chunk.iter().enumerate() {
            data[index / 8] |= u8::from(*bit) << (7 - index % 8);
        }
        wire.extend(MARKER.to_be_bytes());
        wire.extend(encode(LDPCCode::TC512, &data));
    }
    if !bits.is_empty() {
        wire.extend([0; 8]);
    }
    wire.into_iter()
        .flat_map(|byte| (0..8).rev().map(move |n| byte & (1 << n) != 0))
        .collect()
}

enum State {
    Search,
    Block { bytes: [u8; 64], bits: usize },
}

pub struct Receiver {
    marker: u64,
    bits: u8,
    state: State,
}

impl Default for Receiver {
    fn default() -> Self {
        Self {
            marker: 0,
            bits: 0,
            state: State::Search,
        }
    }
}

impl Receiver {
    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        self.marker = (self.marker << 1) | u64::from(bit);
        self.bits = (self.bits + 1).min(64);
        match &mut self.state {
            State::Search => {
                if self.bits == 64 && self.marker == MARKER {
                    self.state = State::Block {
                        bytes: [0; 64],
                        bits: 0,
                    };
                }
                None
            }
            State::Block { bytes, bits } => {
                bytes[*bits / 8] |= u8::from(bit) << (7 - *bits % 8);
                *bits += 1;
                if *bits < 512 {
                    return None;
                }
                let decoded = decode(LDPCCode::TC512, bytes, 100);
                self.state = State::Search;
                decoded
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coded_len_is_what_encode_bits_makes() {
        for bits in [0, 1, 256, 257, 700] {
            assert_eq!(
                coded_len(bits),
                encode_bits(&vec![true; bits]).len(),
                "{bits}"
            );
        }
    }

    fn bits(bytes: &[u8]) -> Vec<bool> {
        bytes
            .iter()
            .flat_map(|byte| (0..8).rev().map(move |bit| byte & (1 << bit) != 0))
            .collect()
    }

    #[test]
    fn marker_prefix_survives_the_previous_block_boundary() {
        let mut wire = encode_bits(&bits(&[0x55; 32]));
        wire.truncate(64 + 512 - 2);
        wire.extend(encode_bits(&bits(&[0x11; 32])));
        let mut receiver = Receiver::default();
        let actual: Vec<_> = wire
            .into_iter()
            .filter_map(|bit| receiver.push(bit))
            .collect();
        assert_eq!(actual, vec![vec![0x55; 32], vec![0x11; 32]]);
    }

    #[test]
    fn marker_inside_a_codeword_does_not_restart_reception() {
        let first = [
            0x03, 0x47, 0x76, 0xc7, 0x27, 0x28, 0x95, 0xb0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let input: Vec<_> = first.into_iter().chain([0x33; 32]).collect();
        let mut receiver = Receiver::default();
        let actual: Vec<_> = encode_bits(&bits(&input))
            .into_iter()
            .filter_map(|bit| receiver.push(bit))
            .collect();
        assert_eq!(actual, vec![first.to_vec(), vec![0x33; 32]]);
    }

    #[test]
    fn consecutive_transmissions_preserve_the_first_block() {
        let first = [false; 256];
        let second: Vec<bool> = (0..256).map(|bit| bit % 8 == 7).collect();
        let wire = encode_bits(&first).into_iter().chain(encode_bits(&second));
        let mut receiver = Receiver::default();
        let actual: Vec<Vec<u8>> = wire.filter_map(|bit| receiver.push(bit)).collect();
        assert_eq!(actual, vec![vec![0; 32], vec![1; 32]]);
    }
}
