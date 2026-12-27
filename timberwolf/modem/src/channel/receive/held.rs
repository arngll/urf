// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use super::*;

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
