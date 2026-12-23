// SPDX-License-Identifier: ISC

use libc::c_char;

pub(crate) const fn text<const N: usize>(text: &[u8]) -> [c_char; N] {
    let mut field = [0; N];
    let mut index = 0;
    while index + 1 < N && index < text.len() {
        field[index] = text[index] as c_char;
        index += 1;
    }
    field
}

pub(crate) fn octets(field: &[c_char]) -> Vec<u8> {
    field.iter().map(|&octet| octet as u8).take_while(|&octet| octet != 0).collect()
}
