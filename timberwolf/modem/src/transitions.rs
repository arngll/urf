// SPDX-License-Identifier: ISC

use std::f32::consts::TAU;

use crate::iq::Iq;

const TRANSITIONS: usize = 16;
const ASSERT_ALIGNED: f32 = 15.0;
const RELEASE_ALIGNED: f32 = 12.0;
const LONGEST_RUN_BITS: f32 = 16.0;

pub(crate) struct Transitions {
    bits_per_sample: f32,
    phase: f32,
    run_bits: f32,
    recent: [Iq; TRANSITIONS],
    count: usize,
    data: bool,
}

impl Transitions {
    pub(crate) fn new(bits_per_sample: f32) -> Self {
        Self {
            bits_per_sample,
            phase: 0.0,
            run_bits: 0.0,
            recent: [Iq::default(); TRANSITIONS],
            count: 0,
            data: false,
        }
    }

    pub(crate) fn push(&mut self, crossing: Option<f32>) {
        if let Some(into_sample) = crossing {
            self.record(self.phase + into_sample * self.bits_per_sample);
        }
        self.run_bits += self.bits_per_sample;
        if self.run_bits > LONGEST_RUN_BITS {
            self.forget();
        }
        self.phase = (self.phase + self.bits_per_sample).fract();
    }

    fn record(&mut self, instant: f32) {
        self.recent[self.count % TRANSITIONS] = Iq::from_polar(1.0, TAU * instant);
        self.count += 1;
        self.run_bits = 0.0;
        let needed = if self.data { RELEASE_ALIGNED } else { ASSERT_ALIGNED };
        self.data = self.count >= TRANSITIONS && self.aligned() >= needed;
    }

    fn aligned(&self) -> f32 {
        let one_direction =
            |first: usize| -> f32 { self.recent.iter().skip(first).step_by(2).sum::<Iq>().norm() };
        one_direction(0) + one_direction(1)
    }

    pub(crate) fn show_data(&self) -> bool {
        self.data
    }

    pub(crate) fn forget(&mut self) {
        self.count = 0;
        self.run_bits = 0.0;
        self.data = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLES_PER_BIT: usize = 8;

    fn at_eight_samples_a_bit() -> Transitions {
        Transitions::new(1.0 / SAMPLES_PER_BIT as f32)
    }

    fn cross(transitions: &mut Transitions, samples_to_next: &[usize]) {
        for &samples in samples_to_next {
            transitions.push(Some(0.0));
            wait(transitions, samples - 1);
        }
    }

    fn wait(transitions: &mut Transitions, samples: usize) {
        for _ in 0..samples {
            transitions.push(None);
        }
    }

    fn on_a_signal() -> Transitions {
        let mut transitions = at_eight_samples_a_bit();
        cross(&mut transitions, &[SAMPLES_PER_BIT; 16]);
        assert!(transitions.show_data());
        transitions
    }

    #[test]
    fn sixteen_transitions_a_whole_number_of_bits_apart_are_data_and_fifteen_are_not() {
        let mut transitions = at_eight_samples_a_bit();
        cross(&mut transitions, &[8, 56, 8, 56, 8, 56, 8, 56, 8, 56, 8, 56, 8, 56, 8]);
        assert!(!transitions.show_data());
        cross(&mut transitions, &[56]);
        assert!(transitions.show_data());
    }

    #[test]
    fn rising_and_falling_transitions_each_have_an_instant_of_their_own() {
        let mut transitions = at_eight_samples_a_bit();
        cross(&mut transitions, &[5, 11, 5, 11, 5, 11, 5, 11, 5, 11, 5, 11, 5, 11, 5]);
        assert!(!transitions.show_data());
        cross(&mut transitions, &[11]);
        assert!(transitions.show_data());
    }

    #[test]
    fn a_transition_is_timed_within_the_sample_it_falls_in() {
        const SAMPLES_PER_BIT: f32 = 2.25;
        let mut transitions = Transitions::new(1.0 / SAMPLES_PER_BIT);
        for sample in 0..34 {
            let crossing = (0..16)
                .map(|bit| SAMPLES_PER_BIT * bit as f32 - sample as f32)
                .find(|into_sample| (0.0..1.0).contains(into_sample));
            transitions.push(crossing);
        }
        assert!(transitions.show_data());
    }

    #[test]
    fn one_transition_of_sixteen_may_be_a_quarter_of_a_bit_off_and_not_two() {
        let mut transitions = at_eight_samples_a_bit();
        cross(&mut transitions, &[8, 10]);
        cross(&mut transitions, &[8; 14]);
        assert!(!transitions.show_data());
        cross(&mut transitions, &[8]);
        assert!(transitions.show_data());
    }

    #[test]
    fn data_ends_with_the_sixth_transition_a_quarter_of_a_bit_off() {
        let mut transitions = on_a_signal();
        wait(&mut transitions, 2);
        cross(&mut transitions, &[8; 5]);
        assert!(transitions.show_data());
        cross(&mut transitions, &[8]);
        assert!(!transitions.show_data());
    }

    #[test]
    fn data_ends_after_sixteen_bits_without_a_transition() {
        let mut transitions = on_a_signal();
        wait(&mut transitions, 15 * SAMPLES_PER_BIT);
        assert!(transitions.show_data());
        wait(&mut transitions, 1);
        assert!(!transitions.show_data());
    }

    #[test]
    fn transitions_heard_before_a_silence_do_not_count_after_it() {
        let mut transitions = on_a_signal();
        wait(&mut transitions, 16 * SAMPLES_PER_BIT);
        cross(&mut transitions, &[SAMPLES_PER_BIT; 15]);
        assert!(!transitions.show_data());
        cross(&mut transitions, &[SAMPLES_PER_BIT]);
        assert!(transitions.show_data());
    }

    #[test]
    fn forgotten_transitions_do_not_count() {
        let mut transitions = on_a_signal();
        transitions.forget();
        assert!(!transitions.show_data());
        cross(&mut transitions, &[SAMPLES_PER_BIT; 15]);
        assert!(!transitions.show_data());
        cross(&mut transitions, &[SAMPLES_PER_BIT]);
        assert!(transitions.show_data());
    }
}
