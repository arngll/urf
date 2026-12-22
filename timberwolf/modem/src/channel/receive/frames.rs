// SPDX-License-Identifier: ISC

use super::Event;
use crate::framing::Framing;
use twl2::fx25::Fx25Decoder;
use twl2::hdlc::{HdlcDecoder, Opening};
use twl2::il2p::{Il2pDecoder, Il2pError, Il2pFrame, TrailingCrc};

pub(super) struct Frames {
    hdlc: Option<HdlcDecoder>,
    fx25: Option<Fx25Decoder>,
    il2p: Option<Il2pDecoder>,
    buffer: [u8; 4096],
}

impl Frames {
    pub(super) fn new(framings: &[Framing]) -> Self {
        Self {
            hdlc: framings.contains(&Framing::Hdlc).then(HdlcDecoder::new),
            fx25: framings.contains(&Framing::Fx25).then(Fx25Decoder::new),
            il2p: framings
                .iter()
                .copied()
                .find_map(Framing::il2p_trailing_crc)
                .map(Il2pDecoder::new),
            buffer: [0; 4096],
        }
    }

    pub(super) fn hdlc_opening(&self) -> Option<Opening> {
        self.hdlc.as_ref().and_then(HdlcDecoder::opening)
    }

    pub(super) fn push(&mut self, decoded: bool, raw: bool, events: &mut Vec<Event>) {
        self.push_framed(decoded, events);
        if let Some(il2p) = &mut self.il2p {
            let outcome = il2p.push_bit(raw);
            il2p_event(il2p.crc(), outcome, events);
        }
    }

    pub(super) fn push_soft(&mut self, bit: bool, reliability: f32, events: &mut Vec<Event>) {
        self.push_framed(bit, events);
        if let Some(il2p) = &mut self.il2p {
            let outcome = il2p.push_soft(bit, reliability);
            il2p_event(il2p.crc(), outcome, events);
        }
    }

    fn push_framed(&mut self, decoded: bool, events: &mut Vec<Event>) {
        if let Some(hdlc) = &mut self.hdlc {
            match hdlc.push_bit(decoded, &mut self.buffer) {
                Ok(Some(payload)) => {
                    events.push(Event::Decoded { framing: Framing::Hdlc, payload, corrections: 0 })
                }
                Ok(None) => {}
                Err(_) => {
                    events.push(Event::Rejected(Framing::Hdlc));
                    *hdlc = HdlcDecoder::new();
                }
            }
        }
        if let Some(fx25) = &mut self.fx25 {
            match fx25.push_bit(decoded) {
                Ok(Some(frame)) => events.push(Event::Decoded {
                    framing: Framing::Fx25,
                    payload: frame.data,
                    corrections: frame.rs_corrections,
                }),
                Ok(None) => {}
                Err(_) => events.push(Event::Rejected(Framing::Fx25)),
            }
        }
    }
}

fn il2p_event(
    crc: TrailingCrc,
    outcome: Result<Option<Il2pFrame>, Il2pError>,
    events: &mut Vec<Event>,
) {
    match outcome {
        Ok(Some(frame)) => events.push(Event::Decoded {
            framing: Framing::Il2p(crc),
            payload: frame.data,
            corrections: frame.rs_corrections,
        }),
        Ok(None) => {}
        Err(_) => events.push(Event::Rejected(Framing::Il2p(crc))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIGURE_3_4: &[u8] = b"\x98\x94\x6e\xa0\x40\x40\xe0\x98\x6e\x98\x8a\x9a\x40\x61\x3e\xf0";

    const FLAG_ABORT_AND_FIGURE_3_4: &str = "01111110 0100 1111111 1111110 \
         00011001 00101001 01110110 00000101 00000010 00000010 00000111 \
         00011001 01110110 00011001 01010001 01011001 00000010 10000110 \
         011111000 00001111 \
         01110111 000111110 \
         01111110";

    fn heard(push: impl Fn(&mut Frames, bool, &mut Vec<Event>)) -> Vec<Result<Vec<u8>, Framing>> {
        let mut frames = Frames::new(&[Framing::Hdlc]);
        let mut events = Vec::new();
        for bit in FLAG_ABORT_AND_FIGURE_3_4.chars().filter(|c| !c.is_whitespace()) {
            push(&mut frames, bit == '1', &mut events);
        }
        events.into_iter().map(Event::outcome).collect()
    }

    #[test]
    fn a_frame_whose_flag_directly_follows_an_abort_is_received() {
        let expected = [Err(Framing::Hdlc), Ok(FIGURE_3_4.to_vec())];
        assert_eq!(heard(|frames, bit, events| frames.push(bit, bit, events)), expected);
        assert_eq!(heard(|frames, bit, events| frames.push_soft(bit, 1.0, events)), expected);
    }
}
