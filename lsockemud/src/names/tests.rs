// SPDX-License-Identifier: ISC

use bytes::Bytes;
use packet_api::v1;
use rax25_testkit::socket::PATIENCE;
use rustix::io::Errno;
use tokio::sync::watch;
use urf::ax25;
use urf::packet;
use urf::packet::calls::Ax25;
use urf::packet::double::{Double, serve_at};
use urf::packet::link::{Link, Medium};
use urf::packet::wire::{Settings, Via};
use urf::port;
use urf::station::testing::id;

use super::*;
use crate::socket::ax25::{Name, Ports, Role};
use crate::testing::{bind_request, close_request, digipeater_bind_request, until};

fn on(port: &str, address: &str) -> Name {
    Name {
        address: id(address),
        ports: Ports::One(port.parse::<port::Name>().unwrap()),
        role: Role::Station,
    }
}

fn on_vhf(address: &str) -> Name {
    on("vhf", address)
}

fn everywhere(address: &str) -> Name {
    Name { address: id(address), ports: Ports::Every, role: Role::Station }
}

fn digipeater_on_vhf(address: &str) -> Name {
    Name { role: Role::Digipeater, ..on_vhf(address) }
}

fn caller() -> ax25::wire::Caller {
    ax25::wire::Caller {
        remote: id("N0CALL"),
        local: id("KZ2X-7"),
        via: Via::DIRECT,
        link: Link {
            port: "vhf".parse::<port::Name>().unwrap(),
            medium: Medium::Wire,
            bit_rate: 1200,
            largest_frame: 330,
        },
        version: Some(ax25::wire::Version::V2_0),
        rides_link: true,
        pid: ax25::wire::ClientPid::TEXT,
        behind: Via::DIRECT,
    }
}

fn rejected(ringing: u64) -> v1::RejectRequest {
    let descriptor = Bytes::from([&b"r"[..], &ringing.to_be_bytes()].concat());
    let call = v1::ax25::reject::Call::Ringing(v1::ax25::Ringing { descriptor });
    let reject = v1::ax25::Reject { call: Some(call) };
    v1::RejectRequest { protocol: Some(v1::reject_request::Protocol::Ax25(reject)) }
}

fn dial() -> ax25::wire::Dial {
    ax25::wire::Dial {
        destination: id("N0CALL"),
        ssid: None,
        via: Via::DIRECT,
        port: Some("vhf".parse::<port::Name>().unwrap()),
        mode: None,
        options: Settings::new(vec![ax25::wire::Setting::Pid(ax25::wire::ClientPid::TEXT)])
            .unwrap(),
        behalf: None,
    }
}

async fn packetd(double: Double) -> watch::Receiver<Option<packet::Handle>> {
    let channel = urf::dial::dial_lazy(&serve_at(double).await);
    let handle = packet::Handle::register(channel).await.unwrap();
    watch::channel(Some(handle)).1
}

#[test]
fn a_name_never_bound_is_unheld() {
    let mut held = Held::<Name, &str>::default();
    assert!(!held.share(&on_vhf("KZ2X-7")));
    assert_eq!(held.endpoint(&on_vhf("KZ2X-7")), None);
}

#[test]
fn a_name_bound_is_shared_by_the_next_holder_and_is_its_endpoint() {
    let mut held = Held::default();
    held.insert(on_vhf("KZ2X-7"), "vhf endpoint");
    assert!(held.share(&on_vhf("KZ2X-7")));
    assert_eq!(held.endpoint(&on_vhf("KZ2X-7")), Some(&"vhf endpoint"));
}

#[test]
fn an_address_on_one_port_on_another_port_and_on_every_port_are_three_names() {
    let mut held = Held::default();
    held.insert(on_vhf("KZ2X-7"), "vhf endpoint");
    assert!(!held.share(&on("hf", "KZ2X-7")));
    assert!(!held.share(&everywhere("KZ2X-7")));
    assert!(!held.share(&on_vhf("KZ2X-8")));
}

#[test]
fn an_address_as_a_station_and_as_a_digipeater_are_two_names() {
    let mut held = Held::default();
    held.insert(on_vhf("KZ2X-7"), "station endpoint");
    assert!(!held.share(&digipeater_on_vhf("KZ2X-7")));
    held.insert(digipeater_on_vhf("KZ2X-7"), "digipeater endpoint");
    assert_eq!(held.endpoint(&on_vhf("KZ2X-7")), Some(&"station endpoint"));
    assert_eq!(held.endpoint(&digipeater_on_vhf("KZ2X-7")), Some(&"digipeater endpoint"));
}

