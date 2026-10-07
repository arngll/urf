// SPDX-License-Identifier: ISC

//! Proofs that a header the encoder writes parses back to the packet it
//! came from, Type 1 or Type 0, and that parsing any header returns
//! without panicking.

use super::{encode, parse};
use crate::il2p::{HEADER_DATA_BYTES, MAX_PAYLOAD_BYTES, TrailingCrc};

/// The longest packet proved: two addresses, control, PID and a payload
/// byte.
const PACKET: usize = 17;

fn trailing_crc() -> TrailingCrc {
    if kani::any() {
        TrailingCrc::Present
    } else {
        TrailingCrc::Absent
    }
}

/// Every nonempty packet up to seventeen bytes: the encoder refuses an
/// empty one.
#[kani::proof]
#[kani::unwind(18)]
fn a_header_parses_back_to_the_packet_it_was_encoded_from() {
    let bytes: [u8; PACKET] = kani::any();
    let len: usize = kani::any();
    kani::assume(0 < len && len <= PACKET);
    let packet = &bytes[..len];

    let (header, payload) = encode(packet);
    let info = parse(&header, trailing_crc()).expect("an encoded header parses");

    assert_eq!(info.payload_byte_count, payload.len());
    let mut rebuilt = info.prefix();
    rebuilt.extend_from_slice(payload);
    assert_eq!(rebuilt, packet);
}

#[kani::proof]
#[kani::unwind(15)]
fn any_header_parses_or_is_refused() {
    let header: [u8; HEADER_DATA_BYTES] = kani::any();
    if let Ok(info) = parse(&header, trailing_crc()) {
        assert!(info.payload_byte_count <= MAX_PAYLOAD_BYTES);
        assert!(matches!(info.prefix().len(), 0 | 15 | 16));
    }
}
