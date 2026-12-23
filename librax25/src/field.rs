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

pub(crate) fn octets(field: &[c_char]) -> &[u8] {
    // SAFETY: A `c_char` is one octet, as a `u8` is, and every value of one is a
    // value of the other. The slice we make covers the memory of `field` and
    // lives as long as our borrow of it.
    let field = unsafe { std::slice::from_raw_parts(field.as_ptr().cast::<u8>(), field.len()) };
    field.split(|&octet| octet == 0).next().unwrap_or_default()
}
