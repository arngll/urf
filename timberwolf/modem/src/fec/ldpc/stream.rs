// SPDX-License-Identifier: MIT

use super::{LDPCCode, decode, encode};

const MARKER: u64 = 0x0347_76c7_2728_95b0;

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
    Search { marker: u64, bits: u8 },
    Block { bytes: [u8; 64], bits: usize },
}

pub struct Receiver {
    state: State,
}

impl Default for Receiver {
    fn default() -> Self {
        Self {
            state: State::Search { marker: 0, bits: 0 },
        }
    }
}

impl Receiver {
    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        match &mut self.state {
            State::Search { marker, bits } => {
                *marker = (*marker << 1) | u64::from(bit);
                *bits = (*bits + 1).min(64);
                if *bits == 64 && *marker == MARKER {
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
                *self = Self::default();
                decoded
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