#[test]
fn the_endpoint_is_given_back_when_the_last_holder_has_gone() {
    let mut held = Held::default();
    held.insert(everywhere("KZ2X-7"), "endpoint");
    held.share(&everywhere("KZ2X-7"));
    held.share(&everywhere("KZ2X-7"));
    assert_eq!(held.release(&everywhere("KZ2X-7")), Released::Kept);
    assert_eq!(held.release(&everywhere("KZ2X-7")), Released::Kept);
    assert_eq!(held.release(&everywhere("KZ2X-7")), Released::Last("endpoint"));
    assert_eq!(held.endpoint(&everywhere("KZ2X-7")), None);
    assert!(!held.share(&everywhere("KZ2X-7")));
}

#[test]
fn releasing_a_name_not_held_keeps_the_names_held() {
    let mut held = Held::default();
    held.insert(on_vhf("KZ2X-7"), "endpoint");
    assert_eq!(held.release(&on("hf", "KZ2X-7")), Released::Kept);
    assert_eq!(held.endpoint(&on_vhf("KZ2X-7")), Some(&"endpoint"));
}

#[test]
fn a_call_to_a_name_no_socket_listens_at_is_taken_by_none() {
    assert_eq!(Listeners::<&str>::default().newest(), None);
}

#[test]
fn a_call_is_taken_by_the_listener_bound_last_whatever_order_they_listened_in() {
    let mut listeners = Listeners::default();
    listeners.insert(Order(2), "bound second");
    listeners.insert(Order(1), "bound first");
    listeners.insert(Order(3), "bound third");
    assert_eq!(listeners.newest(), Some((Order(3), &"bound third")));
}

#[test]
fn a_listener_that_stopped_is_forgotten_and_the_one_bound_before_it_takes_the_call() {
    let mut listeners = Listeners::default();
    listeners.insert(Order(1), "bound first");
    listeners.insert(Order(2), "bound second");
    listeners.forget(Order(2));
    assert_eq!(listeners.newest(), Some((Order(1), &"bound first")));
    listeners.forget(Order(1));
    assert_eq!(listeners.newest(), None);
}

#[test]
fn forgetting_a_listener_never_heard_of_keeps_the_others() {
    let mut listeners = Listeners::default();
    listeners.insert(Order(4), "listening");
    listeners.forget(Order(5));
    assert_eq!(listeners.newest(), Some((Order(4), &"listening")));
}

fn taking(receivers: &[(u64, Take)]) -> Receivers<Take> {
    let mut taking = Receivers::default();
    for &(order, take) in receivers {
        taking.insert(Order(order), take);
    }
    taking
}

#[test]
fn a_frame_goes_to_every_receiver_taking_a_copy_and_to_the_newest_taking_it_first() {
    let receivers = taking(&[
        (1, Take::Copy),
        (2, Take::Newest),
        (3, Take::Nothing),
        (4, Take::Copy),
        (5, Take::Newest),
        (6, Take::Nothing),
    ]);
    assert_eq!(receivers.takers(|take| *take), [Order(5), Order(4), Order(1)]);
}

#[test]
fn a_frame_no_receiver_takes_goes_nowhere() {
    assert_eq!(Receivers::<Take>::default().takers(|take| *take), []);
    let receivers = taking(&[(1, Take::Nothing), (2, Take::Nothing)]);
    assert_eq!(receivers.takers(|take| *take), []);
}

#[test]
fn a_receiver_received_again_takes_as_it_says_now() {
    let mut receivers = taking(&[(1, Take::Newest), (2, Take::Copy)]);
    receivers.insert(Order(2), Take::Nothing);
    assert_eq!(receivers.takers(|take| *take), [Order(1)]);
    if let Some(take) = receivers.get_mut(Order(1)) {
        *take = Take::Copy;
    }
    assert_eq!(receivers.takers(|take| *take), [Order(1)]);
    assert_eq!(receivers.get(Order(1)), Some(&Take::Copy));
}

#[test]
fn a_receiver_not_kept_takes_nothing() {
    let mut receivers = taking(&[(1, Take::Copy), (2, Take::Newest), (3, Take::Copy)]);
    receivers.retain(|take| *take != Take::Newest);
    assert_eq!(receivers.takers(|take| *take), [Order(3), Order(1)]);
    assert_eq!(receivers.get(Order(2)), None);
}

