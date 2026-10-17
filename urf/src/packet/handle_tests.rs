// SPDX-License-Identifier: ISC

use std::sync::Mutex;

use bytes::Bytes;

use super::double::{Double, serve};
use super::*;
use crate::types::circuit::{self, Close};
use crate::types::station;
use packet_api::v1;

fn vhf() -> port::Name {
    port::Name::parse("vhf").unwrap()
}

fn id(call: &str) -> station::Id {
    station::Id::parse(call).unwrap()
}

fn w1aw() -> Ends {
    Ends::Ax25 { remote: id("W1AW"), local: id("N7LEM"), via: Vec::new(), port: Some(vhf()) }
}

fn call() -> Connect {
    Connect::Ax25 {
        destination: id("W1AW"),
        source: id("N7LEM"),
        via: Vec::new(),
        port: Some(vhf()),
    }
}

#[tokio::test]
async fn a_call_placed_comes_up_moves_data_and_closes_when_disconnected() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    let mut circuit = handle.connect(call()).await.unwrap();
    assert_eq!(circuit.established().await, Ok(Established { number: 7, ends: w1aw() }));
    circuit.send(Bytes::from_static(b"hi")).await.unwrap();
    assert_eq!(circuit.recv().await, circuit::Received::Data(Bytes::from_static(b"hi")));
    assert_eq!(circuit.disconnect().await, Close::normal());
}

async fn outcome(answer: v1::circuit_event::Event) -> Result<Established, NotEstablished> {
    let double = Double { outcome: Some(answer), ..Double::default() };
    let handle = Handle::register(serve(double).await).await.unwrap();
    let mut circuit = handle.connect(call()).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), circuit.established())
        .await
        .expect("the outcome, not a wait")
}

fn connect_failed(cause: Option<v1::connect_failed::Cause>) -> v1::circuit_event::Event {
    v1::circuit_event::Event::ConnectFailed(v1::ConnectFailed { cause })
}

fn ax25_failed(reason: i32) -> Option<v1::connect_failed::Cause> {
    Some(v1::connect_failed::Cause::Ax25(v1::ax25::ConnectFailed { reason }))
}

fn netrom_failed(reason: i32) -> Option<v1::connect_failed::Cause> {
    Some(v1::connect_failed::Cause::Netrom(v1::netrom::ConnectFailed { reason }))
}

#[tokio::test]
async fn a_call_refused_says_so() {
    assert_eq!(
        outcome(connect_failed(ax25_failed(1))).await,
        Err(NotEstablished::Failed(ConnectFailed::Ax25(failed::Ax25::Refused)))
    );
}

#[tokio::test]
async fn a_call_that_failed_names_packet_v1s_reason() {
    let cases = [
        (ax25_failed(2), ConnectFailed::Ax25(failed::Ax25::TimedOut), "timed out"),
        (ax25_failed(3), ConnectFailed::Ax25(failed::Ax25::FrameReject), "frame rejected"),
        (netrom_failed(1), ConnectFailed::Netrom(failed::Netrom::Refused), "busy"),
        (netrom_failed(2), ConnectFailed::Netrom(failed::Netrom::TimedOut), "timed out"),
        (
            Some(v1::connect_failed::Cause::Rose(v1::rose::Cleared {
                cause: 9,
                diagnostic: 0,
                local: false,
            })),
            ConnectFailed::Cleared { cause: 9, diagnostic: 0 },
            "cleared, cause 9 diagnostic 0",
        ),
        (
            Some(v1::connect_failed::Cause::Local(v1::Local {
                reason: v1::local::Reason::NoRoute.into(),
            })),
            ConnectFailed::Local(Local::NoRoute),
            "no route",
        ),
    ];
    for (cause, failed, said) in cases {
        let outcome = outcome(connect_failed(cause)).await.unwrap_err();
        assert_eq!((&outcome, outcome.to_string()), (&NotEstablished::Failed(failed), said.into()));
    }
}

#[tokio::test]
async fn a_call_closed_before_it_was_established_names_the_close() {
    let closed = v1::Closed {
        cause: Some(v1::closed::Cause::Ax25(v1::ax25::Closed {
            reason: v1::ax25::closed::Reason::Disconnected.into(),
        })),
    };
    let outcome = outcome(v1::circuit_event::Event::Closed(closed)).await.unwrap_err();
    assert_eq!(
        (&outcome, outcome.to_string()),
        (
            &NotEstablished::Closed(Close::normal()),
            "closed before it was established: by remote".into()
        )
    );
}

