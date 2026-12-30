// SPDX-License-Identifier: ISC

use urf::arngll::HamAddr;
use urf::arngll::testing::ham;
use urf::ax25::codec::Frame;
use urf::station::testing::id;
use urf_protocol::ax25::Pid;

use crate::arngll::relay::Ack;
use crate::arngll::{Direction, FrameInfo};

pub(crate) fn ui(dst: &str, src: &str, via: &[(&str, bool)]) -> Vec<u8> {
    let hops: Vec<_> = via.iter().map(|&(hop, repeated)| (id(hop), repeated)).collect();
    let mut frame = Frame::ui(id(dst), id(src), &[], Pid::NoLayer3, b"hi");
    frame.along(&hops);
    frame.encode().to_vec()
}

fn data(dst: HamAddr, src: &str, relay: Option<(&str, Direction)>) -> FrameInfo {
    FrameInfo::data(dst, ham(src), relay.map(|(relay, direction)| (ham(relay), direction)))
}

pub(crate) fn arngll(dst: HamAddr, src: &str, relay: Option<(&str, Direction)>) -> Vec<u8> {
    data(dst, src, relay).to_vec(b"hi")
}

pub(crate) fn asking(dst: HamAddr, src: &str, relay: Option<(&str, Direction)>) -> Vec<u8> {
    data(dst, src, relay).with_ack_requested(true).to_vec(b"hi")
}

pub(crate) fn ack(from: &str, acs: u16) -> Vec<u8> {
    Ack { acs, from: ham(from) }.frame().to_vec(&[])
}
