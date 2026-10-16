// SPDX-License-Identifier: ISC

use std::sync::Mutex;

use bytes::Bytes;

use super::double::{Double, serve};
use super::*;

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
    assert_eq!(circuit.recv().await, Event::Data(Bytes::from_static(b"hi")));
    assert_eq!(circuit.disconnect().await, Closed::Shutdown);
}

#[tokio::test]
async fn a_call_refused_says_so() {
    let double = Double { refuse_connect: true, ..Double::default() };
    let handle = Handle::register(serve(double).await).await.unwrap();
    let mut circuit = handle.connect(call()).await.unwrap();
    assert_eq!(circuit.established().await, Err(ConnectFailed::Refused));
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
    let mut bind = handle.bind(vhf(), id("N7LEM-10"), vec![0xF0]).await.unwrap();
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
    bind.send_ui(id("APZURF"), &[id("WIDE2-1")], pid, Bytes::from_static(b">x")).await.unwrap();
}

#[tokio::test]
async fn the_monitor_and_the_ports_are_read_as_named() {
    let handle = Handle::register(serve(Double::default()).await).await.unwrap();
    assert_eq!(handle.ports().await.unwrap(), vec![vhf()]);
    let mut monitor = handle.monitor(Vec::new()).await.unwrap();
    let seen = monitor.next().await;
    assert_eq!(
        (seen.port, seen.transmitted, seen.raw),
        (vhf(), false, Bytes::from_static(&[1, 2, 3]))
    );
}

#[tokio::test]
async fn a_client_the_engine_does_not_know_registers_again_and_carries_on() {
    let double = Double { forget_next_call: Mutex::new(true), ..Double::default() };
    let handle = Handle::register(serve(double).await).await.unwrap();
    let generation = handle.generation();
    let mut circuit = handle.connect(call()).await.unwrap();
    assert!(circuit.established().await.is_ok());
    assert_eq!(handle.generation(), generation);
}

#[tokio::test]
async fn a_client_of_a_restarted_engine_registers_anew() {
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
    let double = Double { malformed_established: true, ..Double::default() };
    let handle = Handle::register(serve(double).await).await.unwrap();
    let mut circuit = handle.connect(call()).await.unwrap();
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), circuit.established())
        .await
        .expect("the outcome, not a wait");
    assert_eq!(outcome, Err(ConnectFailed::Malformed));
}
