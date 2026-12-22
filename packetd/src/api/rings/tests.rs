// SPDX-License-Identifier: ISC

use urf::codec::rose::packet::Lci;
use urf::types::rose::Address;
use urf::types::station::testing::id;
use urf::wire::Bounded;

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

fn w1aw() -> ax25::NeighborLinked {
    ax25::NeighborLinked { neighbor: id("W1AW"), link: loopback_link() }
}

#[test]
fn a_circuit_that_closed_says_why_in_its_protocols_terms() {
    use session::Closed;
    let ax25 = |why| Cause::Protocol(why);
    assert_eq!(Ax25::ended(Closed::Normal), ax25(ax25::Ended::Disconnected));
    assert_eq!(Ax25::ended(Closed::DmAllAcknowledged), ax25(ax25::Ended::DmAllAcknowledged));
    assert_eq!(Ax25::ended(Closed::Timeout), ax25(ax25::Ended::TimedOut));
    assert_eq!(Ax25::ended(Closed::Reset), ax25(ax25::Ended::Reset));
    assert_eq!(Ax25::ended(Closed::FrameReject), ax25(ax25::Ended::FrameReject));
    assert_eq!(Ax25::ended(Closed::Idle), Cause::Local(Local::Idle));

    let netrom = |why| Cause::Protocol(why);
    assert_eq!(Netrom::ended(Closed::Normal), netrom(netrom::Ended::Disconnected));
    assert_eq!(Netrom::ended(Closed::Timeout), netrom(netrom::Ended::TimedOut));
    assert_eq!(Netrom::ended(Closed::Reset), netrom(netrom::Ended::Reset));
    assert_eq!(Netrom::ended(Closed::LinkFailure), Cause::Local(Local::PortDown));
}

#[test]
fn a_circuit_we_were_disconnecting_is_shut_down_whether_the_far_end_answered_ua_disc_or_dm() {
    use session::Closed;
    let shut_down = Cause::Protocol(ax25::Ended::Shutdown);
    assert_eq!(Ax25::shut(Closed::Normal), shut_down);
    assert_eq!(Ax25::shut(Closed::DmAllAcknowledged), shut_down);
}

#[test]
fn a_netrom_circuits_largest_packet_is_the_one_it_was_established_with() {
    let at = |call| netrom::Address { node: id(call), user: id(call) };
    let established = netrom::Established {
        remote: at("N7LEM"),
        local: at("KZ2X"),
        window: 4,
        largest_packet: 1_000,
        through: w1aw(),
    };
    assert_eq!(Netrom::largest_packet(&established), 1_000);
}

#[test]
fn what_was_asked_for_is_in_force_within_what_the_link_settled() {
    let up = up_at_mod8(false);
    let settings = [
        ax25::Setting::Pid(0xF1.try_into().unwrap()),
        ax25::Setting::Paclen(Bounded::new(128).unwrap()),
        ax25::Setting::Window(Bounded::new(7).unwrap()),
    ];
    let expected = ax25::Effective {
        version: Some(ax25::Version::V2_0),
        modulus: Some(Modulus::Mod8),
        window: 4,
        n1: 256,
        paclen: 128,
        pid: 0xF1,
        compression: false,
    };
    assert_eq!(effective(&up, ax25::ClientPid::TEXT, &settings), expected);
}

#[test]
fn a_rose_call_takes_an_option_that_only_its_setup_can_settle() {
    let at = |address, call| rose::Station {
        address: Address::parse_str(address).unwrap(),
        ax25: id(call),
    };
    let caller = rose::Caller {
        remote: at("2043651001", "N7LEM").into(),
        local: at("2043651002", "KZ2X").into(),
        via: rose::Path::DIRECT,
        called_via: rose::Path::DIRECT,
        through: w1aw(),
        lci: Lci::ZERO,
        user_data: Default::default(),
    };
    let t1 = rose::Setting::T1(Duration::from_secs(100));
    assert!(!Rose::LIVE.contains(&t1.name()));
    assert_eq!(Rose::takes(&caller, &[t1]), Ok(()));
}

#[test]
fn a_clients_largest_packet_is_n1_on_a_link_that_does_not_segment() {
    let pid = ax25::ClientPid::try_from(0xCC).unwrap();
    assert_eq!(largest_packet(pid, &up_at_mod8(false)), 256);
    assert_eq!(largest_packet(ax25::ClientPid::TEXT, &up_at_mod8(false)), 256);
    assert_eq!(largest_packet(pid, &up_at_mod8(true)), 32_639);
}
