// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{broadcast, mpsc};

use super::*;
use crate::circuit::{Circuit, Received};
use crate::packet::double::{Double, serve};
use crate::transport::{Answered, Info, Router};
use crate::transport::{Endpoint, Port};

struct Recorder(mpsc::UnboundedSender<(Info, Circuit)>);

#[async_trait::async_trait]
impl Router for Recorder {
    async fn route(&self, info: Info, circuit: Circuit) -> Answered {
        let _ = self.0.send((info, circuit));
        Answered::Transfer
    }
}

fn id(call: &str) -> station::Id {
    station::Id::parse(call).unwrap()
}

fn vhf() -> port::Name {
    port::Name::parse("vhf").unwrap()
}

async fn attached(double: Double) -> Protocol {
    let channel = serve(double).await;
    let (monitor, _) = broadcast::channel(4);
    let destinations =
        crate::session::Destinations::from_config(&crate::test_util::test_config()).unwrap();
    let listeners = Listeners::new(&id("N7LEM"), None, &destinations);
    let (ports, handle) = (Arc::new(Ports::default()), watch::channel(None));
    let (router, waiting) = watch::channel(None);
    let attaching = Attaching {
        channel,
        listeners,
        identity: None,
        monitor,
        ports: ports.clone(),
        registered: handle.0,
    };
    tokio::spawn(attaching.run(waiting));
    let detached = CancellationToken::new();
    Protocol(
        Inner::Attached(Attached {
            handle: handle.1,
            ports,
            binds: Mutex::default(),
            router,
            _detached: detached.drop_guard(),
        }),
        None,
    )
}

async fn ready(protocol: &Protocol) {
    let Inner::Attached(attached) = &protocol.0 else {
        panic!("attached to packetd");
    };
    for _ in 0..100 {
        if !protocol.ports().is_empty() && attached.handle.borrow().is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never attached to packetd");
}

#[tokio::test]
async fn packetds_ports_are_numbered_as_it_lists_them() {
    let protocol = attached(Double::default()).await;
    ready(&protocol).await;
    let ports = protocol.ports();
    assert_eq!(
        ports.values().map(|p| (p.num.get(), p.name.clone())).collect::<Vec<_>>(),
        vec![(1, vhf())]
    );
}

#[tokio::test]
async fn a_call_placed_is_named_by_what_packetd_said_and_moves_data() {
    let protocol = attached(Double::default()).await;
    ready(&protocol).await;
    let endpoint =
        Endpoint::Ax25 { port: Some(vhf()), dst: id("W1AW"), via: Vec::new(), src: id("N7LEM") };
    let mut placed = protocol.connect(endpoint).await.unwrap();
    assert_eq!(
        (placed.id, placed.protocol, placed.port),
        (CircuitId(7), transport::Protocol::Ax25, Some(vhf()))
    );
    placed.circuit.sender().send(Bytes::from_static(b"hi")).await.unwrap();
    assert_eq!(placed.circuit.recv().await, Ok(Received::Data(Bytes::from_static(b"hi"))));
}

#[tokio::test]
async fn a_refused_call_fails_saying_busy() {
    let refused = packet_api::v1::ConnectFailed {
        cause: Some(packet_api::v1::connect_failed::Cause::Ax25(
            packet_api::v1::ax25::ConnectFailed {
                reason: packet_api::v1::ax25::connect_failed::Reason::Refused.into(),
            },
        )),
    };
    let outcome = Some(packet_api::v1::circuit_event::Event::ConnectFailed(refused));
    let protocol = attached(Double { outcome, ..Double::default() }).await;
    ready(&protocol).await;
    let endpoint =
        Endpoint::Ax25 { port: Some(vhf()), dst: id("W1AW"), via: Vec::new(), src: id("N7LEM") };
    let refused = protocol.connect(endpoint).await.err().expect("the call refused");
    assert_eq!(
        (&refused, refused.to_string()),
        (
            &ProtocolError::NotEstablished(packet::NotEstablished::Failed(
                packet::ConnectFailed::Ax25(packet::failed::Ax25::Refused)
            )),
            "busy".to_owned()
        )
    );
}

#[tokio::test]
async fn a_held_call_reaches_the_router_with_who_called_whom() {
    let protocol = attached(Double::default()).await;
    ready(&protocol).await;
    let (arrived, mut arrivals) = mpsc::unbounded_channel();
    protocol.listen(Arc::new(Recorder(arrived)));
    let (info, _circuit) =
        tokio::time::timeout(Duration::from_secs(10), arrivals.recv()).await.unwrap().unwrap();
    assert_eq!(
        (info.remote, info.local, info.protocol, info.port, info.circuit),
        (
            transport::Address::Station(id("W1AW")),
            transport::Address::Station(id("N7LEM")),
            transport::Protocol::Ax25,
            Some(vhf()),
            CircuitId(7)
        )
    );
}

#[tokio::test]
async fn a_ui_frame_goes_out_through_a_bind() {
    let protocol = attached(Double::default()).await;
    ready(&protocol).await;
    let sent =
        protocol.send_ui(&vhf(), id("N7LEM"), id("ID"), &[], Bytes::from_static(b"N7LEM")).await;
    assert_eq!(sent, Ok(()));
}

#[tokio::test]
async fn a_station_with_no_packetd_places_no_call_and_offers_no_port() {
    let protocol = Protocol::none();
    let endpoint = Endpoint::Netrom { dst: id("W1AW"), user: id("N7LEM") };
    assert_eq!(protocol.connect(endpoint).await.err(), Some(ProtocolError::NotConfigured));
    let sent = protocol.send_ui(&vhf(), id("N7LEM"), id("ID"), &[], Bytes::new()).await;
    assert_eq!(sent, Err(ProtocolError::NotConfigured));
    assert_eq!(protocol.routes().await.err(), Some(ProtocolError::NotConfigured));
    assert_eq!(protocol.status().await.err(), Some(ProtocolError::NotConfigured));
    assert!(protocol.ports().is_empty());
}

fn two_meters() -> BTreeMap<port::Num, Port> {
    let num = port::Num::new(1).unwrap();
    BTreeMap::from([(num, Port { num, name: port::Name::parse("2m").unwrap() })])
}

#[tokio::test]
async fn a_double_answers_from_a_circuit_pair_and_records_what_it_sends() {
    let (calls, mut dialled) = mpsc::channel(1);
    let (ui, mut sent) = mpsc::unbounded_channel();
    let protocol = crate::test_util::Double {
        ports: vec![(1, "2m")],
        ui: Some(ui),
        ..crate::test_util::Double::answering(calls)
    }
    .protocol();
    assert_eq!(protocol.ports(), two_meters());
    let endpoint = Endpoint::Netrom { dst: id("W1AW"), user: id("N7LEM") };
    let mut placed = protocol.connect(endpoint.clone()).await.unwrap();
    let (asked, far) = dialled.recv().await.unwrap();
    assert_eq!(asked, endpoint);
    far.sender().send(Bytes::from_static(b"hi")).await.unwrap();
    assert_eq!(placed.circuit.recv().await, Ok(Received::Data(Bytes::from_static(b"hi"))));
    let port = port::Name::parse("2m").unwrap();
    protocol
        .send_ui(&port, id("N7LEM"), id("ID"), &[], Bytes::from_static(b"N7LEM"))
        .await
        .unwrap();
    assert_eq!(
        sent.recv().await,
        Some(SentUi {
            port,
            src: id("N7LEM"),
            dst: id("ID"),
            path: Vec::new(),
            payload: Bytes::from_static(b"N7LEM")
        })
    );
}
