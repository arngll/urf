// SPDX-License-Identifier: ISC

use super::*;
use crate::packet::Gone;
use crate::port;
use crate::rose::codec::packet::InterruptData;
use crate::station::testing::id;

fn clear(cause: u8, diagnostic: u8, local: bool) -> rose::wire::Cleared {
    rose::wire::Cleared { cause: rose::wire::Cause { cause, diagnostic }, local, failed_at: None }
}

#[test]
fn how_a_circuit_ended_is_told_by_who_ended_it() {
    let said = |cause: Cause<ax25::wire::Ended>| closed::<Ax25>(Closed::Ended(cause)).to_string();
    let by_protocol = [
        (ax25::wire::Ended::Disconnected, "by remote"),
        (ax25::wire::Ended::DmAllAcknowledged, "by remote"),
        (ax25::wire::Ended::Shutdown, "by remote"),
        (ax25::wire::Ended::ShutdownUnacknowledged, "by remote"),
        (ax25::wire::Ended::TimedOut, "timeout"),
        (ax25::wire::Ended::Reset, "link failure: reset"),
        (ax25::wire::Ended::FrameReject, "link failure: frame reject"),
    ];
    for (why, told) in by_protocol {
        assert_eq!(said(Cause::Protocol(why)), told, "{why:?}");
    }
    assert_eq!(
        said(Cause::Local(Local::PortDown)),
        "link failure: the port or the link beneath it is down"
    );
    let by_packetd = [
        (Local::Aborted, Reason::Normal),
        (Local::Idle, Reason::Normal),
        (Local::PortDown, Reason::LinkFailure),
        (Local::NoRoute, Reason::LinkFailure),
        (Local::Stopping, Reason::DaemonShutdown),
        (Local::OwnerGone, Reason::DaemonFailure),
    ];
    for (why, reason) in by_packetd {
        let close = closed::<Ax25>(Closed::Ended(Cause::Local(why)));
        assert_eq!(close.reason, reason, "{why:?}");
        assert_eq!(close.detail.is_empty(), reason == Reason::Normal, "{why:?}");
    }
    assert_eq!(
        closed::<Netrom>(Closed::Ended(Cause::Protocol(netrom::wire::Ended::TimedOut))).reason,
        Reason::Timeout
    );
    assert_eq!(
        closed::<Rose>(Closed::Ended(Cause::Protocol(clear(13, 5, false)))).to_string(),
        "cleared, cause 13 diagnostic 5"
    );
    assert_eq!(
        closed::<Ax25>(Closed::Gone(Gone::Ended)).to_string(),
        "daemon failure: packetd has ended it"
    );
}

#[test]
fn a_loss_says_what_went_wrong() {
    let reassembly = packet::Received::<Ax25>::Lost(ax25::wire::Lost::Reassembly);
    let Some(Received::Lost(loss)) = received(reassembly) else { panic!("not a loss") };
    assert_eq!(loss.to_string(), "reassembly failed");
}

#[test]
fn a_rose_reset_says_why_and_qualified_data_is_not_the_streams() {
    let reset = packet::Received::<Rose>::Reset(rose::wire::Cause { cause: 9, diagnostic: 1 });
    let told = Reset { reason: ResetReason::Remote, detail: "cause 9 diagnostic 1".to_owned() };
    assert_eq!(received(reset), Some(Received::Reset(told)));
    let qualified = packet::Received::<Rose>::Qualified(bytes::Bytes::from_static(b"x"));
    assert_eq!(received(qualified), None);
}

#[test]
fn a_rose_interrupt_is_not_the_streams() {
    let data = InterruptData::new(bytes::Bytes::from_static(b"x")).unwrap();
    assert_eq!(received(packet::Received::<Rose>::Interrupt(data)), None);
}

