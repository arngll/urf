// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use packet_api::v1;
use rustix::io::Errno;
use urf::dial::SocketPath;
use urf::packet::double::{Double, Recorder, serve_control};
use urf::types::netrom::routing::Quality;
use urf::types::port;
use urf::types::rose::Address;
use urf::types::station::testing::id;
use urf::wire::Bounded;
use urf::wire::ax25::{self, Path};
use urf::wire::link::{Framing, Mode, Modulation};
use urf::wire::netrom::NeighborSettings;
use urf::wire::rose::{FarEnds, Node, Route, Workaround};
use urf::wire::station::{
    Identity, Neighbor, NeighborOptions, NeighborRemove, NeighborStatus, RouteRemove, Routes,
};

use super::*;

async fn packetd(neighbors: Vec<NeighborStatus>) -> (Packetd, Recorder) {
    let (double, recorder) = Double::recording();
    recorder.neighbors_as(neighbors);
    recorder.routes_as(Routes::default());
    let directory = tempfile::tempdir().unwrap();
    let at = SocketPath::new(directory.path().join("control.sock")).unwrap();
    serve_control(double, &at).await;
    let control = Control::over(urf::dial::dial_lazy(&at.into()));
    (Packetd { control, _directory: directory }, recorder)
}

struct Packetd {
    control: Control,
    _directory: tempfile::TempDir,
}

fn vhf() -> port::Name {
    port::Name::parse("vhf").unwrap()
}

fn path(hops: &[&str]) -> Path {
    Path::new(hops.iter().map(|hop| id(hop)).collect()).unwrap()
}

fn neighbor(address: &str, via: &[&str]) -> Neighbor {
    Neighbor {
        port: vhf(),
        address: id(address),
        via: path(via),
        mode: None,
        netrom: None,
        max_calls: None,
        options: NeighborOptions::default(),
    }
}

fn with_long_info_fields() -> NeighborOptions {
    NeighborOptions {
        link: BTreeSet::from([ax25::Workaround::LongInfoFields]),
        ..NeighborOptions::default()
    }
}

fn status(neighbor: Neighbor, configured: bool) -> NeighborStatus {
    NeighborStatus {
        neighbor,
        configured,
        heard_in: None,
        last_heard: None,
        frames_sent: 0,
        frames_received: 0,
        bytes_sent: 0,
        bytes_received: 0,
        conditions: None,
        quality: None,
        rose: None,
    }
}

fn netrom(quality: u8, inp3: bool) -> NeighborSettings {
    NeighborSettings { quality: Quality::new(quality), inp3 }
}

fn g3ruh() -> Mode {
    Mode { modulation: Modulation::G3ruh9600, framing: Framing::Il2p }
}

fn added(neighbor: Neighbor) -> v1::NeighborAddRequest {
    v1::NeighborAddRequest { neighbor: Some(neighbor.into()) }
}

fn removed(address: &str) -> v1::NeighborRemoveRequest {
    NeighborRemove { port: vhf(), address: id(address) }.into()
}

fn route_to(prefix: &str, neighbor: &str) -> Route {
    Route {
        prefix: Address::parse_str(prefix).unwrap(),
        digits: Bounded::new(6).unwrap(),
        neighbor: id(neighbor),
        port: vhf(),
    }
}

fn route_added(route: Route) -> v1::RouteAddRequest {
    v1::RouteAddRequest { rose: Some(route.into()) }
}

fn route_removed(route: Route) -> v1::RouteRemoveRequest {
    RouteRemove::Rose(route).into()
}

#[tokio::test]
async fn an_ax25_route_to_a_neighbor_packetd_lacks_adds_it_by_its_digipeaters() {
    let (packetd, recorder) = packetd(Vec::new()).await;
    let change = Change::AddAx25 { port: vhf(), address: id("N0CALL"), via: path(&["G4KLX"]) };
    assert_eq!(change.make(&packetd.control).await, Ok(()));
    assert_eq!(recorder.neighbors_added(), [added(neighbor("N0CALL", &["G4KLX"]))]);
}

#[tokio::test]
async fn an_ax25_route_to_a_configured_neighbor_changes_its_digipeaters_and_keeps_the_rest() {
    let configured = Neighbor {
        mode: Some(g3ruh()),
        netrom: Some(netrom(200, true)),
        max_calls: None,
        options: with_long_info_fields(),
        ..neighbor("N0CALL", &[])
    };
    let (packetd, recorder) = packetd(vec![status(configured.clone(), true)]).await;
    let change = Change::AddAx25 { port: vhf(), address: id("N0CALL"), via: path(&["G4KLX"]) };
    assert_eq!(change.make(&packetd.control).await, Ok(()));
    let expected = Neighbor { via: path(&["G4KLX"]), ..configured };
    assert_eq!(recorder.neighbors_added(), [added(expected)]);
}

