// SPDX-License-Identifier: ISC

use protocol::arngll::relay::Ack;
use protocol::arngll::{Direction, FrameInfo};
use urf::arngll::HamAddr;
use urf::arngll::testing::ham;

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

pub(crate) fn arngll(dst: HamAddr, src: &str, relay: Option<(&str, Direction)>) -> Vec<u8> {
    data(dst, src, relay).to_vec(b"hi")
}

pub(crate) fn asking(dst: HamAddr, src: &str, relay: Option<(&str, Direction)>) -> Vec<u8> {
    data(dst, src, relay).with_ack_requested(true).to_vec(b"hi")
}

fn data(dst: HamAddr, src: &str, relay: Option<(&str, Direction)>) -> FrameInfo {
    let relay = relay.map(|(relay, direction)| (ham(relay), direction));
    FrameInfo::data(dst, ham(src), relay)
}

pub(crate) fn ack(from: &str, acs: u16) -> Vec<u8> {
    Ack { acs, from: ham(from) }.frame().to_vec(&[])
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
