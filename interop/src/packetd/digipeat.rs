// SPDX-License-Identifier: ISC

//! Three stations, the middle one repeating for the other two.
//!
//! Each link is its own UDP pair, so the station in the middle hears
//! one neighbor on one port and the other on the other, and repeats
//! across (`digipeat-to`, BPQ's cross-port digipeating).  LinBPQ does
//! it the other way round, resolving each destination callsign to its
//! own peer on one port, so both shapes appear here.
//!
//! The geometries, caller to digipeater to destination: packetd through
//! packetd to packetd, packetd through LinBPQ to packetd (in
//! `tests/linbpq/packetd.rs`, where LinBPQ's configuration lives),
//! LinBPQ through packetd to LinBPQ, packetd through packetd to LinBPQ,
//! and LinBPQ through packetd to packetd.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::path::Path;

use testkit::packetd::Bins;

use super::{Address, ChildGuard, Station, ipmodemd};

/// The station in the middle: a port on each channel, each repeating
/// to the other for `alias`, on the modem at `modem`.
pub fn relay_station(modem: &Address, callsign: &str, alias: &str, channels: [&str; 2]) -> Station {
    let [first, second] = channels;
    Station::new(callsign, modem)
        .port_with("p1", first, "digipeat-to 2")
        .port_with("p2", second, "digipeat-to 1")
        .digipeat("p1", alias)
        .digipeat("p2", alias)
}

/// A packetd with one port, for an end of the chain.
pub fn end_station(modem: &Address, callsign: &str, channel: &str) -> Station {
    Station::new(callsign, modem).port("p1", channel)
}

/// One `ipmodemd` for a station: `bind` is its UDP address, and each
/// channel names a neighbor to reach on it.
pub fn ipmodemd(
    bins: &Bins,
    dir: &Path,
    name: &str,
    bind: u16,
    peers: &[(&str, &str, u16)],
) -> (ChildGuard, Address) {
    peers
        .iter()
        .fold(ipmodemd::Config::serving().bind(bind), |ipmodemd, (channel, station, at)| {
            ipmodemd.peer(channel, station, *at)
        })
        .start(bins, &dir.join(format!("ipmodemd-{name}.log")))
}
