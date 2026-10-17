// SPDX-License-Identifier: ISC

pub fn msb_first(bytes: &[u8]) -> impl Iterator<Item = bool> + '_ {
    bytes.iter().flat_map(|&byte| msb_first_of(byte))
}

pub fn lsb_first(bytes: &[u8]) -> impl Iterator<Item = bool> + '_ {
    bytes.iter().flat_map(|&byte| lsb_first_of(byte))
}

pub fn msb_first_of(byte: u8) -> impl Iterator<Item = bool> {
    (0..8).rev().map(move |bit| byte >> bit & 1 == 1)
}

pub fn lsb_first_of(byte: u8) -> impl Iterator<Item = bool> {
    (0..8).map(move |bit| byte >> bit & 1 == 1)
}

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
