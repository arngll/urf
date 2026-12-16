// SPDX-License-Identifier: ISC

//! NET/ROM off a link: headers, frames, NODES broadcasts, INP3 routing
//! information and RTT probes, parsed without panicking, and what
//! parses shows without panicking.

#![no_main]

use libfuzzer_sys::fuzz_target;
use protocol::netrom::inp3::{Rif, RttMessage};
use urf::codec::netrom::frame::Frame;
use urf::codec::netrom::header::{ConnectRequestInfo, NetworkHeader, TransportHeader};
use urf::codec::netrom::nodes::Nodes;

fuzz_target!(|data: &[u8]| {
    if let Ok(frame) = Frame::parse(data) {
        let _ = format!("{frame:?}");
        let _ = format!("{:?}", frame.transport());
    }
    if let Ok(header) = NetworkHeader::parse(data) {
        let _ = format!("{header:?}");
    }
    if let Ok(header) = TransportHeader::parse(data) {
        let _ = format!("{header:?}");
    }
    if let Ok(info) = ConnectRequestInfo::parse(data) {
        let _ = format!("{info:?}");
    }
    if let Ok(nodes) = Nodes::parse(data) {
        let _ = format!("{nodes:?}");
    }
    if let Ok(rif) = Rif::parse(data) {
        let _ = format!("{rif:?}");
    }
    if let Ok(message) = RttMessage::parse(data) {
        let _ = format!("{message:?}");
    }
});