#[tokio::test]
async fn the_first_holder_binds_the_name_at_packetd_and_the_next_binds_nothing() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let _first = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let _second = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let _everywhere = names.hold(everywhere("KZ2X-7")).await.unwrap();
    assert_eq!(
        recorder.binds(),
        vec![bind_request("KZ2X", 7, &["vhf"]), bind_request("KZ2X", 7, &[])]
    );
}

#[tokio::test]
async fn a_digipeater_name_is_bound_at_packetd_as_a_digipeater() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let _station = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let _digipeater = names.hold(digipeater_on_vhf("KZ2X-7")).await.unwrap();
    let _shared = names.hold(digipeater_on_vhf("KZ2X-7")).await.unwrap();
    let expected =
        vec![bind_request("KZ2X", 7, &["vhf"]), digipeater_bind_request("KZ2X", 7, &["vhf"])];
    assert_eq!(recorder.binds(), expected);
}

#[tokio::test]
async fn the_name_is_closed_at_packetd_when_the_last_lease_is_dropped() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let first = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let second = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    drop(first);
    let _other = names.hold(on_vhf("KZ2X-8")).await.unwrap();
    assert_eq!(recorder.closes(), Vec::new());
    drop(second);
    let closes = until(|| Some(recorder.closes()).filter(|closes| !closes.is_empty())).await;
    assert_eq!(closes, vec![close_request(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn a_name_packetd_refuses_is_eaddrinuse_and_is_not_held() {
    let (double, recorder) = Double::recording();
    recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
    let names = Handle::<Ax25>::start(packetd(double).await);
    assert_eq!(names.hold(on_vhf("KZ2X-7")).await.err(), Some(Errno::ADDRINUSE));
    recorder.refuse_binds_at(Vec::new());
    let _held = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    assert_eq!(
        recorder.binds(),
        vec![bind_request("KZ2X", 7, &["vhf"]), bind_request("KZ2X", 7, &["vhf"])]
    );
}

#[tokio::test]
async fn without_packetd_a_name_is_enetdown() {
    let names = Handle::<Ax25>::start(watch::channel(None).1);
    assert_eq!(names.hold(on_vhf("KZ2X-7")).await.err(), Some(Errno::NETDOWN));
}

#[tokio::test]
async fn a_call_to_a_held_name_is_rejected_at_once() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let _held = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    recorder.rings(0, caller());
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| !rejects.is_empty())).await;
    assert_eq!(rejects, vec![rejected(3)]);
}

#[tokio::test]
async fn forty_calls_to_a_held_name_are_each_rejected_and_a_dial_from_it_still_places_its_call() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let _held = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    for _ in 0..40 {
        recorder.rings(0, caller());
    }
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| rejects.len() >= 40)).await;
    let ringing = [
        3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31, 33, 35, 37, 39, 41, 43, 45, 47, 49,
        51, 53, 55, 57, 59, 61, 63, 65, 67, 69, 71, 73, 75, 77, 79, 81,
    ];
    assert_eq!(rejects, ringing.map(rejected));
    names.dial(Origin::Held(on_vhf("KZ2X-7")), dial()).await.unwrap();
    let endpoint =
        v1::ax25::Endpoint { descriptor: Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1]) };
    let placed = v1::ax25::ConnectRequest { endpoint: Some(endpoint), dial: Some(dial().into()) };
    assert_eq!(recorder.connects(), vec![placed]);
}

#[tokio::test]
async fn a_call_to_a_name_a_socket_listens_at_goes_to_that_socket() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let held = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let mut rings = names.listen(&held).await;
    recorder.rings(0, caller());
    let ring = tokio::time::timeout(PATIENCE, rings.recv()).await.unwrap().unwrap();
    assert_eq!((ring.rung.number(), ring.rung.caller()), (4, &caller()));
    assert_eq!(recorder.rejects(), Vec::new());
}

#[tokio::test]
async fn a_call_is_taken_by_the_socket_bound_last_at_a_name_whichever_listened_first() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let first = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let second = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let mut second_rings = names.listen(&second).await;
    let mut first_rings = names.listen(&first).await;
    recorder.rings(0, caller());
    let ring = tokio::time::timeout(PATIENCE, second_rings.recv()).await.unwrap().unwrap();
    assert_eq!(ring.rung.number(), 4);
    assert!(first_rings.try_recv().is_err());
}

