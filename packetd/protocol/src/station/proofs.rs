// SPDX-License-Identifier: ISC

//! Proofs, for every seven bytes, that an address subfield decodes
//! without panicking and that what decodes encodes back to its
//! canonical bytes.

use super::WireId;

/// The low bit of each callsign octet is the address extension bit,
/// which only the last octet of a subfield sets.  Decoding ignores
/// it in the six callsign octets, as LinBPQ's ConvFromAX25 does
/// (`chr >>= 1`), and folds a lowercase letter to uppercase, as a
/// callsign is.  So a subfield that decodes encodes back to its
/// canonical bytes: those six bits clear and every letter uppercase.
#[kani::proof]
#[kani::unwind(8)]
fn a_subfield_that_decodes_encodes_back_to_its_canonical_bytes() {
    let bytes: [u8; 7] = kani::any();
    if let Ok((wire, extension)) = WireId::decode(bytes) {
        let mut canonical = bytes;
        for octet in &mut canonical[..6] {
            *octet = (*octet >> 1).to_ascii_uppercase() << 1;
        }
        assert_eq!(wire.encode(extension), canonical);
    }
}
