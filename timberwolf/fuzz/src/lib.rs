// SPDX-License-Identifier: ISC

//! Helpers that turn the fuzzer's bytes into input for the fuzz targets:
//! f32 samples, which can include NaN and infinities, and the framings that
//! a channel may have at the same time.
//!
//! Design: [Fuzz check](/docs/timberwolf/design/fuzz-check.md)

use twl2::il2p::TrailingCrc;
use twmodem::framing::Framing;

/// Returns each four bytes of `data` as a little-endian f32.  Bytes left
/// over at the end are dropped.
pub fn samples(data: &[u8]) -> Vec<f32> {
    let (samples, _) = data.as_chunks::<4>();
    samples.iter().map(|&bytes| f32::from_le_bytes(bytes)).collect()
}

/// Returns every framing that a channel may decode at once.  `crc` says
/// whether IL2P has its trailing CRC, because the configuration does not
/// allow both kinds together.
pub fn framings(crc: TrailingCrc) -> [Framing; 4] {
    [Framing::Hdlc, Framing::Fx25, Framing::Il2p(crc), Framing::Ieee802154]
}

/// Returns the trailing CRC setting that the low bit of a selector byte
/// selects.
pub fn trailing_crc(selector: u8) -> TrailingCrc {
    if selector & 1 == 0 { TrailingCrc::Absent } else { TrailingCrc::Present }
}
