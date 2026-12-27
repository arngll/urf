// SPDX-License-Identifier: ISC

use std::ops::Range;

use super::Event;
use super::clock::stretch;
use crate::framing::Framing;
use twl2::fx25::Fx25Decoder;
use twl2::hdlc::{HdlcDecoder, Opening};
use twl2::il2p::{Il2pDecoder, Il2pError, Il2pFrame, TrailingCrc};

const FLAG_BITS: usize = 8;

pub(super) struct Frames {
    hdlc: Option<HdlcDecoder>,
    fx25: Option<Fx25Decoder>,
    il2p: Option<Il2pDecoder>,
    buffer: [u8; 4096],
    samples_per_bit: f64,
    ended: f64,
}

impl Frames {
    pub(super) fn new(framings: &[Framing], samples_per_bit: f64) -> Self {
        Self {
            hdlc: framings
                .iter()
                .any(|framing| matches!(framing, Framing::Hdlc | Framing::Fx25))
                .then(HdlcDecoder::new),
            fx25: framings.contains(&Framing::Fx25).then(Fx25Decoder::new),
            il2p: framings
                .iter()
                .copied()
                .find_map(Framing::il2p_trailing_crc)
                .map(Il2pDecoder::new),
            buffer: [0; 4096],
            samples_per_bit,
            ended: 0.0,
        }
    }

    pub(super) fn samples_per_bit(&self) -> f64 {
        self.samples_per_bit
    }

    pub(super) fn hdlc_opening(&self) -> Option<Opening> {
        self.hdlc.as_ref().and_then(HdlcDecoder::opening)
    }

    pub(super) fn block_began(&self) -> Option<u64> {
        let collected = self.fx25.as_ref()?.collected_bits()?;
        Some(stretch(self.ended, collected, self.samples_per_bit).start)
    }

    pub(super) fn push(&mut self, decoded: bool, raw: bool, ended: f64, events: &mut Vec<Event>) {
        self.push_framed(decoded, ended, events);
        if let Some(il2p) = &mut self.il2p {
            let outcome = il2p.push_bit(raw);
            il2p_event(il2p.crc(), outcome, ended, self.samples_per_bit, events);
        }
    }

    pub(super) fn push_soft(
        &mut self,
        bit: bool,
        reliability: f32,
        ended: f64,
        events: &mut Vec<Event>,
    ) {
        self.push_framed(bit, ended, events);
        if let Some(il2p) = &mut self.il2p {
            let outcome = il2p.push_soft(bit, reliability);
            il2p_event(il2p.crc(), outcome, ended, self.samples_per_bit, events);
        }
    }

    fn push_framed(&mut self, decoded: bool, ended: f64, events: &mut Vec<Event>) {
        self.ended = ended;
        if let Some(hdlc) = &mut self.hdlc {
            let bits_since_opening = hdlc.opening().map_or(0, |opening| opening.age as usize + 1);
            match hdlc.push_bit(decoded, &mut self.buffer) {
                Ok(Some(payload)) => events.push(Event::Decoded {
                    framing: Framing::Hdlc,
                    payload,
                    corrections: None,
                    samples: between_flags(ended, bits_since_opening, self.samples_per_bit),
                }),
                Ok(None) => {}
                Err(_) => events.push(Event::Rejected(Framing::Hdlc)),
            }
        }
        if let Some(fx25) = &mut self.fx25 {
            match fx25.push_bit(decoded) {
                Ok(Some(frame)) => events.push(Event::Decoded {
                    framing: Framing::Fx25,
                    payload: frame.data,
                    corrections: Some(frame.rs_corrections),
                    samples: stretch(ended, frame.block_octets * 8, self.samples_per_bit),
                }),
                Ok(None) => {}
                Err(_) => events.push(Event::Rejected(Framing::Fx25)),
            }
        }
    }
}

fn between_flags(ended: f64, bits_since_opening: usize, samples_per_bit: f64) -> Range<u64> {
    let closing_flag_began = ended - FLAG_BITS as f64 * samples_per_bit;
    stretch(closing_flag_began, bits_since_opening.saturating_sub(FLAG_BITS), samples_per_bit)
}

