// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::ops::Range;

use bytes::Bytes;

use super::Event;

const REMEMBERED: usize = 512;

struct Reception {
    payload: Bytes,
    samples: Range<u64>,
}

impl Reception {
    fn includes(&self, payload: &Bytes, samples: &Range<u64>) -> bool {
        self.samples.start < samples.end
            && samples.start < self.samples.end
            && self.payload == *payload
    }

    fn widen(&mut self, samples: &Range<u64>) {
        self.samples = self.samples.start.min(samples.start)..self.samples.end.max(samples.end);
    }
}

#[derive(Default)]
pub(super) struct Receptions {
    recent: VecDeque<Reception>,
}

impl Receptions {
    pub(super) fn report(&mut self, mut events: Vec<Event>) -> Vec<Event> {
        events.retain(|event| match event {
            Event::Decoded { payload, samples, .. } => self.is_new(payload, samples),
            Event::Rejected(_) => true,
        });
        events
    }

    fn is_new(&mut self, payload: &Bytes, samples: &Range<u64>) -> bool {
        let known = self.recent.iter_mut().find(|reception| reception.includes(payload, samples));
        if let Some(reception) = known {
            reception.widen(samples);
            return false;
        }
        if self.recent.len() == REMEMBERED {
            self.recent.pop_front();
        }
        self.recent.push_back(Reception { payload: payload.clone(), samples: samples.clone() });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framing::Framing;

    fn decoded(payload: &'static [u8], samples: Range<u64>) -> Event {
        Event::Decoded {
            framing: Framing::Hdlc,
            payload: Bytes::from_static(payload),
            corrections: None,
            samples,
        }
    }

    fn reported(decodes: Vec<Event>) -> Vec<Result<Vec<u8>, Framing>> {
        let mut receptions = Receptions::default();
        receptions.report(decodes).into_iter().map(Event::outcome).collect()
    }

    #[test]
    fn decodes_of_the_same_octets_from_overlapping_samples_are_one_reception() {
        assert_eq!(
            reported(vec![decoded(b"UA", 100..200), decoded(b"UA", 199..299)]),
            [Ok(b"UA".to_vec())]
        );
    }

    #[test]
    fn decodes_of_the_same_octets_from_samples_apart_are_two_receptions() {
        assert_eq!(
            reported(vec![decoded(b"UA", 100..200), decoded(b"UA", 200..300)]),
            [Ok(b"UA".to_vec()), Ok(b"UA".to_vec())]
        );
        assert_eq!(
            reported(vec![decoded(b"UA", 200..300), decoded(b"UA", 100..200)]),
            [Ok(b"UA".to_vec()), Ok(b"UA".to_vec())]
        );
    }

    #[test]
    fn a_copy_is_compared_with_every_sample_its_reception_was_decoded_from() {
        assert_eq!(
            reported(vec![
                decoded(b"UA", 300..400),
                decoded(b"UA", 250..500),
                decoded(b"UA", 450..550),
                decoded(b"UA", 200..260),
            ]),
            [Ok(b"UA".to_vec())]
        );
    }

    #[test]
    fn decodes_of_different_octets_from_the_same_samples_are_two_receptions() {
        assert_eq!(
            reported(vec![decoded(b"UA", 100..200), decoded(b"DM", 100..200)]),
            [Ok(b"UA".to_vec()), Ok(b"DM".to_vec())]
        );
    }

    #[test]
    fn every_rejected_frame_is_reported() {
        assert_eq!(
            reported(vec![Event::Rejected(Framing::Fx25), Event::Rejected(Framing::Fx25)]),
            [Err(Framing::Fx25), Err(Framing::Fx25)]
        );
    }

    #[test]
    fn a_copy_is_known_after_as_many_other_receptions_as_the_longest_frame_can_overlap() {
        let mut receptions = Receptions::default();
        assert_eq!(receptions.report(vec![decoded(b"long", 0..39424)]).len(), 1);
        for index in 0..308 {
            let start = 128 * index;
            assert_eq!(receptions.report(vec![decoded(b"UA", start..start + 120)]).len(), 1);
        }
        assert_eq!(receptions.report(vec![decoded(b"long", 0..39424)]).len(), 0);
    }
}
