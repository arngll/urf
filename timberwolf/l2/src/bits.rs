// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn most_significant_first_reads_each_byte_from_its_top_bit() {
        assert_eq!(
            msb_first(&[0xA5, 0x01]).collect::<Vec<bool>>(),
            [
                true, false, true, false, false, true, false, true, false, false, false, false,
                false, false, false, true
            ]
        );
        assert_eq!(msb_first(&[]).count(), 0);
    }

    #[test]
    fn least_significant_first_reads_each_byte_from_its_bottom_bit_as_ax25_sends_it() {
        assert_eq!(
            lsb_first(&[0xA5, 0x01]).collect::<Vec<bool>>(),
            [
                true, false, true, false, false, true, false, true, true, false, false, false,
                false, false, false, false
            ]
        );
    }
}