#[tokio::test]
async fn a_connect_failed_urf_cannot_read_says_what_does_not_parse() {
    let cases = [
        (connect_failed(None), "packetd's answer does not parse: cause: is absent"),
        (
            connect_failed(ax25_failed(0)),
            "packetd's answer does not parse: reason: 0 is not an AX.25 connect failure",
        ),
        (
            connect_failed(netrom_failed(7)),
            "packetd's answer does not parse: reason: 7 is not a NET/ROM connect failure",
        ),
    ];
    for (answer, said) in cases {
        let outcome = outcome(answer).await.unwrap_err();
        assert!(matches!(outcome, NotEstablished::Malformed(_)), "{outcome:?}");
        assert_eq!(outcome.to_string(), said);
    }
}

#[tokio::test]
async fn a_held_call_is_named_and_accepted() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    let mut listener = handle
        .listen(Listen::Ax25 { address: Some(id("N7LEM")), ports: Vec::new() })
        .await
        .unwrap();
    let held = listener.next().await;
    assert_eq!(held.caller(), &w1aw());
    let mut circuit = held.accept().await.unwrap();
    assert_eq!(circuit.established().await, Ok(Established { number: 7, ends: w1aw() }));
}

#[tokio::test]
async fn a_bind_hears_ui_frames_and_sends_them() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    let bound = Bound::Ax25 { address: id("N7LEM-10"), pids: vec![0xF0] };
    let mut bind = handle.bind(vhf(), bound).await.unwrap();
    let heard = bind.recv().await.unwrap();
    assert_eq!(
        heard,
        Received::Ui {
            port: vhf(),
            at: None,
            ui: Ui {
                source: id("W1AW"),
                destination: id("APRS"),
                via: vec![(id("WIDE2"), true)],
                pid: 0xF0,
                info: Bytes::from_static(b"!hi"),
            },
        }
    );
    let pid = ClientPid::try_from(0xF0).unwrap();
    assert_eq!(
        bind.send_ui(id("APZURF"), &[id("WIDE2-1")], pid, Bytes::from_static(b">x")).await.unwrap(),
        Sent::Ax25
    );
}

fn ham(address: &str) -> crate::types::arngll::Address {
    crate::types::arngll::Address::parse(address).unwrap()
}

#[tokio::test]
async fn an_arngll_bind_hears_messages_and_says_whether_one_was_acknowledged() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    let mut bind = handle.bind(vhf(), Bound::Arngll(ham("N7LEM/1"))).await.unwrap();
    assert_eq!(
        bind.recv().await.unwrap(),
        Received::Arngll {
            port: vhf(),
            at: None,
            datagram: Datagram {
                source: ham("W1AW"),
                destination: ham("N7LEM/1"),
                relay: Some(Relay::From(ham("VK2DOT"))),
                payload: Bytes::from_static(b"hello"),
            },
        }
    );
    let sent = bind.send_arngll(ham("W1AW"), None, Some(true), Bytes::from_static(b"hi")).await;
    assert_eq!(sent.unwrap(), Sent::Arngll { acknowledged: true, tries: 2 });
}

#[tokio::test]
async fn a_send_the_node_refuses_is_refused_with_the_nodes_status() {
    let double = Double { refuse_sends: true, ..Double::default() };
    let handle = Handle::register(serve(double).await).await.unwrap();
    let bind = handle.bind(vhf(), Bound::Arngll(ham("N7LEM/1"))).await.unwrap();
    let sent = bind.send_arngll(ham("W1AW"), None, None, Bytes::from_static(b"hi")).await;
    let Err(Error::Status(status)) = sent else {
        panic!("refused by the node, not {sent:?}");
    };
    assert_eq!(
        (status.code(), status.message()),
        (tonic::Code::InvalidArgument, "no route to W1AW")
    );
}

#[tokio::test]
async fn the_monitor_and_the_ports_are_read_as_named() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    assert_eq!(handle.ports().await.unwrap(), vec![vhf()]);
    let mut monitor = handle.monitor(Vec::new()).await.unwrap();
    let MonitorEvent::Observed(seen) = monitor.next().await else {
        panic!("the double observes a frame first");
    };
    assert_eq!((seen.port, seen.direction), (vhf(), Direction::Rx));
    let Some(Decoded { frame, layer3: None }) = seen.decoded else {
        panic!("the double's frame is decoded, {:?}", seen.decoded);
    };
    assert_eq!(
        (frame.src, frame.dst, frame.info.as_ref()),
        (id("W1AW"), id("APRS"), b"hi".as_slice())
    );
}

