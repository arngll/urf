// SPDX-License-Identifier: ISC

use libc::c_char;

pub(crate) fn text<const N: usize>(text: &[u8]) -> [c_char; N] {
    let mut field = [0; N];
    for (slot, octet) in field[..N - 1].iter_mut().zip(text) {
        *slot = *octet as c_char;
    }
    field
}

pub(crate) fn octets(field: &[c_char]) -> Vec<u8> {
    field.iter().map(|&octet| octet as u8).take_while(|&octet| octet != 0).collect()
}
