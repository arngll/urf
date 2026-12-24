// SPDX-License-Identifier: ISC

use packet_api::v1;
use rax25_testkit::program::Linking;
use urf::types::port;
use urf::types::station::testing::id;
use urf::wire::ax25::Path as Digipeaters;
use urf::wire::station::{Neighbor, NeighborOptions, NeighborRemove};

use crate::lsockemud::programs::SOURCES;
use crate::lsockemud::programs::calls::Station;

#[test]
fn a_program_adds_and_removes_an_ax25_route_through_lsockemud() {
    let station = Station::start(None);
    station.recorder.neighbors_as(Vec::new());
    let output =
        SOURCES.build("routes.c", Linking::Linked).start(station.lsockemud.path(), &[]).output();
    let expected = "socket(AF_AX25, SOCK_SEQPACKET, 0): descriptor EDOM\n\
                    ioctl(SIOCADDRT, KZ2X-1): 0 EDOM\n\
                    ioctl(SIOCDELRT, KZ2X-1): 0 EDOM\n\
                    ioctl(SIOCADDRT, KZ2X-9): -1 EINVAL\n";
    assert_eq!(output, expected);
    let vhf = port::Name::parse("vhf").unwrap();
    let neighbor = Neighbor {
        port: vhf.clone(),
        address: id("N0CALL"),
        via: Digipeaters::new(vec![id("G4KLX")]).unwrap(),
        mode: None,
        netrom: None,
        max_calls: None,
        options: NeighborOptions::default(),
    };
    let added = v1::NeighborAddRequest { neighbor: Some(neighbor.into()) };
    assert_eq!(station.recorder.neighbors_added(), [added]);
    let removed: v1::NeighborRemoveRequest =
        NeighborRemove { port: vhf, address: id("N0CALL") }.into();
    assert_eq!(station.recorder.neighbors_removed(), [removed]);
}
