// SPDX-License-Identifier: ISC

use urf::codec::rose::packet::Lci;
use urf::types::station::testing::id;
use urf::wire::Settings;
use urf::wire::ax25::NeighborLinked;

use super::*;
use crate::port;
use crate::session::{Closed, Progress};
use crate::switch::LinkKey;

const VHF: port::Num = port::num(1);

fn link(beneath: Beneath) -> Link {
    assert_eq!(beneath, Beneath::Neighbor(LinkKey::between(VHF, "W7AAA", "KZ2X")));
    port::loopback_link()
}

#[test]
fn a_call_that_never_connected_says_why_in_its_protocols_terms() {
    let refused = Cause::Protocol(ax25::NotConnected::Refused);
    assert_eq!(Ax25::failed(Closed::Normal), refused);
    assert_eq!(Ax25::failed(Closed::Timeout), Cause::Protocol(ax25::NotConnected::TimedOut));
    let rejected = Cause::Protocol(ax25::NotConnected::FrameReject);
    assert_eq!(Ax25::failed(Closed::FrameReject), rejected);
    assert_eq!(Ax25::failed(Closed::AlreadyLinked), Cause::Local(Local::AlreadyLinked));

    let refused = Cause::Protocol(netrom::NotConnected::Refused);
    assert_eq!(Netrom::failed(Closed::Busy), refused);
    assert_eq!(Netrom::failed(Closed::Timeout), Cause::Protocol(netrom::NotConnected::TimedOut));

    let cleared = |cause, diagnostic, local| {
        let cause = rose::Cause { cause, diagnostic };
        Cause::Protocol(rose::Cleared { cause, local, failed_at: None })
    };
    let busy = Closed::Cleared { cause: 1, diagnostic: 7, failed_at: None, local: false };
    assert_eq!(Rose::failed(busy), cleared(1, 7, false));
    assert_eq!(Rose::failed(Closed::Timeout), cleared(0, 0, true));
    assert_eq!(Rose::failed(Closed::Busy), Cause::Local(Local::NoRoom));
    assert_eq!(Rose::failed(Closed::NoRoute), Cause::Local(Local::NoRoute));
}

#[test]
fn the_first_neighbors_link_coming_up_is_progress_above_ax25() {
    let through = LinkKey::between(VHF, "W7AAA", "KZ2X");
    let linked = NeighborLinked { neighbor: id("W7AAA"), link: port::loopback_link() };
    let to_node = netrom::Dial {
        destination: netrom::Called::Node(id("W1AW")),
        user: id("N7LEM"),
        through: None,
        options: Settings::default(),
    };
    let said = Netrom::progress(Progress::Linked(through), &to_node, link);
    assert_eq!(said, Some(netrom::Progress::Linked(linked.clone())));
    let said = Netrom::progress(Progress::Attempt { number: 2, of: 3 }, &to_node, link);
    assert_eq!(said, Some(netrom::Progress::Attempt(Attempt { number: 2, of: 3 })));

    let to_address = rose::Dial {
        destination: urf::types::rose::Address::parse_str("2043651001").unwrap(),
        called: None,
        via: rose::Digipeaters::DIRECT,
        options: Settings::default(),
        user_data: Default::default(),
    };
    let said = Rose::progress(Progress::Linked(through), &to_address, link);
    assert_eq!(said, Some(rose::Progress::Linked(linked.clone())));
    let lci = Lci::try_from(9).unwrap();
    let random_number = Some(0x01A5);
    let requested = Progress::Requested { through, lci, random_number };
    let said = Rose::progress(requested, &to_address, link);
    let expected = rose::Requested { through: linked, lci, random_number };
    assert_eq!(said, Some(rose::Progress::Requested(expected)));
}
