// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{broadcast, mpsc};

use super::*;
use crate::packet_v1::double::{Double, serve_at};
use crate::transport::{Endpoint, Port};
use crate::types::circuit::Received;

fn id(call: &str) -> station::Id {
    station::Id::parse(call).unwrap()
}

#[tokio::test]
async fn packetds_ports_are_numbered_as_it_lists_them() {
    let address = serve_at(Double::default()).await;
    let destinations =
        crate::session::Destinations::from_config(&crate::test_util::test_config()).unwrap();
    let listeners = Listeners::new(&id("N7LEM"), None, &destinations);
    let protocol = Protocol::attach(&address, Some(listeners), None, broadcast::channel(4).0);
    let listed = tokio::time::timeout(Duration::from_secs(10), async {
        while protocol.ports().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        protocol.ports()
    });
    let listed = listed.await.unwrap();
    assert_eq!(
        listed.values().map(|p| (p.num.get(), p.name.to_string())).collect::<Vec<_>>(),
        [(1, "vhf".to_owned()), (2, "LOCAL".to_owned())]
    );
}

fn vhf() -> port::Name {
    port::Name::parse("vhf").unwrap()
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
