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
