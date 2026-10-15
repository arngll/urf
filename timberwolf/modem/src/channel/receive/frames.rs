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