#[tokio::test]
async fn a_neighbor_packetd_has_only_heard_is_added_as_if_it_lacked_it() {
    let heard = Neighbor { mode: Some(g3ruh()), ..neighbor("N0CALL", &["RELAY"]) };
    let (packetd, recorder) = packetd(vec![status(heard, false)]).await;
    let change = Change::AddAx25 { port: vhf(), address: id("N0CALL"), via: path(&[]) };
    assert_eq!(change.make(&packetd.control).await, Ok(()));
    assert_eq!(recorder.neighbors_added(), [added(neighbor("N0CALL", &[]))]);
}

#[tokio::test]
async fn a_netrom_neighbor_packetd_lacks_is_added_with_its_quality_and_digipeaters() {
    let (packetd, recorder) = packetd(Vec::new()).await;
    let change = Change::AddNetrom {
        port: vhf(),
        address: id("N0CALL-7"),
        via: path(&["G4KLX"]),
        quality: Quality::new(192).unwrap(),
    };
    assert_eq!(change.make(&packetd.control).await, Ok(()));
    let expected =
        Neighbor { netrom: Some(netrom(192, false)), ..neighbor("N0CALL-7", &["G4KLX"]) };
    assert_eq!(recorder.neighbors_added(), [added(expected)]);
}

#[tokio::test]
async fn a_configured_netrom_neighbor_takes_the_quality_and_keeps_its_digipeaters_mode_and_inp3() {
    let configured = Neighbor {
        mode: Some(g3ruh()),
        netrom: Some(netrom(100, true)),
        max_calls: None,
        options: with_long_info_fields(),
        ..neighbor("N0CALL-7", &["RELAY"])
    };
    let (packetd, recorder) = packetd(vec![status(configured.clone(), true)]).await;
    let change = Change::AddNetrom {
        port: vhf(),
        address: id("N0CALL-7"),
        via: path(&["G4KLX"]),
        quality: Quality::new(192).unwrap(),
    };
    assert_eq!(change.make(&packetd.control).await, Ok(()));
    let expected = Neighbor { netrom: Some(netrom(192, true)), ..configured };
    assert_eq!(recorder.neighbors_added(), [added(expected)]);
}

#[tokio::test]
async fn a_neighbor_removed_is_asked_of_packetd_by_its_port_and_address() {
    let (packetd, recorder) = packetd(vec![status(neighbor("N0CALL", &[]), true)]).await;
    let change = Change::RemoveAx25 { port: vhf(), address: id("N0CALL") };
    assert_eq!(change.make(&packetd.control).await, Ok(()));
    assert_eq!(recorder.neighbors_removed(), [removed("N0CALL")]);
}

#[tokio::test]
async fn an_ax25_neighbor_packetd_lacks_removed_is_nothing_and_a_netrom_neighbor_einval() {
    let (packetd, recorder) = packetd(Vec::new()).await;
    let ax25 = Change::RemoveAx25 { port: vhf(), address: id("N0CALL") };
    assert_eq!(ax25.make(&packetd.control).await, Ok(()));
    let netrom = Change::RemoveNetrom { port: vhf(), address: id("N0CALL") };
    assert_eq!(netrom.make(&packetd.control).await, Err(Errno::INVAL));
    assert_eq!(recorder.neighbors_removed(), [removed("N0CALL"), removed("N0CALL")]);
}

#[tokio::test]
async fn a_rose_route_through_a_neighbor_packetd_lacks_adds_the_neighbor_first() {
    let (packetd, recorder) = packetd(Vec::new()).await;
    let change = Change::AddRose { route: route_to("3100760000", "G4KLX"), via: path(&["RELAY"]) };
    assert_eq!(change.make(&packetd.control).await, Ok(()));
    assert_eq!(recorder.neighbors_added(), [added(neighbor("G4KLX", &["RELAY"]))]);
    assert_eq!(recorder.routes_added(), [route_added(route_to("3100760000", "G4KLX"))]);
}

#[tokio::test]
async fn a_rose_route_through_a_configured_neighbor_adds_the_route_alone() {
    let configured = neighbor("G4KLX", &[]);
    let (packetd, recorder) = packetd(vec![status(configured, true)]).await;
    let change = Change::AddRose { route: route_to("3100760000", "G4KLX"), via: path(&["RELAY"]) };
    assert_eq!(change.make(&packetd.control).await, Ok(()));
    assert_eq!(recorder.neighbors_added(), []);
    assert_eq!(recorder.routes_added(), [route_added(route_to("3100760000", "G4KLX"))]);
}

#[tokio::test]
async fn a_rose_route_packetd_lists_is_sent_again_and_changes_nothing() {
    let (packetd, recorder) = packetd(vec![status(neighbor("G4KLX", &[]), true)]).await;
    let listed = route_to("3100760000", "G4KLX");
    recorder.routes_as(Routes { rose: vec![listed.clone()], ..Routes::default() });
    let change = Change::AddRose { route: listed.clone(), via: path(&["RELAY"]) };
    assert_eq!(change.make(&packetd.control).await, Ok(()));
    assert_eq!(recorder.neighbors_added(), []);
    assert_eq!(recorder.routes_added(), [route_added(listed.clone())]);
    assert_eq!(packetd.control.routes().await.unwrap().rose, [listed]);
}

