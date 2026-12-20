// SPDX-License-Identifier: ISC

use bytes::Bytes;
use packet_api::v1;
use rustix::io::Errno;
use tokio::sync::watch;
use urf::packet;
use urf::packet::double::{Double, serve_at};
use urf::types::port;
use urf::types::station::testing::id;

use super::*;
use crate::testing::until;

fn on(port: &str, address: &str) -> Name {
    Name { address: id(address), ports: Ports::One(port::Name::parse(port).unwrap()) }
}

fn on_vhf(address: &str) -> Name {
    on("vhf", address)
}

fn everywhere(address: &str) -> Name {
    Name { address: id(address), ports: Ports::Every }
}

async fn packetd(double: Double) -> watch::Receiver<Option<packet::Handle>> {
    let channel = urf::dial::dial_lazy(&serve_at(double).await);
    let handle = packet::Handle::register(channel).await.unwrap();
    watch::channel(Some(handle)).1
}

fn bound(callsign: &str, ssid: u32, ports: &[&str]) -> v1::BindRequest {
    let name = v1::ax25::Name {
        station: Some(v1::ax25::Pattern { callsign: callsign.to_owned(), ssid: Some(ssid) }),
        ports: ports.iter().map(|&port| port.to_owned()).collect(),
        pids: Vec::new(),
        peers: Vec::new(),
    };
    let bind = v1::ax25::Bind { name: Some(name), backlog: None, answer_time: None };
    v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Ax25(bind)) }
}

fn closed(descriptor: &'static [u8]) -> v1::CloseRequest {
    let endpoint = v1::ax25::Endpoint { descriptor: Bytes::from_static(descriptor) };
    v1::CloseRequest { endpoint: Some(v1::close_request::Endpoint::Ax25(endpoint)) }
}

#[test]
fn a_name_never_bound_is_unheld() {
    let mut held = Held::<&str>::default();
    assert_eq!(held.hold(&on_vhf("KZ2X-7")), Holding::Unheld);
    assert_eq!(held.endpoint(&on_vhf("KZ2X-7")), None);
}

#[test]
fn a_name_bound_is_shared_by_the_next_holder_and_is_its_endpoint() {
    let mut held = Held::default();
    held.bound(on_vhf("KZ2X-7"), "vhf endpoint");
    assert_eq!(held.hold(&on_vhf("KZ2X-7")), Holding::Shared);
    assert_eq!(held.endpoint(&on_vhf("KZ2X-7")), Some(&"vhf endpoint"));
}

#[test]
fn an_address_on_one_port_on_another_port_and_on_every_port_are_three_names() {
    let mut held = Held::default();
    held.bound(on_vhf("KZ2X-7"), "vhf endpoint");
    assert_eq!(held.hold(&on("hf", "KZ2X-7")), Holding::Unheld);
    assert_eq!(held.hold(&everywhere("KZ2X-7")), Holding::Unheld);
    assert_eq!(held.hold(&on_vhf("KZ2X-8")), Holding::Unheld);
}

#[test]
fn the_endpoint_is_given_back_when_the_last_holder_has_gone() {
    let mut held = Held::default();
    held.bound(everywhere("KZ2X-7"), "endpoint");
    held.hold(&everywhere("KZ2X-7"));
    held.hold(&everywhere("KZ2X-7"));
    assert_eq!(held.release(&everywhere("KZ2X-7")), Released::Kept);
    assert_eq!(held.release(&everywhere("KZ2X-7")), Released::Kept);
    assert_eq!(held.release(&everywhere("KZ2X-7")), Released::Last("endpoint"));
    assert_eq!(held.endpoint(&everywhere("KZ2X-7")), None);
    assert_eq!(held.hold(&everywhere("KZ2X-7")), Holding::Unheld);
}

#[test]
fn releasing_a_name_not_held_keeps_the_names_held() {
    let mut held = Held::default();
    held.bound(on_vhf("KZ2X-7"), "endpoint");
    assert_eq!(held.release(&on("hf", "KZ2X-7")), Released::Kept);
    assert_eq!(held.endpoint(&on_vhf("KZ2X-7")), Some(&"endpoint"));
}

#[tokio::test]
async fn the_first_holder_binds_the_name_at_packetd_and_the_next_binds_nothing() {
    let (double, recorder) = Double::recording();
    let names = Handle::start(packetd(double).await);
    let _first = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let _second = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let _everywhere = names.hold(everywhere("KZ2X-7")).await.unwrap();
    assert_eq!(recorder.binds(), vec![bound("KZ2X", 7, &["vhf"]), bound("KZ2X", 7, &[])]);
}

#[tokio::test]
async fn the_name_is_closed_at_packetd_when_the_last_lease_is_dropped() {
    let (double, recorder) = Double::recording();
    let names = Handle::start(packetd(double).await);
    let first = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let second = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    drop(first);
    let _other = names.hold(on_vhf("KZ2X-8")).await.unwrap();
    assert_eq!(recorder.closes(), Vec::new());
    drop(second);
    let closes = until(|| Some(recorder.closes()).filter(|closes| !closes.is_empty())).await;
    assert_eq!(closes, vec![closed(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn a_name_packetd_refuses_is_eaddrinuse_and_is_not_held() {
    let (double, recorder) = Double::recording();
    recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
    let names = Handle::start(packetd(double).await);
    assert_eq!(names.hold(on_vhf("KZ2X-7")).await.err(), Some(Errno::ADDRINUSE));
    recorder.refuse_binds_at(Vec::new());
    let _held = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    assert_eq!(recorder.binds(), vec![bound("KZ2X", 7, &["vhf"]), bound("KZ2X", 7, &["vhf"])]);
}

#[tokio::test]
async fn without_packetd_a_name_is_enetdown() {
    let names = Handle::start(watch::channel(None).1);
    assert_eq!(names.hold(on_vhf("KZ2X-7")).await.err(), Some(Errno::NETDOWN));
}