#[test]
fn a_call_that_did_not_connect_says_why() {
    let timed_out =
        packet::NotConnected::Failed(Cause::Protocol(netrom::wire::NotConnected::TimedOut));
    assert_eq!(not_connected::<Netrom>(timed_out), NotConnected::TimedOut);
    let by_packetd = [
        (packet::NotConnected::Failed(Cause::Local(Local::AlreadyLinked)), "already linked"),
        (packet::NotConnected::Failed(Cause::Local(Local::Stopping)), "stopping"),
        (packet::NotConnected::Error(Gone::Ended.into()), "packetd has ended it"),
    ];
    for (why, told) in by_packetd {
        assert_eq!(not_connected::<Ax25>(why), NotConnected::Packetd(told.to_owned()));
    }
    let no_route = packet::NotConnected::Failed(Cause::Local(Local::NoRoute));
    assert_eq!(not_connected::<Netrom>(no_route), NotConnected::NoRoute);
    let port_down = packet::NotConnected::Failed(Cause::Local(Local::PortDown));
    let told = "the port or the link beneath it is down".to_owned();
    assert_eq!(not_connected::<Netrom>(port_down), NotConnected::Failed(told));
    let cleared = packet::NotConnected::Failed(Cause::Protocol(clear(13, 0, false)));
    assert_eq!(not_connected::<Rose>(cleared).to_string(), "cleared, cause 13 diagnostic 0");
    let out_of_order = packet::NotConnected::Failed(Cause::Protocol(clear(9, 0, true)));
    assert_eq!(
        not_connected::<Rose>(out_of_order).to_string(),
        "cleared, cause 9 diagnostic 0 (the neighbor is out of order)"
    );
}

#[test]
fn a_rose_circuit_whose_caller_gave_no_callsign_has_no_user() {
    let at = |digits: &str, ax25| {
        let address = digits.parse::<crate::rose::Address>().unwrap();
        rose::wire::Party { address, ax25 }
    };
    let link = crate::packet::link::Link {
        port: "vhf".parse::<port::Name>().unwrap(),
        medium: crate::packet::link::Medium::Wire,
        bit_rate: 1200,
        largest_frame: 330,
    };
    let established = |ax25| rose::wire::Established {
        remote: at("2080175502", ax25),
        local: at("2080175503", Some(id("KZ2X-7"))),
        lci: 1,
        largest_packet: 32_639,
        through: ax25::wire::NeighborLinked {
            neighbor: id("W1AW"),
            link: link.clone(),
            local: id("KZ2X"),
        },
    };
    let user = |ax25| <Rose as Carries>::info(&established(ax25)).user;
    assert_eq!(user(Some(id("N7LEM"))), Some(id("N7LEM")));
    assert_eq!(user(None), None);
}

#[test]
fn each_protocols_dial_names_the_source_of_the_call() {
    let (n7lem, w1aw) = (id("N7LEM"), id("W1AW"));
    let vhf = "vhf".parse::<port::Name>().unwrap();
    let ax25 = Called::Ax25 { port: Some(vhf.clone()), dst: w1aw, via: vec![id("RELAY")] };
    let Ok(Dial::Ax25 { from, dial }) = Dial::new(Endpoint { called: ax25, src: n7lem }, None)
    else {
        panic!("an AX.25 call");
    };
    assert_eq!(from, ax25::wire::Name::calls_only(n7lem, vec![]));
    assert_eq!((dial.destination, dial.port), (w1aw, Some(vhf)));
    assert_eq!(dial.options, Settings::stream());
    assert_eq!(dial.via, ax25::wire::Path::new(vec![id("RELAY")]).unwrap());

    let netrom = Called::Netrom { dst: w1aw };
    let Ok(Dial::Netrom { name, user, options }) =
        Dial::new(Endpoint { called: netrom, src: n7lem }, None)
    else {
        panic!("a NET/ROM call");
    };
    assert_eq!((name, user), (w1aw, n7lem));
    assert_eq!(options, Settings::stream());

    let number = "2080175502".parse::<crate::rose::Address>().unwrap();
    let rose = Called::Rose { dst: number, called: Some(w1aw) };
    let Ok(Dial::Rose { user, dial }) = Dial::new(Endpoint { called: rose, src: n7lem }, None)
    else {
        panic!("a ROSE call");
    };
    assert_eq!((user, dial.destination, dial.called), (n7lem, number, Some(w1aw)));
    assert_eq!(dial.options, Settings::stream());
}
