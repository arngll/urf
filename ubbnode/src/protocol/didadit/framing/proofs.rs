// SPDX-License-Identifier: ISC

use super::*;

#[kani::proof]
#[kani::unwind(36)]
fn a_payload_of_up_to_16_bytes_decodes_from_its_encoding_to_itself() {
    let bytes: [u8; 16] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= bytes.len());
    let payload = &bytes[..len];
    let framed = encode(payload);
    assert_eq!(framed.first(), Some(&FEND));
    assert_eq!(framed.last(), Some(&FEND));
    let decoded = decode(&framed[1..framed.len() - 1]).unwrap();
    assert_eq!(decoded.as_slice(), payload);
}