#[tokio::test]
async fn a_client_packetd_does_not_know_registers_again_and_carries_on() {
    let double = Double { forget_next_call: Mutex::new(true), ..Double::default() };
    let handle = Handle::register(serve(double).await).await.unwrap();
    let generation = handle.generation();
    let mut circuit = handle.connect(call()).await.unwrap();
    assert!(circuit.established().await.is_ok());
    assert_eq!(handle.generation(), generation);
}

#[tokio::test]
async fn a_client_of_a_restarted_packetd_registers_anew() {
    let double =
        Double { forget_next_call: Mutex::new(true), stale: Mutex::new(true), ..Double::default() };
    let handle = Handle::register(serve(double).await).await.unwrap();
    let mut changed = handle.instance();
    handle.connect(call()).await.unwrap();
    assert!(changed.has_changed().unwrap());
    assert_eq!(*changed.borrow_and_update(), 1);
}

#[tokio::test]
async fn a_client_unregisters() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    assert!(handle.unregister().await.is_ok());
}

#[tokio::test]
async fn a_call_established_with_ends_urf_cannot_read_fails_rather_than_waits() {
    let malformed = v1::Established { number: 7, protocol: None };
    let outcome = outcome(v1::circuit_event::Event::Established(malformed)).await.unwrap_err();
    assert_eq!(
        (&outcome, outcome.to_string()),
        (
            &NotEstablished::Malformed(Malformed::absent("protocol")),
            "packetd's answer does not parse: protocol: is absent".into()
        )
    );
}

fn ax25(call: &str) -> packet_api::v1::ax25::Address {
    id(call).into()
}

fn node(call: &str) -> packet_api::v1::ConfigureRequest {
    packet_api::v1::ConfigureRequest {
        netrom: Some(packet_api::v1::netrom::Node { callsign: Some(ax25(call)), alias: None }),
        ..Default::default()
    }
}

#[tokio::test]
async fn the_identity_configured_is_the_one_read_back_at_its_generation() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    let applied = handle.configure(node("KZ2X-1")).await.unwrap();
    assert_eq!(applied.generation, 1);
    let read = handle.configuration().await.unwrap();
    assert_eq!((read.generation, read.identity), (1, Some(node("KZ2X-1"))));
}

#[tokio::test]
async fn a_configure_expecting_a_generation_that_passed_is_refused() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    handle.configure(node("KZ2X-1")).await.unwrap();
    handle.configure(node("KZ2X-2")).await.unwrap();
    let stale = handle
        .configure(packet_api::v1::ConfigureRequest {
            expected_generation: Some(1),
            ..node("KZ2X-3")
        })
        .await
        .unwrap_err();
    assert_eq!(stale.reason(), Some(packet_api::v1::ErrorReason::ConfigurationChanged));
}

fn netrom_route(neighbour: &str) -> packet_api::v1::netrom::Route {
    packet_api::v1::netrom::Route {
        neighbour: Some(ax25(neighbour)),
        port: "vhf".into(),
        quality: 192,
        inp3: true,
    }
}

#[tokio::test]
async fn a_static_route_added_is_in_the_tables_until_removed() {
    use packet_api::v1::{route_add_request, route_remove_request};
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    handle
        .route_add(packet_api::v1::RouteAddRequest {
            protocol: Some(route_add_request::Protocol::Netrom(netrom_route("W2XYZ"))),
        })
        .await
        .unwrap();
    let tables = handle.route_stat().await.unwrap();
    assert_eq!(
        tables.neighbours,
        vec![packet_api::v1::netrom::Neighbour {
            node: Some(ax25("W2XYZ")),
            port: "vhf".into(),
            quality: 192,
            locked: true,
            inp3: true,
        }]
    );
    let remove = || packet_api::v1::RouteRemoveRequest {
        protocol: Some(route_remove_request::Protocol::Netrom(netrom_route("W2XYZ"))),
    };
    handle.route_remove(remove()).await.unwrap();
    assert_eq!(handle.route_stat().await.unwrap().neighbours, vec![]);
    let gone = handle.route_remove(remove()).await.unwrap_err();
    assert_eq!(gone.reason(), Some(packet_api::v1::ErrorReason::RouteNotFound));
}
