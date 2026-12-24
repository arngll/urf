// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_symbol_of_a_slice_ends_at_its_last_sample_and_the_rest_a_symbol_apart() {
        let mut clock = SampleClock::new(40.0);
        clock.advance(1024);
        assert_eq!(clock.symbol_ends(3).collect::<Vec<_>>(), [944.0, 984.0, 1024.0]);
        clock.advance(100);
        assert_eq!(clock.symbol_ends(2).collect::<Vec<_>>(), [1084.0, 1124.0]);
        assert_eq!(clock.symbol_ends(0).count(), 0);
    }

    #[test]
    fn a_stretch_is_as_long_as_its_bits_and_covers_every_sample_it_touches() {
        assert_eq!(stretch(1000.0, 10, 40.0), 600..1000);
        assert_eq!(stretch(100.5, 9, 4.5), 60..101);
        assert_eq!(stretch(100.0, 10, 40.0), 0..100);
    }
}
