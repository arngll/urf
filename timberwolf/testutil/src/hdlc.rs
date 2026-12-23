// SPDX-License-Identifier: ISC

use twl2::hdlc::HdlcDecoder;

const MAX_FRAME: usize = 4096;

pub struct Receiver {
    decoder: HdlcDecoder,
    buffer: [u8; MAX_FRAME],
}

impl Receiver {
    pub fn new() -> Self {
        Self { decoder: HdlcDecoder::new(), buffer: [0; MAX_FRAME] }
    }

    pub fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        match self.decoder.push_bit(bit, &mut self.buffer) {
            Ok(frame) => frame.map(|frame| frame.to_vec()),
            Err(_) => {
                self.decoder = HdlcDecoder::new();
                None
            }
        }
    }
}

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIGURE_3_4: &[u8] = b"\x98\x94\x6e\xa0\x40\x40\xe0\x98\x6e\x98\x8a\x9a\x40\x61\x3e\xf0";
    const FLAG_ABORT_AND_FIGURE_3_4: &str = "01111110 0100 1111111 1111110 \
         00011001 00101001 01110110 00000101 00000010 00000010 00000111 \
         00011001 01110110 00011001 01010001 01011001 00000010 10000110 \
         011111000 00001111 01110111 000111110 01111110";

    #[test]
    fn six_ones_and_a_zero_after_an_abort_open_the_next_frame() {
        let mut receiver = Receiver::new();
        let frames: Vec<Vec<u8>> = FLAG_ABORT_AND_FIGURE_3_4
            .chars()
            .filter(|c| !c.is_whitespace())
            .filter_map(|c| receiver.push(c == '1'))
            .collect();
        assert_eq!(frames, [FIGURE_3_4]);
    }
}
