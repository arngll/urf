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
        paclen: 256,
        compression: false,
        largest_packet: 256,
    }
}

fn w1aw() -> ax25::wire::NeighborLinked {
    ax25::wire::NeighborLinked { neighbor: id("W1AW"), link: loopback_link(), local: id("KZ2X") }
}

#[test]
fn what_a_client_is_told_follows_from_why_it_ended_whether_it_asked_and_whether_it_was_owed() {
    use session::Closed;
    let every = [(false, false), (false, true), (true, false), (true, true)];
    let same = |reason: Reason| [reason; 4];
    for (why, reasons) in [
        (
            Closed::Normal,
            [Reason::Disconnected, Reason::Disconnected, Reason::Shutdown, Reason::Disconnected],
        ),
        (Closed::NoLink, [Reason::AllAcknowledged, Reason::Reset, Reason::Shutdown, Reason::Reset]),
        (Closed::Local, same(Reason::Shutdown)),
        (
            Closed::Timeout,
            [
                Reason::TimedOut,
                Reason::TimedOut,
                Reason::ShutdownUnacknowledged,
                Reason::ShutdownUnacknowledged,
            ],
        ),
        (Closed::Reset, same(Reason::Reset)),
        (Closed::FrameReject, same(Reason::FrameReject)),
    ] {
        for ((asked, owed), reason) in every.into_iter().zip(reasons) {
            let ended = Ended { why, asked, owed };
            assert_eq!(ended.cause(), Cause::Protocol(reason), "{ended:?}");
        }
    }
    for (why, local) in [
        (Closed::LinkFailure, Local::PortDown),
        (Closed::Idle, Local::Idle),
        (Closed::DaemonShutdown, Local::Stopping),
    ] {
        for (asked, owed) in every {
            let ended = Ended { why, asked, owed };
            assert_eq!(ended.cause(), Cause::Local(local), "{ended:?}");
        }
    }
}

#[test]
fn each_protocol_has_a_name_for_every_reason_a_circuit_ends_for() {
    use ax25::wire::Ended as OnAx25;
    use netrom::wire::Ended as OnNetrom;
    for (reason, on_ax25, on_netrom) in [
        (Reason::Disconnected, OnAx25::Disconnected, OnNetrom::Disconnected),
        (Reason::AllAcknowledged, OnAx25::DmAllAcknowledged, OnNetrom::Disconnected),
        (Reason::Reset, OnAx25::Reset, OnNetrom::Reset),
        (Reason::FrameReject, OnAx25::FrameReject, OnNetrom::Reset),
        (Reason::TimedOut, OnAx25::TimedOut, OnNetrom::TimedOut),
        (Reason::Shutdown, OnAx25::Shutdown, OnNetrom::Shutdown),
        (
            Reason::ShutdownUnacknowledged,
            OnAx25::ShutdownUnacknowledged,
            OnNetrom::ShutdownUnacknowledged,
        ),
    ] {
        assert_eq!((Ax25::ended(reason), Netrom::ended(reason)), (on_ax25, on_netrom));
    }
}

#[test]
fn a_rose_call_that_ended_because_this_end_asked_or_gave_up_is_said_to_be_cleared_here() {
    for (reason, local) in [
        (Reason::Disconnected, false),
        (Reason::Shutdown, true),
        (Reason::ShutdownUnacknowledged, true),
        (Reason::TimedOut, true),
    ] {
        let cause = rose::wire::Cause { cause: 0, diagnostic: 0 };
        let cleared = rose::wire::Cleared { cause, local, failed_at: None };
        assert_eq!(Rose::ended(reason), cleared, "{reason:?}");
    }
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
fn a_circuit_whose_client_asked_for_no_paclen_has_its_links() {
    let up = session::Effective { paclen: 160, ..up_at_mod8(false) };
    let settled = effective(&up, ax25::wire::ClientPid::TEXT, &[]);
    assert_eq!((settled.n1, settled.paclen), (256, 160));
}

#[test]
fn a_circuit_whose_client_asked_for_a_longer_paclen_than_its_links_has_its_links() {
    let up = session::Effective { paclen: 160, ..up_at_mod8(false) };
    let asked = ax25::wire::Setting::Paclen(Bounded::new(200).unwrap());
    let settled = effective(&up, ax25::wire::ClientPid::TEXT, &[asked]);
    assert_eq!((settled.n1, settled.paclen), (256, 160));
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
