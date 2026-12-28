// SPDX-License-Identifier: ISC

pub(crate) const SABM: &[u8] = b"\x3f";
pub(crate) const SABME: &[u8] = b"\x7f";
pub(crate) const DISC: &[u8] = b"\x53";
pub(crate) const I: &[u8] = b"\x00\xf0hi";

pub(crate) fn ui(dst: &str, src: &str, via: &[(&str, bool)]) -> Vec<u8> {
    frame(dst, src, via, b"\x03\xf0hi")
}

pub(crate) fn frame(dst: &str, src: &str, via: &[(&str, bool)], rest: &[u8]) -> Vec<u8> {
    let mut frame = Vec::new();
    frame.extend(subfield(dst, true, false));
    frame.extend(subfield(src, false, via.is_empty()));
    for (at, &(digipeater, repeated)) in via.iter().enumerate() {
        frame.extend(subfield(digipeater, repeated, at + 1 == via.len()));
    }
    frame.extend(rest);
    frame
}

fn subfield(address: &str, high_bit: bool, last: bool) -> [u8; 7] {
    let (callsign, ssid) = match address.split_once('-') {
        Some((callsign, ssid)) => (callsign, ssid.parse::<u8>().unwrap()),
        None => (address, 0),
    };
    let mut out = [b' ' << 1; 7];
    for (slot, letter) in out.iter_mut().zip(callsign.bytes()) {
        *slot = letter << 1;
    }
    out[6] = u8::from(high_bit) << 7 | 0x60 | ssid << 1 | u8::from(last);
    out
}
