// SPDX-License-Identifier: ISC

use std::time::Duration;

use urf::types::netrom::Alias;
use urf::types::netrom::routing::{Quality, Word};
use urf::types::station::testing::id;
use urf::wire::Via;
use urf::wire::netrom::NeighborSettings;
use urf::wire::station::Neighbor;

use super::*;

const NODES: &str = "callsign  mnemonic w n qual obs neigh qual obs neigh qual obs neigh\n";
const NEIGHBORS: &str = "addr  callsign  dev  qual lock count failed digipeaters\n";

fn port(name: &str) -> port::Name {
    port::Name::parse(name).unwrap()
}

fn route(station: &str, aliases: &[&str], neighbor: &str, on: &str, quality: u8) -> Destination {
    Destination {
        station: id(station),
        aliases: aliases.iter().map(|alias| Alias::new(alias).unwrap()).collect(),
        neighbor: id(neighbor),
        quality: Quality::new(quality).unwrap(),
        word: Word::Netrom { obsolescence: 5 },
        port: port(on),
    }
}

fn routes() -> Vec<Destination> {
    vec![
        route("KZ2Y", &["KZYNOD"], "KZ2Y", "vhf", 192),
        Destination {
            word: Word::Netrom { obsolescence: 6 },
            ..route("G4KLX-15", &[], "KZ2Y", "vhf", 150)
        },
        Destination {
            word: Word::Inp3 { hops: 2, rtt: Duration::from_millis(400) },
            ..route("KZ2Y", &["KZYNOD"], "N0CALL", "hf", 200)
        },
        Destination {
            word: Word::Netrom { obsolescence: 4 },
            ..route("KZ2Y", &["KZYNOD"], "W1AW", "vhf", 100)
        },
        route("KZ2Y", &["KZYNOD"], "VK2DOT", "vhf", 50),
    ]
}

fn heard(address: &str, on: &str, via: &[&str], quality: Option<u8>) -> NeighborStatus {
    NeighborStatus {
        neighbor: Neighbor {
            port: port(on),
            address: id(address),
            via: Via::new(via.iter().map(|hop| id(hop)).collect()).unwrap(),
            mode: None,
            netrom: None,
        },
        configured: false,
        heard_in: None,
        last_heard: None,
        frames_sent: 0,
        frames_received: 0,
        bytes_sent: 0,
        bytes_received: 0,
        conditions: None,
        quality,
    }
}

fn neighbors_heard() -> Vec<NeighborStatus> {
    let mut locked = heard("N0CALL", "hf", &["RELAY"], Some(200));
    locked.neighbor.netrom = Some(NeighborSettings { quality: Quality::new(200), inp3: true });
    vec![heard("KZ2Y", "vhf", &[], Some(192)), locked, heard("W1AW", "vhf", &[], None)]
}

fn device(port: &port::Name) -> Option<&'static str> {
    (*port == "vhf").then_some("ax0")
}

#[test]
fn the_three_files_are_read_from_their_paths_and_no_other() {
    assert_eq!(File::read(b"/proc/net/dev"), Some(File::Dev));
    assert_eq!(File::read(b"/proc/net/nr_nodes"), Some(File::NetromNodes));
    assert_eq!(File::read(b"/proc/net/nr_neigh"), Some(File::NetromNeighbors));
    for path in
        [&b"/proc/net/rose_nodes"[..], b"/proc/net/dev2", b"proc/net/dev", b"/etc/passwd", b""]
    {
        assert_eq!(File::read(path), None, "{path:?}");
    }
}

#[test]
fn nr_nodes_with_no_routes_is_its_header_alone() {
    assert_eq!(Neighbors::default().nodes(&[]), NODES);
}

#[test]
fn nr_nodes_has_a_line_for_each_node_with_its_three_best_routes_and_numbers_each_neighbor_as_first_seen()
 {
    let expected = [
        NODES,
        "KZ2Y-0    KZYNOD   1 3  200   0 00001  192   5 00002  100   4 00003\n",
        "G4KLX-15  *        1 1  150   6 00002\n",
    ]
    .concat();
    assert_eq!(Neighbors::default().nodes(&routes()), expected);
}

#[test]
fn nr_neigh_with_no_neighbors_is_its_header_alone() {
    assert_eq!(Neighbors::default().neighbors(&[], &routes(), device), NEIGHBORS);
}

#[test]
fn nr_neigh_has_a_line_for_each_netrom_neighbor_with_its_device_quality_lock_routes_and_digipeaters()
 {
    let expected = [
        NEIGHBORS,
        "00001 KZ2Y-0    ax0   192    0     2      0\n",
        "00002 N0CALL-0  ???   200    1     1      0 RELAY-0\n",
    ]
    .concat();
    assert_eq!(Neighbors::default().neighbors(&neighbors_heard(), &routes(), device), expected);
}

#[test]
fn a_neighbor_keeps_the_number_it_was_first_given_in_either_file_and_a_new_one_takes_the_next() {
    let mut neighbors = Neighbors::default();
    let nodes = neighbors.nodes(&routes());
    let expected = [
        NEIGHBORS,
        "00002 KZ2Y-0    ax0   192    0     2      0\n",
        "00001 N0CALL-0  ???   200    1     1      0 RELAY-0\n",
        "00004 VK2DOT-0  ax0    10    0     0      0\n",
    ]
    .concat();
    let mut listed = neighbors_heard();
    listed.push(heard("VK2DOT", "vhf", &[], Some(10)));
    assert_eq!(neighbors.neighbors(&listed, &routes(), device), expected);
    assert_eq!(neighbors.nodes(&routes()), nodes);
}
