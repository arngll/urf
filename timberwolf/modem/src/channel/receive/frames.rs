// SPDX-License-Identifier: ISC

use super::Event;
use crate::framing::Framing;
use twl2::{
    fx25::Fx25Decoder,
    hdlc::HdlcDecoder,
    il2p::{Il2pDecoder, TrailingCrc},
};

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
                .and(Some(Il2pDecoder::new(TrailingCrc::Absent))),
            buffer: [0; 4096],
        }
    }

    pub(super) fn push(&mut self, decoded: bool, raw: bool, events: &mut Vec<Event>) {
        if let Some(hdlc) = &mut self.hdlc {
            match hdlc.push_bit(decoded, &mut self.buffer) {
                Ok(Some(payload)) => events.push(Event::Decoded {
                    framing: Framing::Hdlc,
                    payload,
                    corrections: 0,
                }),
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
        if let Some(il2p) = &mut self.il2p {
            match il2p.push_bit(raw) {
                Ok(Some(frame)) => events.push(Event::Decoded {
                    framing: Framing::Il2p(TrailingCrc::Absent),
                    payload: frame.data,
                    corrections: frame.rs_corrections,
                }),
                Ok(None) => {}
                Err(_) => events.push(Event::Rejected(Framing::Il2p(TrailingCrc::Absent))),
            }
        }
    }
}