#[tokio::test]
async fn clearing_the_rose_routes_and_adding_one_leaves_the_far_ends_options_alone() {
    let (packetd, recorder) = packetd(vec![status(neighbor("G4KLX", &[]), true)]).await;
    let node = Node {
        ax25: id("KZ2X-7"),
        address: Address::parse_str("3100123456").unwrap(),
        coverage: Vec::new(),
        far_ends: FarEnds::from([(
            Address::parse_str("3100760000").unwrap().prefix(6),
            BTreeSet::from([Workaround::NoInterrupts]),
        )]),
    };
    let identity = Identity { netrom: None, rose: Some(node), arngll: None, ports: Vec::new() };
    recorder.identity_as(identity.clone());
    let listed = [route_to("3100760000", "G4KLX"), route_to("2080000000", "G4KLX")];
    recorder.routes_as(Routes { rose: listed.to_vec(), ..Routes::default() });
    assert_eq!(Change::ClearRose.make(&packetd.control).await, Ok(()));
    let added = Change::AddRose { route: listed[0].clone(), via: Path::DIRECT };
    assert_eq!(added.make(&packetd.control).await, Ok(()));
    assert_eq!(recorder.routes_removed(), listed.clone().map(route_removed));
    assert_eq!(recorder.routes_added(), [route_added(listed[0].clone())]);
    assert_eq!(recorder.neighbors_added(), []);
    assert_eq!(recorder.neighbors_removed(), []);
    assert_eq!(packetd.control.configuration().await.unwrap().identity, identity);
}

#[tokio::test]
async fn a_rose_route_removed_is_asked_of_packetd_and_one_it_lacks_is_einval() {
    let (packetd, recorder) = packetd(Vec::new()).await;
    let routes = Routes { rose: vec![route_to("3100760000", "G4KLX")], ..Routes::default() };
    recorder.routes_as(routes);
    let present = Change::RemoveRose(route_to("3100760000", "G4KLX"));
    assert_eq!(present.make(&packetd.control).await, Ok(()));
    let absent = Change::RemoveRose(route_to("3100760000", "G4KLX"));
    assert_eq!(absent.make(&packetd.control).await, Err(Errno::INVAL));
    let asked = route_removed(route_to("3100760000", "G4KLX"));
    assert_eq!(recorder.routes_removed(), [asked.clone(), asked]);
}

#[tokio::test]
async fn clearing_the_rose_routes_removes_each_route_packetd_lists() {
    let (packetd, recorder) = packetd(Vec::new()).await;
    let listed = vec![route_to("3100760000", "G4KLX"), route_to("2080000000", "N0CALL")];
    recorder.routes_as(Routes { rose: listed.to_vec(), ..Routes::default() });
    assert_eq!(Change::ClearRose.make(&packetd.control).await, Ok(()));
    let expected: Vec<_> = listed.into_iter().map(route_removed).collect();
    assert_eq!(recorder.routes_removed(), expected);
    assert_eq!(packetd.control.routes().await.unwrap().rose, []);
}

#[tokio::test]
async fn clearing_the_rose_routes_goes_on_past_one_that_is_already_gone() {
    let (packetd, recorder) = packetd(Vec::new()).await;
    let listed = vec![
        route_to("3100760000", "G4KLX"),
        route_to("3100769999", "G4KLX"),
        route_to("2080000000", "N0CALL"),
    ];
    recorder.routes_as(Routes { rose: listed.clone(), ..Routes::default() });
    assert_eq!(Change::ClearRose.make(&packetd.control).await, Ok(()));
    let expected: Vec<_> = listed.into_iter().map(route_removed).collect();
    assert_eq!(recorder.routes_removed(), expected);
    assert_eq!(packetd.control.routes().await.unwrap().rose, []);
}

#[tokio::test]
async fn a_change_while_packetd_is_out_of_reach_is_enetdown() {
    let directory = tempfile::tempdir().unwrap();
    let nowhere = SocketPath::new(directory.path().join("control.sock")).unwrap();
    let control = Control::over(urf::dial::dial_lazy(&nowhere.into()));
    let reply = change(Some(&control), Change::ClearRose).await;
    assert_eq!(reply, Reply::Failed { errno: libc::ENETDOWN });
}

#[tokio::test]
async fn a_change_without_a_control_socket_is_eperm() {
    let route = route_to("3100760000", "G4KLX");
    let quality = Quality::new(192).unwrap();
    let changes = [
        Change::AddAx25 { port: vhf(), address: id("N0CALL"), via: Path::DIRECT },
        Change::RemoveAx25 { port: vhf(), address: id("N0CALL") },
        Change::AddNetrom { port: vhf(), address: id("N0CALL"), via: Path::DIRECT, quality },
        Change::RemoveNetrom { port: vhf(), address: id("N0CALL") },
        Change::AddRose { route: route.clone(), via: Path::DIRECT },
        Change::RemoveRose(route),
        Change::ClearRose,
    ];
    for asked in changes {
        let what = format!("{asked:?}");
        assert_eq!(change(None, asked).await, Reply::Failed { errno: libc::EPERM }, "{what}");
    }
}
