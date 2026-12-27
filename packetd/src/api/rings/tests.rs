// SPDX-License-Identifier: ISC

use urf::packet::wire::Bounded;
use urf::rose::Address;
use urf::rose::codec::packet::Lci;
use urf::station::testing::id;

use super::*;
use crate::port::loopback_link;

fn up_at_mod8(segments: bool) -> session::Effective {
    session::Effective {
        segments,
        modulus: Modulus::Mod8,
        window: 4,
        n1: 256,
        compression: false,
        largest_packet: 256,
    }
}

fn w1aw() -> ax25::wire::NeighborLinked {
    ax25::wire::NeighborLinked { neighbor: id("W1AW"), link: loopback_link(), local: id("KZ2X") }
}

#[test]
fn a_circuit_that_closed_says_why_in_its_protocols_terms() {
    use session::Closed;
    let ax25 = |why| Cause::Protocol(why);
    assert_eq!(Ax25::ended(Closed::Normal), ax25(ax25::wire::Ended::Disconnected));
    assert_eq!(Ax25::ended(Closed::DmAllAcknowledged), ax25(ax25::wire::Ended::DmAllAcknowledged));
    assert_eq!(Ax25::ended(Closed::Timeout), ax25(ax25::wire::Ended::TimedOut));
    assert_eq!(Ax25::ended(Closed::Reset), ax25(ax25::wire::Ended::Reset));
    assert_eq!(Ax25::ended(Closed::FrameReject), ax25(ax25::wire::Ended::FrameReject));
    assert_eq!(Ax25::ended(Closed::Idle), Cause::Local(Local::Idle));

    let netrom = |why| Cause::Protocol(why);
    assert_eq!(Netrom::ended(Closed::Normal), netrom(netrom::wire::Ended::Disconnected));
    assert_eq!(Netrom::ended(Closed::Timeout), netrom(netrom::wire::Ended::TimedOut));
    assert_eq!(Netrom::ended(Closed::Reset), netrom(netrom::wire::Ended::Reset));
    assert_eq!(Netrom::ended(Closed::LinkFailure), Cause::Local(Local::PortDown));
}

#[test]
fn a_circuit_we_were_disconnecting_is_shut_down_whether_the_far_end_answered_ua_disc_or_dm() {
    use session::Closed;
    let shut_down = Cause::Protocol(ax25::wire::Ended::Shutdown);
    assert_eq!(Ax25::shut(Closed::Normal), shut_down);
    assert_eq!(Ax25::shut(Closed::DmAllAcknowledged), shut_down);
}

#[test]
fn a_netrom_circuits_largest_packet_is_the_one_it_was_established_with() {
    let at = |call| netrom::wire::Address { node: id(call), user: id(call) };
    let established = netrom::wire::Established {
        remote: at("N7LEM"),
        local: at("KZ2X"),
        window: 4,
        largest_packet: 1_000,
        through: w1aw(),
    };
    assert_eq!(Netrom::largest_packet(&established, &session::Figures::default()), 1_000);
}

#[test]
fn what_was_asked_for_is_in_force_within_what_the_link_settled() {
    let up = up_at_mod8(false);
    let settings = [
        ax25::wire::Setting::Pid(0xF1.try_into().unwrap()),
        ax25::wire::Setting::Paclen(Bounded::new(128).unwrap()),
        ax25::wire::Setting::Window(Bounded::new(7).unwrap()),
    ];
    let expected = ax25::wire::Effective {
        version: Some(ax25::wire::Version::V2_0),
        modulus: Some(Modulus::Mod8),
        window: 4,
        n1: 256,
        paclen: 128,
        pid: 0xF1,
        compression: false,
    };
    assert_eq!(effective(&up, ax25::wire::ClientPid::TEXT, &settings), expected);
}

#[test]
fn a_rose_call_takes_an_option_that_only_its_setup_can_settle() {
    let at = |address: &str, call| rose::wire::Station {
        address: address.parse::<Address>().unwrap(),
        ax25: id(call),
    };
    let caller = rose::wire::Caller {
        remote: at("2043651001", "N7LEM").into(),
        local: at("2043651002", "KZ2X").into(),
        via: rose::wire::Path::DIRECT,
        called_via: rose::wire::Path::DIRECT,
        through: w1aw(),
        lci: Lci::ZERO,
        random_number: None,
        user_data: Default::default(),
    };
    let t1 = rose::wire::Setting::T1(Duration::from_secs(100));
    assert!(!Rose::LIVE.contains(&t1.name()));
    assert_eq!(Rose::takes(&caller, &[t1]), Ok(()));
}
