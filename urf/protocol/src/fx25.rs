// SPDX-License-Identifier: ISC

use crate::ax25::Modulus;

pub const LARGEST_BLOCK_DATA: usize = 239;

const FLAGS: usize = 2;
const ADDRESSES: usize = 14;
const PID: usize = 1;
const FCS: usize = 2;

pub const fn largest_sure_info(modulus: Modulus) -> usize {
    let control = match modulus {
        Modulus::Mod8 => 1,
        Modulus::Mod128 => 2,
    };
    let unstuffed = (LARGEST_BLOCK_DATA - FLAGS) * 5 / 6;
    unstuffed - ADDRESSES - control - PID - FCS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_is_sure_to_hold_178_octets_of_information_at_modulo_128_and_179_at_modulo_8() {
        assert_eq!(largest_sure_info(Modulus::Mod128), 178);
        assert_eq!(largest_sure_info(Modulus::Mod8), 179);
    }
}
