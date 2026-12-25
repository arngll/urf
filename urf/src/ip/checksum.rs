// SPDX-License-Identifier: ISC

pub(crate) fn internet(parts: &[&[u8]]) -> u16 {
    let mut octets = parts.iter().flat_map(|part| part.iter().copied());
    let mut sum: u32 = 0;
    while let Some(high) = octets.next() {
        sum += u32::from(u16::from_be_bytes([high, octets.next().unwrap_or(0)]));
    }
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !u16::try_from(sum).unwrap_or(u16::MAX)
}
