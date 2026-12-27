// SPDX-License-Identifier: ISC

use super::Event;
use crate::framing::Framing;

#[derive(Default)]
pub(super) struct Held(Vec<Event>);

impl Held {
    pub(super) fn settle(&mut self, heard: Vec<Event>, block_began: Option<u64>) -> Vec<Event> {
        let waiting = std::mem::take(&mut self.0);
        let (held, settled) = waiting
            .into_iter()
            .chain(heard)
            .partition(|event| block_began.is_some_and(|began| may_be_inside(event, began)));
        self.0 = held;
        settled
    }
}

fn may_be_inside(event: &Event, block_began: u64) -> bool {
    match event {
        Event::Decoded { framing: Framing::Hdlc, samples, .. } => samples.start >= block_began,
        Event::Decoded { .. } | Event::Rejected(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use super::*;
    use bytes::Bytes;
    use twl2::il2p::TrailingCrc;

    const UA: &[u8] = b"UA";

    fn decoded(framing: Framing, samples: Range<u64>) -> Event {
        Event::Decoded { framing, payload: Bytes::from_static(UA), corrections: None, samples }
    }

    fn settled(held: &mut Held, heard: Vec<Event>, block_began: Option<u64>) -> Vec<Framing> {
        held.settle(heard, block_began)
            .into_iter()
            .map(|event| match event {
                Event::Decoded { framing, .. } | Event::Rejected(framing) => framing,
            })
            .collect()
    }

    #[test]
    fn an_hdlc_frame_inside_a_block_is_held_until_the_block_has_been_collected() {
        let mut held = Held::default();
        assert_eq!(settled(&mut held, vec![decoded(Framing::Hdlc, 164..456)], Some(148)), []);
        assert_eq!(settled(&mut held, vec![], Some(148)), []);
        assert_eq!(settled(&mut held, vec![], None), [Framing::Hdlc]);
        assert_eq!(settled(&mut held, vec![], None), []);
    }

    #[test]
    fn a_held_frame_comes_before_what_was_heard_after_it() {
        let mut held = Held::default();
        assert_eq!(settled(&mut held, vec![decoded(Framing::Hdlc, 164..456)], Some(148)), []);
        assert_eq!(
            settled(&mut held, vec![decoded(Framing::Fx25, 148..916)], None),
            [Framing::Hdlc, Framing::Fx25]
        );
    }

    #[test]
    fn an_hdlc_frame_that_ended_before_the_block_began_is_not_held() {
        let mut held = Held::default();
        let before = decoded(Framing::Hdlc, 100..148);
        assert_eq!(settled(&mut held, vec![before], Some(148)), [Framing::Hdlc]);
    }

    #[test]
    fn an_hdlc_frame_that_had_begun_when_a_tag_matched_inside_it_is_not_held() {
        let mut held = Held::default();
        let around = decoded(Framing::Hdlc, 100..456);
        assert_eq!(settled(&mut held, vec![around], Some(148)), [Framing::Hdlc]);
    }

    #[test]
    fn a_frame_held_for_one_block_is_not_held_for_the_next() {
        let mut held = Held::default();
        assert_eq!(settled(&mut held, vec![decoded(Framing::Hdlc, 164..456)], Some(148)), []);
        assert_eq!(settled(&mut held, vec![], Some(1044)), [Framing::Hdlc]);
    }

    #[test]
    fn only_hdlc_frames_are_held() {
        let mut held = Held::default();
        let il2p = Framing::Il2p(TrailingCrc::Absent);
        let heard = vec![
            decoded(Framing::Fx25, 148..916),
            decoded(il2p, 200..400),
            Event::Rejected(Framing::Hdlc),
        ];
        assert_eq!(settled(&mut held, heard, Some(148)), [Framing::Fx25, il2p, Framing::Hdlc]);
    }
}
