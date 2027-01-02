// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{decode, delay, encode};

    #[test]
    fn samples_are_played_as_16_bit_integers_and_those_past_full_scale_are_clipped() {
        let samples = [0.0, 0.5, -0.5, 1.0, -1.0, 1.5, -1.5];
        let mut block = [0; 14];
        encode(&samples, &mut block);
        let integers: [i16; 7] = [0, 16384, -16384, 32767, -32768, 32767, -32768];
        assert_eq!(block.as_slice(), integers.map(i16::to_ne_bytes).concat());
    }

    #[test]
    fn recorded_16_bit_integers_become_samples_between_minus_one_and_one() {
        let integers: [i16; 5] = [0, 16384, -16384, 32767, -32768];
        let mut samples = [0.25; 5];
        decode(&integers.map(i16::to_ne_bytes).concat(), &mut samples);
        assert_eq!(samples, [0.0, 0.5, -0.5, 0.999_969_5, -1.0]);
    }

    #[test]
    fn an_output_is_behind_by_the_frames_written_and_not_yet_played() {
        assert_eq!(delay(12_480, 0, 48_000), Duration::from_millis(260));
        assert_eq!(delay(96_000, 95_520, 48_000), Duration::from_millis(10));
    }

    #[test]
    fn the_delay_of_an_output_depends_on_the_sample_rate() {
        assert_eq!(delay(4410, 0, 44_100), Duration::from_millis(100));
        assert_eq!(delay(4410, 0, 22_050), Duration::from_millis(200));
    }

    #[test]
    fn an_output_that_has_played_all_it_was_given_has_no_delay() {
        assert_eq!(delay(9600, 9600, 48_000), Duration::ZERO);
    }
}
