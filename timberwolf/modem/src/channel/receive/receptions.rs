// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;

use super::Event;
use crate::framing::Framing;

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

#[derive(Clone, Default)]
pub struct Receptions(Arc<Mutex<Recent>>);

impl Receptions {
    pub(super) fn report(&self, mut events: Vec<Event>) -> Vec<Event> {
        let mut recent = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        recent.retain_new(&mut events, |framing| framing == Framing::Fx25);
        recent.retain_new(&mut events, |framing| framing != Framing::Fx25);
        events
    }
}

#[derive(Default)]
struct Recent(VecDeque<Reception>);

impl Recent {
    fn retain_new(&mut self, events: &mut Vec<Event>, among: impl Fn(Framing) -> bool) {
        events.retain(|event| match event {
            Event::Decoded { framing, payload, samples, .. } if among(*framing) => {
                self.is_new(payload, samples)
            }
            Event::Decoded { .. } | Event::Rejected(_) => true,
        });
    }

    fn is_new(&mut self, payload: &Bytes, samples: &Range<u64>) -> bool {
        let known = self.0.iter_mut().find(|reception| reception.includes(payload, samples));
        if let Some(reception) = known {
            reception.widen(samples);
            return false;
        }
        if self.0.len() == REMEMBERED {
            self.0.pop_front();
        }
        self.0.push_back(Reception { payload: payload.clone(), samples: samples.clone() });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(payload: &'static [u8], samples: Range<u64>) -> Event {
        Event::Decoded {
            framing: Framing::Hdlc,
            payload: Bytes::from_static(payload),
            corrections: None,
            samples,
        }
    }

    fn reported(decodes: Vec<Event>) -> Vec<Result<Vec<u8>, Framing>> {
        Receptions::default().report(decodes).into_iter().map(Event::outcome).collect()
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

    fn in_a_block(payload: &'static [u8], corrections: usize, samples: Range<u64>) -> Event {
        Event::Decoded {
            framing: Framing::Fx25,
            payload: Bytes::from_static(payload),
            corrections: Some(corrections),
            samples,
        }
    }

    fn framed(events: Vec<Event>) -> Vec<(Framing, Vec<u8>, Option<usize>)> {
        events
            .into_iter()
            .filter_map(|event| match event {
                Event::Decoded { framing, payload, corrections, .. } => {
                    Some((framing, payload.to_vec(), corrections))
                }
                Event::Rejected(_) => None,
            })
            .collect()
    }

    #[test]
    fn of_copies_reported_together_the_fx25_decode_is_kept_and_the_frames_stay_in_order() {
        let reported = Receptions::default().report(vec![
            decoded(b"SABM", 100..200),
            decoded(b"UA", 316..416),
            in_a_block(b"UA", 2, 300..700),
            decoded(b"UA", 317..417),
            decoded(b"DM", 720..820),
        ]);
        assert_eq!(
            framed(reported),
            [
                (Framing::Hdlc, b"SABM".to_vec(), None),
                (Framing::Fx25, b"UA".to_vec(), Some(2)),
                (Framing::Hdlc, b"DM".to_vec(), None),
            ]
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
        let receptions = Receptions::default();
        assert_eq!(receptions.report(vec![decoded(b"long", 0..39424)]).len(), 1);
        for index in 0..308 {
            let start = 128 * index;
            assert_eq!(receptions.report(vec![decoded(b"UA", start..start + 120)]).len(), 1);
        }
        assert_eq!(receptions.report(vec![decoded(b"long", 0..39424)]).len(), 0);
    }
}
