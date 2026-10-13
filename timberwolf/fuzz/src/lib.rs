// SPDX-License-Identifier: ISC

//! How the fuzz targets read the fuzzer's bytes: bits least significant
//! first, samples as little-endian f32 with NaN and infinities among
//! them, and the framings a channel may configure together.
//!
//! Design: [Fuzz gate](/docs/timberwolf/design/fuzz-gate.md)

use twl2::il2p::TrailingCrc;
use twmodem::framing::Framing;

/// The bits of `data`, each byte least significant bit first.
pub fn bits(data: &[u8]) -> impl Iterator<Item = bool> + '_ {
    data.iter()
        .flat_map(|&byte| (0..8).map(move |bit| (byte >> bit) & 1 == 1))
}

/// Each four bytes of `data` as a little-endian f32; a short tail is
/// dropped.
pub fn samples(data: &[u8]) -> Vec<f32> {
    let (samples, _) = data.as_chunks::<4>();
    samples
        .iter()
        .map(|&bytes| f32::from_le_bytes(bytes))
        .collect()
}

/// Every framing a channel may decode at once, IL2P with or without its
/// trailing CRC as `crc` says; configuration refuses both together.
pub fn framings(crc: TrailingCrc) -> [Framing; 4] {
    [
        Framing::Hdlc,
        Framing::Fx25,
        Framing::Il2p(crc),
        Framing::Ieee802154,
    ]
}

/// The trailing CRC setting a selector byte's low bit picks.
pub fn trailing_crc(selector: u8) -> TrailingCrc {
    if selector & 1 == 0 {
        TrailingCrc::Absent
    } else {
        TrailingCrc::Present
    }
}
