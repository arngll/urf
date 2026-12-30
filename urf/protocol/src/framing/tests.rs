// SPDX-License-Identifier: ISC

use super::overhead;
use crate::ax25::Modulus;

#[test]
fn an_i_frame_carries_20_octets_around_its_data_7_for_each_digipeater_and_1_for_modulo_128() {
    assert_eq!(overhead(Modulus::Mod8, 0), 20);
    assert_eq!(overhead(Modulus::Mod8, 2), 34);
    assert_eq!(overhead(Modulus::Mod128, 0), 21);
    assert_eq!(overhead(Modulus::Mod128, 8), 77);
}