fn il2p_event(
    crc: TrailingCrc,
    outcome: Result<Option<Il2pFrame>, Il2pError>,
    ended: f64,
    samples_per_bit: f64,
    events: &mut Vec<Event>,
) {
    match outcome {
        Ok(Some(frame)) => events.push(Event::Decoded {
            framing: Framing::Il2p(crc),
            payload: frame.data,
            corrections: Some(frame.rs_corrections),
            samples: stretch(ended, frame.octets_after_sync * 8, samples_per_bit),
        }),
        Ok(None) => {}
        Err(_) => events.push(Event::Rejected(Framing::Il2p(crc))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use twl2::il2p::FecLevelBit;

    const FIGURE_3_4: &[u8] = b"\x98\x94\x6e\xa0\x40\x40\xe0\x98\x6e\x98\x8a\x9a\x40\x61\x3e\xf0";

    const FLAG_ABORT_AND_FIGURE_3_4: &str = "01111110 0100 1111111 1111110 \
         00011001 00101001 01110110 00000101 00000010 00000010 00000111 \
         00011001 01110110 00011001 01010001 01011001 00000010 10000110 \
         011111000 00001111 \
         01110111 000111110 \
         01111110";

    fn heard(
        framings: &[Framing],
        bits: &[bool],
        push: impl Fn(&mut Frames, bool, f64, &mut Vec<Event>),
    ) -> Vec<Event> {
        let mut frames = Frames::new(framings, 2.0);
        let mut events = Vec::new();
        for (&bit, ended) in bits.iter().zip((1..).map(|count| 2.0 * f64::from(count))) {
            push(&mut frames, bit, ended, &mut events);
        }
        events
    }

    fn flag_abort_and_figure_3_4() -> Vec<bool> {
        FLAG_ABORT_AND_FIGURE_3_4.chars().filter(|c| !c.is_whitespace()).map(|c| c == '1').collect()
    }

    fn outcomes(events: Vec<Event>) -> Vec<Result<Vec<u8>, Framing>> {
        events.into_iter().map(Event::outcome).collect()
    }

    #[test]
    fn a_frame_whose_flag_directly_follows_an_abort_is_received() {
        let expected = [Err(Framing::Hdlc), Ok(FIGURE_3_4.to_vec())];
        let bits = flag_abort_and_figure_3_4();
        let hard = heard(&[Framing::Hdlc], &bits, |frames, bit, ended, events| {
            frames.push(bit, bit, ended, events);
        });
        assert_eq!(outcomes(hard), expected);
        let soft = heard(&[Framing::Hdlc], &bits, |frames, bit, ended, events| {
            frames.push_soft(bit, 1.0, ended, events);
        });
        assert_eq!(outcomes(soft), expected);
    }

    fn stretches(framings: &[Framing], bits: &[bool]) -> Vec<(Framing, Range<u64>)> {
        heard(framings, bits, |frames, bit, ended, events| frames.push(bit, bit, ended, events))
            .into_iter()
            .filter_map(|event| match event {
                Event::Decoded { framing, samples, .. } => Some((framing, samples)),
                Event::Rejected(_) => None,
            })
            .collect()
    }

    fn after_ten_zeros(frame: &[u8], framing: Framing) -> Vec<bool> {
        [vec![false; 10], crate::framing::frame(frame, framing, FecLevelBit::Clear).unwrap()]
            .concat()
    }

    #[test]
    fn an_hdlc_frame_s_stretch_is_the_bits_between_its_flags() {
        assert_eq!(
            stretches(&[Framing::Hdlc], &flag_abort_and_figure_3_4()),
            [(Framing::Hdlc, 52..344)]
        );
    }

    #[test]
    fn an_fx25_frame_s_stretch_is_its_block_which_contains_the_hdlc_frame_s() {
        assert_eq!(
            stretches(&[Framing::Hdlc, Framing::Fx25], &after_ten_zeros(FIGURE_3_4, Framing::Fx25)),
            [(Framing::Hdlc, 164..456), (Framing::Fx25, 148..916)]
        );
    }

    #[test]
    fn a_channel_with_fx25_alone_hears_a_plain_hdlc_frame() {
        assert_eq!(
            stretches(&[Framing::Fx25], &flag_abort_and_figure_3_4()),
            [(Framing::Hdlc, 52..344)]
        );
    }

    #[test]
    fn a_block_is_being_collected_from_the_end_of_its_tag_to_its_last_bit() {
        let mut frames = Frames::new(&[Framing::Fx25], 2.0);
        let mut collecting = Vec::new();
        for (bit, ended) in
            after_ten_zeros(FIGURE_3_4, Framing::Fx25).into_iter().zip((2..).step_by(2))
        {
            frames.push(bit, bit, f64::from(ended), &mut Vec::new());
            collecting.extend(frames.block_began().map(|began| (ended, began)));
        }
        let expected: Vec<(i32, u64)> = (148..916).step_by(2).map(|ended| (ended, 148)).collect();
        assert_eq!(collecting, expected);
    }

    const RECEIVE_READY: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\xe0\x9c\x60\x86\x82\x98\x98\x61\x41";

    const UI_FRAME: &[u8] =
        b"\x82\xa0\xa4\xa6\x40\x40\xe0\x9c\x60\x86\x82\x98\x98\x61\x03\xf0hello";

    #[test]
    fn an_il2p_frame_s_stretch_is_everything_after_its_sync_word() {
        let il2p = Framing::Il2p(TrailingCrc::Absent);
        let il2pc = Framing::Il2p(TrailingCrc::Present);
        let stretch = |frame, framing| stretches(&[framing], &after_ten_zeros(frame, framing));
        assert_eq!(stretch(RECEIVE_READY, il2p), [(il2p, 68..308)]);
        assert_eq!(stretch(RECEIVE_READY, il2pc), [(il2pc, 68..372)]);
        assert_eq!(stretch(UI_FRAME, il2p), [(il2p, 68..644)]);
        assert_eq!(stretch(UI_FRAME, il2pc), [(il2pc, 68..708)]);
    }
}