#[tokio::test]
async fn a_call_passes_over_a_listener_that_has_gone_to_the_one_bound_before_it() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let first = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let second = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let mut first_rings = names.listen(&first).await;
    drop(names.listen(&second).await);
    recorder.rings(0, caller());
    let ring = tokio::time::timeout(PATIENCE, first_rings.recv()).await.unwrap().unwrap();
    assert_eq!(ring.rung.number(), 4);
}

#[tokio::test]
async fn a_call_to_a_name_whose_only_listener_has_gone_is_rejected() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let held = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    drop(names.listen(&held).await);
    recorder.rings(0, caller());
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| !rejects.is_empty())).await;
    assert_eq!(rejects, vec![rejected(3)]);
}

#[tokio::test]
async fn a_shared_lease_holds_the_name_until_it_and_the_one_it_was_shared_from_are_dropped() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let first = names.hold(on_vhf("KZ2X-7")).await.unwrap();
    let shared = names.share(&first).await.unwrap();
    drop(first);
    let _other = names.hold(on_vhf("KZ2X-8")).await.unwrap();
    assert_eq!(
        recorder.binds(),
        vec![bind_request("KZ2X", 7, &["vhf"]), bind_request("KZ2X", 8, &["vhf"])]
    );
    assert_eq!(recorder.closes(), Vec::new());
    drop(shared);
    let closes = until(|| Some(recorder.closes()).filter(|closes| !closes.is_empty())).await;
    assert_eq!(closes, vec![close_request(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn holding_only_a_name_when_none_is_held_binds_it() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let mut lease = None;
    assert_eq!(names.hold_instead(&mut lease, on_vhf("KZ2X-7")).await, Ok(()));
    assert_eq!(lease.as_ref().map(|lease| &lease.name), Some(&on_vhf("KZ2X-7")));
    assert_eq!(recorder.binds(), vec![bind_request("KZ2X", 7, &["vhf"])]);
}

#[tokio::test]
async fn holding_only_the_name_held_keeps_its_lease_and_binds_nothing() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let mut lease = Some(names.hold(on_vhf("KZ2X-7")).await.unwrap());
    assert_eq!(names.hold_instead(&mut lease, on_vhf("KZ2X-7")).await, Ok(()));
    let held = lease.as_ref().map(|lease| (&lease.name, lease.order));
    assert_eq!(held, Some((&on_vhf("KZ2X-7"), Order(1))));
    assert_eq!(recorder.binds(), vec![bind_request("KZ2X", 7, &["vhf"])]);
    assert_eq!(recorder.closes(), Vec::new());
}

#[tokio::test]
async fn holding_only_another_name_releases_the_one_held_and_binds_the_other() {
    let (double, recorder) = Double::recording();
    let names = Handle::<Ax25>::start(packetd(double).await);
    let mut lease = Some(names.hold(on_vhf("KZ2X-7")).await.unwrap());
    assert_eq!(names.hold_instead(&mut lease, on_vhf("KZ2X-8")).await, Ok(()));
    let held = lease.as_ref().map(|lease| (&lease.name, lease.order));
    assert_eq!(held, Some((&on_vhf("KZ2X-8"), Order(1))));
    assert_eq!(
        recorder.binds(),
        vec![bind_request("KZ2X", 7, &["vhf"]), bind_request("KZ2X", 8, &["vhf"])]
    );
    let closes = until(|| Some(recorder.closes()).filter(|closes| !closes.is_empty())).await;
    assert_eq!(closes, vec![close_request(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn holding_only_a_name_packetd_refuses_is_its_errno_and_keeps_the_one_held() {
    let (double, recorder) = Double::recording();
    recorder.refuse_binds_at(vec![id("KZ2X-8").into()]);
    let names = Handle::<Ax25>::start(packetd(double).await);
    let mut lease = Some(names.hold(on_vhf("KZ2X-7")).await.unwrap());
    let refused = names.hold_instead(&mut lease, on_vhf("KZ2X-8")).await;
    assert_eq!(refused, Err(Errno::ADDRINUSE));
    let held = lease.as_ref().map(|lease| (&lease.name, lease.order));
    assert_eq!(held, Some((&on_vhf("KZ2X-7"), Order(1))));
    assert_eq!(recorder.closes(), Vec::new());
}
