// SPDX-License-Identifier: ISC

use std::time::Duration;

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use rustix::process::Uid;
use urf::ax25::wire::{CallStatus, Effective, NeighborLink, Version};
use urf::netrom::Alias;
use urf::netrom::routing::{Obsolescence, Quality, Word};
use urf::netrom::wire::NeighborSettings;
use urf::packet::wire::{Bounded, Via};
use urf::rose::Address;
use urf::rose::codec::packet::Lci;
use urf::rose::wire::{NeighborState, Party, Path, Role, Station, SwitchedCall, SwitchedSide};
use urf::station::testing::id;
use urf::station::wire::{Neighbor, NeighborOptions};
use urf_protocol::ax25::Modulus;

use super::*;
use crate::associations::{Policy, Table};
use crate::config::User;
use crate::linux::ax25::{Iamdigi, Info};
use crate::linux::netrom::CircuitState;
use crate::linux::{ax25, netrom, rose};

const SERVED: [(&str, File); 11] = [
    ("/proc/net/dev", File::Dev),
    ("/proc/net/ax25", File::Ax25(Ax25::Sockets)),
    ("/proc/net/ax25_route", File::Ax25(Ax25::Routes)),
    ("/proc/net/ax25_calls", File::Ax25(Ax25::Calls)),
    ("/proc/net/nr", File::Netrom(Netrom::Sockets)),
    ("/proc/net/nr_nodes", File::Netrom(Netrom::Nodes)),
    ("/proc/net/nr_neigh", File::Netrom(Netrom::Neighbors)),
    ("/proc/net/rose", File::Rose(Rose::Sockets)),
    ("/proc/net/rose_nodes", File::Rose(Rose::Nodes)),
    ("/proc/net/rose_neigh", File::Rose(Rose::Neighbors)),
    ("/proc/net/rose_routes", File::Rose(Rose::Routes)),
];

const NODES: &str = "callsign  mnemonic w n qual obs neigh qual obs neigh qual obs neigh\n";
const NEIGHBORS: &str = "addr  callsign  dev  qual lock count failed digipeaters\n";
const ROSE_NODES: &str = "address    mask n neigh neigh neigh\n";
const ROSE_NEIGHBORS: &str = "addr  callsign  dev  count use mode restart  t0  tf digipeaters\n";
const ROSE_SOCKETS: &str = "dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n";

fn port(name: &str) -> port::Name {
    name.parse().unwrap()
}

fn route(station: &str, aliases: &[&str], neighbor: &str, on: &str, quality: u8) -> Destination {
    Destination {
        station: id(station),
        aliases: aliases.iter().map(|alias| Alias::new(alias).unwrap()).collect(),
        neighbor: id(neighbor),
        quality: Quality::new(quality).unwrap(),
        word: Word::Netrom { obsolescence: Obsolescence::count(5).unwrap() },
        port: port(on),
    }
}

fn routes() -> Vec<Destination> {
    vec![
        route("KZ2Y", &["KZYNOD"], "KZ2Y", "vhf", 192),
        Destination {
            word: Word::Netrom { obsolescence: Obsolescence::count(6).unwrap() },
            ..route("G4KLX-15", &[], "KZ2Y", "vhf", 150)
        },
        Destination {
            word: Word::Inp3 { hops: 2, rtt: Duration::from_millis(400) },
            ..route("KZ2Y", &["KZYNOD"], "N0CALL", "hf", 200)
        },
        Destination {
            word: Word::Netrom { obsolescence: Obsolescence::count(4).unwrap() },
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
            max_calls: None,
            options: NeighborOptions::default(),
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
        rose: None,
        opening: None,
    }
}

fn neighbors_heard() -> Vec<NeighborStatus> {
    let mut locked = heard("N0CALL", "hf", &["RELAY"], Some(200));
    locked.neighbor.netrom =
        Some(NeighborSettings { quality: Quality::new(200), inp3: Some(Default::default()) });
    vec![heard("KZ2Y", "vhf", &[], Some(192)), locked, heard("W1AW", "vhf", &[], None)]
}

fn device(port: &port::Name) -> Option<&'static str> {
    (*port == "vhf").then_some("ax0")
}

#[test]
fn the_files_served_are_read_from_their_paths_and_no_other() {
    assert_eq!(File::read(b"/proc/net/dev"), Some(File::Dev));
    assert_eq!(File::read(b"/proc/net/ax25"), Some(File::Ax25(Ax25::Sockets)));
    assert_eq!(File::read(b"/proc/net/ax25_route"), Some(File::Ax25(Ax25::Routes)));
    assert_eq!(File::read(b"/proc/net/ax25_calls"), Some(File::Ax25(Ax25::Calls)));
    assert_eq!(File::read(b"/proc/net/nr"), Some(File::Netrom(Netrom::Sockets)));
    assert_eq!(File::read(b"/proc/net/nr_nodes"), Some(File::Netrom(Netrom::Nodes)));
    assert_eq!(File::read(b"/proc/net/nr_neigh"), Some(File::Netrom(Netrom::Neighbors)));
    assert_eq!(File::read(b"/proc/net/rose"), Some(File::Rose(Rose::Sockets)));
    assert_eq!(File::read(b"/proc/net/rose_nodes"), Some(File::Rose(Rose::Nodes)));
    assert_eq!(File::read(b"/proc/net/rose_neigh"), Some(File::Rose(Rose::Neighbors)));
    assert_eq!(File::read(b"/proc/net/rose_routes"), Some(File::Rose(Rose::Routes)));
    let link_fails_count = Some(File::Sysctl(Sysctl::NetromLinkFailsCount));
    assert_eq!(File::read(b"/proc/sys/net/netrom/link_fails_count"), link_fails_count);
    let obsolescence = Some(File::Sysctl(Sysctl::NetromObsolescenceCountInitialiser));
    let path = b"/proc/sys/net/netrom/obsolescence_count_initialiser";
    assert_eq!(File::read(path), obsolescence);
    for path in [
        &b"/proc/sys/net/netrom/default_path_quality"[..],
        b"/proc/sys/net/link_fails_count",
        b"/proc/net/netrom/link_fails_count",
        b"/proc/sys/net/netrom/link_fails_count/",
        &b"/proc/net/rose_node"[..],
        b"/proc/net/dev2",
        b"/proc/net/ax25_routes",
        b"proc/net/dev",
        b"/etc/passwd",
        b"",
    ] {
        assert_eq!(File::read(path), None, "{path:?}");
    }
}

#[test]
fn each_file_is_named_as_the_kernel_named_it() {
    let files = [
        File::Dev,
        File::Ax25(Ax25::Sockets),
        File::Ax25(Ax25::Routes),
        File::Ax25(Ax25::Calls),
        File::Netrom(Netrom::Sockets),
        File::Netrom(Netrom::Nodes),
        File::Netrom(Netrom::Neighbors),
        File::Rose(Rose::Sockets),
        File::Rose(Rose::Nodes),
        File::Rose(Rose::Neighbors),
        File::Rose(Rose::Routes),
        File::Sysctl(Sysctl::NetromLinkFailsCount),
        File::Sysctl(Sysctl::NetromObsolescenceCountInitialiser),
    ];
    let names = files.map(File::name);
    let expected = [
        "dev",
        "ax25",
        "ax25_route",
        "ax25_calls",
        "nr",
        "nr_nodes",
        "nr_neigh",
        "rose",
        "rose_nodes",
        "rose_neigh",
        "rose_routes",
        "netrom/link_fails_count",
        "netrom/obsolescence_count_initialiser",
    ];
    assert_eq!(names, expected);
}

#[test]
fn nr_nodes_with_no_routes_is_its_header_alone() {
    assert_eq!(NetromRouting::default().nodes(&[]), NODES);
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
    assert_eq!(NetromRouting::default().nodes(&routes()), expected);
}

#[test]
fn nr_nodes_counts_a_locked_routes_obsolescence_as_0() {
    let locked = Destination {
        word: Word::Netrom { obsolescence: Obsolescence::Locked },
        ..route("KZ2Y", &["KZYNOD"], "KZ2Y", "vhf", 192)
    };
    let expected = [NODES, "KZ2Y-0    KZYNOD   1 1  192   0 00001\n"].concat();
    assert_eq!(NetromRouting::default().nodes(&[locked]), expected);
}

fn routes_with_an_inp3_route_and_a_netrom_one_through_kz2y() -> Vec<Destination> {
    vec![
        route("N0CALL", &["NODE1"], "KZ2Y", "vhf", 180),
        Destination {
            word: Word::Inp3 { hops: 2, rtt: Duration::from_millis(400) },
            ..route("N0CALL", &["NODE1"], "KZ2Y", "vhf", 200)
        },
        route("N0CALL", &["NODE1"], "KZ2Y", "hf", 170),
        route("N0CALL", &["NODE1"], "G4KLX", "vhf", 160),
        route("N0CALL", &["NODE1"], "W1AW", "vhf", 150),
    ]
}

#[test]
fn nr_nodes_names_a_neighbor_with_two_routes_to_a_node_once_with_the_better_of_them() {
    let expected =
        [NODES, "N0CALL-0  NODE1    1 3  200   0 00001  170   5 00002  160   5 00003\n"].concat();
    let routes = routes_with_an_inp3_route_and_a_netrom_one_through_kz2y();
    assert_eq!(NetromRouting::default().nodes(&routes), expected);
}

#[test]
fn nr_neigh_counts_a_neighbor_with_two_routes_to_a_node_once() {
    let expected = [NEIGHBORS, "00001 KZ2Y-0    ax0   192    0     1      0\n"].concat();
    let routes = routes_with_an_inp3_route_and_a_netrom_one_through_kz2y();
    let heard = [heard("KZ2Y", "vhf", &[], Some(192))];
    assert_eq!(NetromRouting::default().neighbors(&heard, &routes, device), expected);
}

#[test]
fn nr_neigh_with_no_neighbors_is_its_header_alone() {
    assert_eq!(NetromRouting::default().neighbors(&[], &routes(), device), NEIGHBORS);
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
    assert_eq!(NetromRouting::default().neighbors(&neighbors_heard(), &routes(), device), expected);
}

#[test]
fn a_neighbor_keeps_the_number_it_was_first_given_in_either_file_and_a_new_one_takes_the_next() {
    let mut neighbors = NetromRouting::default();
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

const NETROM_SOCKETS: &str = "user_addr dest_node src_node  dev    my  your  st  vs  vr  va    t1     t2     t4      idle   n2  wnd Snd-Q Rcv-Q inode\n";

fn info(data_link: DataLink) -> Info {
    Info {
        n2: 10,
        t1: 10,
        t2: 3,
        t3: 300,
        idle: 0,
        data_link,
        snd_q: 0,
        sequence: SequenceNumbers::default(),
        paclen: 256,
        window: 2,
        running: ax25::Running::default(),
    }
}

fn listening_on_ax0() -> Ax25Socket<'static> {
    Ax25Socket {
        magic: 0x2a,
        device: Some("ax0"),
        source: id("KZ2X-7"),
        destination: None,
        via: &[],
        repeated: 0,
        iamdigi: Iamdigi::Off,
        info: info(DataLink::Disconnected),
        round_trip: 5,
        inode: Some(4711),
    }
}

#[test]
fn an_ax25_socket_not_connected_is_its_cookie_interface_and_address_with_no_destination() {
    let expected =
        "000000000000002a ax0 KZ2X-7 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(listening_on_ax0().line(), expected);
}

#[test]
fn a_connected_ax25_socket_names_its_destination_and_digipeaters_and_its_circuits_figures_and_timers()
 {
    let via = [id("G4KLX"), id("RELAY-3")];
    let socket = Ax25Socket {
        magic: 0x1f_0000_0001,
        device: Some("ax1"),
        source: id("KZ2X-8"),
        destination: Some(id("N0CALL")),
        via: &via,
        repeated: 0,
        iamdigi: Iamdigi::Off,
        info: Info {
            n2: 4,
            t1: 20,
            t2: 2,
            t3: 180,
            idle: 5,
            data_link: DataLink::Connected,
            snd_q: 512,
            sequence: SequenceNumbers { send: 127, receive: 64, acknowledged: 120 },
            paclen: 128,
            window: 7,
            running: ax25::Running { retries: 1, t1: 13, t2: 2, t3: 170, idle: 4 },
        },
        round_trip: 3,
        inode: Some(4711),
    };
    let expected = "0000001f00000001 ax1 KZ2X-8 N0CALL-0,G4KLX-0,RELAY-3 3 127 64 120 13 20 2 2 170 180 4 5 1 4 3 7 128 512 0 4711\n";
    assert_eq!(socket.line(), expected);
}

#[test]
fn a_socket_with_ax25_iamdigi_is_starred_and_so_is_each_digipeater_that_has_repeated() {
    let via = [id("KZ2X-2"), id("KZ2X-1"), id("G4KLX")];
    let socket = Ax25Socket {
        destination: Some(id("N0CALL")),
        via: &via,
        repeated: 2,
        iamdigi: Iamdigi::On,
        info: Info {
            sequence: SequenceNumbers { send: 5, receive: 3, acknowledged: 2 },
            ..info(DataLink::Connected)
        },
        ..listening_on_ax0()
    };
    let expected = "000000000000002a ax0 KZ2X-7* N0CALL-0,KZ2X-2*,KZ2X-1*,G4KLX-0 3 5 3 2 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(socket.line(), expected);
}

fn link_to_a_neighbor() -> NeighborLink {
    NeighborLink {
        neighbor: id("W1AW"),
        port: port("vhf"),
        local: id("NJ7P-2"),
        via: Via::DIRECT,
        effective: Some(Effective {
            version: Some(Version::V2_0),
            modulus: Some(Modulus::Mod8),
            window: 4,
            n1: 256,
            paclen: 128,
            pid: 0xCF,
            compression: false,
        }),
        round_trip: Some(Duration::from_millis(6_700)),
        sequence: SequenceNumbers { send: 5, receive: 3, acknowledged: 2 },
        call: Some(CallStatus {
            t1_left: Some(Duration::from_millis(4_200)),
            t2_left: Some(Duration::from_secs(1)),
            t3_left: Some(Duration::from_secs(170)),
            idle_left: None,
            tries: 3,
        }),
    }
}

#[test]
fn a_link_to_a_neighbor_that_is_up_is_in_state_3_with_its_timers_and_no_queues_or_inode() {
    let expected =
        "0000000000000000 ax0 NJ7P-2 W1AW-0 3 5 3 2 4 10 1 3 170 300 0 0 2 10 6 4 128 * * *\n";
    assert_eq!(ax25_neighbor_links(&[link_to_a_neighbor()], device), expected);
}

#[test]
fn a_link_to_a_neighbor_not_yet_up_is_in_state_1_with_the_kernels_defaults() {
    let placed = NeighborLink {
        effective: None,
        round_trip: None,
        sequence: SequenceNumbers::default(),
        call: Some(CallStatus {
            t1_left: Some(Duration::from_secs(7)),
            t2_left: None,
            t3_left: None,
            idle_left: None,
            tries: 2,
        }),
        ..link_to_a_neighbor()
    };
    let expected =
        "0000000000000000 ax0 NJ7P-2 W1AW-0 1 0 0 0 7 10 0 3 0 300 0 0 1 10 5 2 256 * * *\n";
    assert_eq!(ax25_neighbor_links(&[placed], device), expected);
}

#[test]
fn a_link_to_a_neighbor_with_no_timers_reported_has_0_for_each_and_for_the_retries() {
    let unreported = NeighborLink { call: None, ..link_to_a_neighbor() };
    let expected =
        "0000000000000000 ax0 NJ7P-2 W1AW-0 3 5 3 2 0 10 0 3 0 300 0 0 0 10 6 4 128 * * *\n";
    assert_eq!(ax25_neighbor_links(&[unreported], device), expected);
}

#[test]
fn a_link_to_a_neighbor_names_the_digipeaters_it_goes_through() {
    let via = Via::new(vec![id("RELAY"), id("G4KLX-15")]).unwrap();
    let through = NeighborLink { via, ..link_to_a_neighbor() };
    let expected = "0000000000000000 ax0 NJ7P-2 W1AW-0,RELAY-0,G4KLX-15 3 5 3 2 4 10 1 3 170 300 0 0 2 10 6 4 128 * * *\n";
    assert_eq!(ax25_neighbor_links(&[through], device), expected);
}

#[test]
fn a_link_to_a_neighbor_on_a_port_that_is_no_interface_has_no_device() {
    let elsewhere = NeighborLink { port: port("uhf"), ..link_to_a_neighbor() };
    let expected =
        "0000000000000000 ??? NJ7P-2 W1AW-0 3 5 3 2 4 10 1 3 170 300 0 0 2 10 6 4 128 * * *\n";
    assert_eq!(ax25_neighbor_links(&[elsewhere], device), expected);
}

#[test]
fn an_ax25_socket_bound_on_every_port_has_no_interface() {
    let socket = Ax25Socket {
        magic: 3,
        device: None,
        source: id("KZ2X-9"),
        info: info(DataLink::AwaitingConnection),
        ..listening_on_ax0()
    };
    let expected =
        "0000000000000003 ??? KZ2X-9 * 1 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(socket.line(), expected);
}

fn bound_to_nr0() -> NetromSocket<'static> {
    NetromSocket {
        user: Some(id("KZ2X-3")),
        destination: None,
        source: id("KZ2X-2"),
        device: Some("nr0"),
        state: CircuitState::Disconnected,
        t1: 120,
        t2: 5,
        t4: 180,
        idle: 0,
        n2: 3,
        window: 4,
        snd_q: 0,
        sequence: SequenceNumbers::default(),
        running: netrom::Running::default(),
        inode: 4711,
    }
}

#[test]
fn nr_with_no_sockets_is_its_header_alone() {
    assert_eq!(netrom_sockets(&[]), NETROM_SOCKETS);
}

#[test]
fn nr_has_its_header_then_a_line_for_each_netrom_socket_with_its_user_destination_node_and_timers()
{
    let connected = NetromSocket {
        user: Some(id("G4KLX")),
        destination: Some(id("N0CALL")),
        state: CircuitState::Connected,
        t1: 30,
        t2: 3,
        t4: 60,
        idle: 10,
        n2: 5,
        window: 7,
        snd_q: 1024,
        sequence: SequenceNumbers { send: 200, receive: 17, acknowledged: 198 },
        running: netrom::Running { retries: 2, t1: 28, t2: 1, t4: 45, idle: 9 },
        ..bound_to_nr0()
    };
    let connecting = NetromSocket {
        user: Some(id("KZ2X-2")),
        destination: Some(id("KZ2Y")),
        source: id("KZ2X-9"),
        device: None,
        state: CircuitState::AwaitingConnection,
        ..bound_to_nr0()
    };
    let lines = [bound_to_nr0().line(), connected.line(), connecting.line()];
    let expected = [
        NETROM_SOCKETS,
        "KZ2X-3    *         KZ2X-2    nr0  00/00 00/00  0   0   0   0   0/120  0/05   0/180   0/000  0/03   4     0     0 4711\n",
        "G4KLX-0   N0CALL-0  KZ2X-2    nr0  00/00 00/00  3 200  17 198  28/030  1/03  45/060   9/010  2/05   7  1024     0 4711\n",
        "KZ2X-2    KZ2Y-0    KZ2X-9    ???  00/00 00/00  1   0   0   0   0/120  0/05   0/180   0/000  0/03   4     0     0 4711\n",
    ]
    .concat();
    assert_eq!(netrom_sockets(&lines), expected);
}

fn rose_station(digits: &str, call: &str) -> Station {
    Station { address: digits.parse::<Address>().unwrap(), ax25: id(call) }
}

fn rose0() -> rose::Sockaddr {
    rose::Sockaddr::new(rose_station("3100123456", "KZ2X-1").into(), [])
}

fn far() -> rose::Sockaddr {
    let via = Path::new(vec![id("N0CALL")]).unwrap();
    rose::Sockaddr::new(rose_station("3100765432", "G4KLX").into(), via.iter().copied())
}

fn listening_on_rose0(source: &rose::Sockaddr) -> RoseSocket<'_> {
    RoseSocket {
        destination: None,
        source,
        device: Some("rose0"),
        lci: 0,
        neighbor: 0,
        state: rose::CircuitState::Ready,
        timer_left: Duration::ZERO,
        idle_left: Duration::ZERO,
        t1: 200,
        t2: 180,
        t3: 180,
        holdback: 5,
        idle: 0,
        snd_q: 0,
        sequence: SequenceNumbers::default(),
        inode: 4711,
    }
}

#[test]
fn rose_with_no_sockets_is_its_header_alone() {
    assert_eq!(rose_sockets(&[]), ROSE_SOCKETS);
}

#[test]
fn a_listening_rose_socket_has_its_address_callsign_and_interface_and_no_destination_in_state_0() {
    let source = rose0();
    let expected = "*          *         3100123456 KZ2X-1    rose0 000 00000  0  0  0  0   0 200 180 180   5   0/000     0     0 4711\n";
    assert_eq!(listening_on_rose0(&source).line(), expected);
}

#[test]
fn a_rose_socket_placing_a_call_has_the_address_and_callsign_called_and_its_options_in_state_1() {
    let (source, destination) = (rose0(), far());
    let connecting = RoseSocket {
        destination: Some(&destination),
        state: rose::CircuitState::AwaitingCallAccepted,
        t1: 30,
        t2: 60,
        t3: 90,
        holdback: 9,
        idle: 10,
        ..listening_on_rose0(&source)
    };
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 000 00000  1  0  0  0   0  30  60  90   9   0/010     0     0 4711\n";
    assert_eq!(connecting.line(), expected);
}

#[test]
fn a_connected_rose_socket_has_its_circuits_lci_in_three_hexadecimal_digits_its_neighbors_number_and_what_waits_unsent()
 {
    let (source, destination) = (rose0(), far());
    let connected = RoseSocket {
        destination: Some(&destination),
        lci: 0x2a,
        neighbor: 3,
        state: rose::CircuitState::DataTransfer,
        snd_q: 120,
        sequence: SequenceNumbers { send: 5, receive: 3, acknowledged: 2 },
        ..listening_on_rose0(&source)
    };
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 02A 00003  3  5  3  2   0 200 180 180   5   0/000   120     0 4711\n";
    assert_eq!(connected.line(), expected);
}

#[test]
fn a_rose_sockets_timer_is_in_whole_seconds_left_and_its_idle_time_in_whole_minutes_left() {
    let (source, destination) = (rose0(), far());
    let resetting = RoseSocket {
        destination: Some(&destination),
        lci: 1,
        neighbor: 1,
        state: rose::CircuitState::AwaitingResetConfirmation,
        timer_left: Duration::from_millis(179_999),
        idle_left: Duration::from_secs(1_259),
        idle: 30,
        ..listening_on_rose0(&source)
    };
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 001 00001  4  0  0  0 179 200 180 180   5  20/030     0     0 4711\n";
    assert_eq!(resetting.line(), expected);
}

#[test]
fn rose_has_its_header_then_a_line_for_each_rose_socket_and_an_unknown_interface_is_question_marks()
{
    let source = rose0();
    let elsewhere = RoseSocket { device: None, ..listening_on_rose0(&source) };
    let lines = [listening_on_rose0(&source).line(), elsewhere.line()];
    let expected = [
        ROSE_SOCKETS,
        "*          *         3100123456 KZ2X-1    rose0 000 00000  0  0  0  0   0 200 180 180   5   0/000     0     0 4711\n",
        "*          *         3100123456 KZ2X-1    ???   000 00000  0  0  0  0   0 200 180 180   5   0/000     0     0 4711\n",
    ]
    .concat();
    assert_eq!(rose_sockets(&lines), expected);
}

#[test]
fn an_x121_address_of_ten_zeros_is_a_star_in_either_address_column_of_rose() {
    let source = rose::Sockaddr::new(rose_station("0000000000", "KZ2X-1").into(), []);
    let destination = rose::Sockaddr::new(rose_station("0000000000", "G4KLX").into(), []);
    let connecting = RoseSocket {
        destination: Some(&destination),
        state: rose::CircuitState::AwaitingCallAccepted,
        ..listening_on_rose0(&source)
    };
    let expected = "*          G4KLX-0   *          KZ2X-1    rose0 000 00000  1  0  0  0   0 200 180 180   5   0/000     0     0 4711\n";
    assert_eq!(connecting.line(), expected);
}

fn rose_route(prefix: &str, digits: u32, neighbor: &str, on: &str) -> urf::rose::wire::Route {
    urf::rose::wire::Route {
        prefix: prefix.parse::<Address>().unwrap(),
        digits: Bounded::new(digits).unwrap(),
        neighbor: id(neighbor),
        port: port(on),
    }
}

fn rose_routes() -> Vec<urf::rose::wire::Route> {
    vec![
        rose_route("3100765432", 10, "KZ2Y", "vhf"),
        rose_route("3100000000", 4, "N0CALL", "hf"),
        rose_route("3100765432", 10, "W1AW", "vhf"),
        rose_route("3100700000", 5, "KZ2Y", "vhf"),
        rose_route("3100765432", 10, "VK2DOT", "vhf"),
        rose_route("3100799999", 5, "W1AW", "vhf"),
        rose_route("3100765432", 10, "G4KLX", "vhf"),
    ]
}

#[test]
fn rose_nodes_with_no_routes_is_its_header_alone() {
    assert_eq!(RoseRouting::default().nodes(&[]), ROSE_NODES);
}

#[test]
fn rose_nodes_has_a_line_for_each_prefix_longest_first_with_at_most_three_neighbors_numbered_as_the_routes_name_them()
 {
    let expected = [
        ROSE_NODES,
        "3100765432 0010 3 00001 00003 00004\n",
        "3100700000 0005 2 00001 00003\n",
        "3100000000 0004 1 00002\n",
    ]
    .concat();
    assert_eq!(RoseRouting::default().nodes(&rose_routes()), expected);
}

#[test]
fn rose_nodes_writes_a_prefix_of_ten_zeros_as_a_star() {
    let routes = [rose_route("0000000000", 0, "KZ2Y", "vhf")];
    let expected = [ROSE_NODES, "*          0000 1 00001\n"].concat();
    assert_eq!(RoseRouting::default().nodes(&routes), expected);
}

#[test]
fn rose_neigh_with_no_routes_is_its_header_alone() {
    assert_eq!(RoseRouting::default().neighbors(&neighbors_heard(), &[], device), ROSE_NEIGHBORS);
}

#[test]
fn rose_neigh_has_a_line_for_each_neighbor_a_route_names_with_its_device_count_of_nodes_and_digipeaters()
 {
    let expected = [
        ROSE_NEIGHBORS,
        "00001 KZ2Y-0    ax0      2   0  DTE      no   0   0\n",
        "00002 N0CALL-0  ???      1   0  DTE      no   0   0 RELAY-0\n",
        "00003 W1AW-0    ax0      2   0  DTE      no   0   0\n",
        "00004 VK2DOT-0  ax0      1   0  DTE      no   0   0\n",
        "00005 G4KLX-0   ax0      0   0  DTE      no   0   0\n",
    ]
    .concat();
    let neighbors = RoseRouting::default().neighbors(&neighbors_heard(), &rose_routes(), device);
    assert_eq!(neighbors, expected);
}

#[test]
fn rose_neigh_has_each_neighbors_calls_role_restart_and_the_whole_seconds_left_of_its_timers() {
    let restarted = NeighborState {
        restarted: true,
        role: Role::Dce,
        restart_again_in: None,
        out_of_order_for: None,
        calls: 3,
    };
    let asked = NeighborState {
        restarted: false,
        role: Role::Dte,
        restart_again_in: Some(Duration::from_millis(179_900)),
        out_of_order_for: Some(Duration::from_millis(59_100)),
        calls: 12,
    };
    let mut neighbors = neighbors_heard();
    neighbors[0].rose = Some(restarted);
    neighbors[1].rose = Some(asked);
    let routes =
        [rose_route("3100765432", 10, "KZ2Y", "vhf"), rose_route("3100000000", 4, "N0CALL", "hf")];
    let expected = [
        ROSE_NEIGHBORS,
        "00001 KZ2Y-0    ax0      1   3  DCE     yes   0   0\n",
        "00002 N0CALL-0  ???      1  12  DTE      no 179  59 RELAY-0\n",
    ]
    .concat();
    assert_eq!(RoseRouting::default().neighbors(&neighbors, &routes, device), expected);
}

#[test]
fn a_rose_neighbor_keeps_its_number_as_routes_come_and_go_and_a_new_one_takes_the_next() {
    let mut neighbors = RoseRouting::default();
    let _ = neighbors.nodes(&rose_routes());
    let later = vec![
        rose_route("3100765432", 10, "W1AW", "vhf"),
        rose_route("2080000000", 4, "N0CALL", "vhf"),
    ];
    let expected = [
        ROSE_NEIGHBORS,
        "00003 W1AW-0    ax0      1   0  DTE      no   0   0\n",
        "00006 N0CALL-0  ax0      1   0  DTE      no   0   0\n",
    ]
    .concat();
    assert_eq!(neighbors.neighbors(&neighbors_heard(), &later, device), expected);
    let numbers = neighbors.numbers(&[]);
    assert_eq!(numbers.of(&port("vhf"), id("W1AW")), Some(3));
    assert_eq!(numbers.of(&port("hf"), id("N0CALL")), Some(2));
    assert_eq!(numbers.of(&port("vhf"), id("N0CALL")), Some(6));
    assert_eq!(numbers.of(&port("hf"), id("W1AW")), None);
}

fn switched_side(neighbor: &str, lci: u16, address: &str, callsign: Option<&str>) -> SwitchedSide {
    SwitchedSide {
        neighbor: id(neighbor),
        port: port("vhf"),
        lci: Lci::try_from(lci).unwrap(),
        station: Party {
            address: address.parse::<urf::rose::Address>().unwrap(),
            ax25: callsign.map(id),
        },
    }
}

#[test]
fn rose_routes_has_a_line_for_each_switched_call_the_newest_first_with_each_sides_neighbor() {
    let call = |calling, called| SwitchedCall {
        calling,
        called,
        since: jiff::Timestamp::constant(1_766_400_000, 0),
    };
    let calls = [
        call(
            Some(switched_side("KZ2Y", 7, "2080123456", Some("N7LEM"))),
            Some(switched_side("W1AW", 4095, "3100765432", Some("G4KLX-15"))),
        ),
        call(Some(switched_side("K5ABC", 26, "2080123456", None)), None),
        call(None, Some(switched_side("W1AW", 1, "0000000000", Some("VK2DOT")))),
    ];
    let expected = concat!(
        "lci  address     callsign   neigh  <-> lci  address     callsign   neigh\n",
        "000  *           *          00000      001  *           VK2DOT-0   00003\n",
        "01A  2080123456  *          00000      000  *           *          00000\n",
        "007  2080123456  N7LEM-0    00001      FFF  3100765432  G4KLX-15   00003\n",
    );
    assert_eq!(RoseRouting::default().switched(&rose_routes(), &calls), expected);
    let header = "lci  address     callsign   neigh  <-> lci  address     callsign   neigh\n";
    assert_eq!(RoseRouting::default().switched(&rose_routes(), &[]), header);
}

#[test]
fn the_numbers_a_rose_socket_reads_are_those_of_every_neighbor_the_routes_name() {
    let numbers = RoseRouting::default().numbers(&rose_routes());
    assert_eq!(numbers.of(&port("vhf"), id("KZ2Y")), Some(1));
    assert_eq!(numbers.of(&port("hf"), id("N0CALL")), Some(2));
    assert_eq!(numbers.of(&port("vhf"), id("G4KLX")), Some(5));
    assert_eq!(numbers.of(&port("vhf"), id("N0CALL")), None);
}

#[test]
fn ax25_route_with_no_neighbors_is_its_header_alone() {
    assert_eq!(ax25_routes(&[], device), "callsign  dev  mode digipeaters\n");
}

#[test]
fn ax25_route_has_a_line_for_each_neighbor_with_its_interface_no_ip_mode_and_its_digipeaters() {
    let expected = concat!(
        "callsign  dev  mode digipeaters\n",
        "KZ2Y-0    ax0     *\n",
        "N0CALL-0  ???     * RELAY-0\n",
        "W1AW-0    ax0     *\n",
        "VK2DOT-0  ???     * RELAY-0 G4KLX-15\n",
    );
    let mut listed = neighbors_heard();
    listed.push(heard("VK2DOT", "hf", &["RELAY", "G4KLX-15"], None));
    assert_eq!(ax25_routes(&listed, device), expected);
}

#[test]
fn ax25_calls_is_the_policy_then_each_association_in_the_tables_order() {
    let users = vec![
        User { uid: Uid::from_raw(4000), id: id("KZ2X") },
        User { uid: Uid::from_raw(17), id: id("KZ2X-3") },
        User { uid: Uid::from_raw(1_234_567), id: id("G4KLX-15") },
    ];
    let expected =
        concat!("Policy: 0\n", "  4000 KZ2X-0\n", "    17 KZ2X-3\n", "1234567 G4KLX-15\n");
    assert_eq!(ax25_calls(&Table { users, policy: Policy::Allow }), expected);
}

#[test]
fn ax25_calls_writes_a_uid_of_2_to_the_31_or_more_as_a_negative_number() {
    let users = vec![
        User { uid: Uid::from_raw(4_294_967_294), id: id("KZ2X") },
        User { uid: Uid::from_raw(2_147_483_648), id: id("KZ2X-3") },
        User { uid: Uid::from_raw(2_147_483_647), id: id("G4KLX") },
    ];
    let expected =
        concat!("Policy: 0\n", "    -2 KZ2X-0\n", "-2147483648 KZ2X-3\n", "2147483647 G4KLX-0\n");
    assert_eq!(ax25_calls(&Table { users, policy: Policy::Allow }), expected);
}

#[test]
fn ax25_calls_with_no_associations_is_the_policy_alone() {
    assert_eq!(ax25_calls(&Table { users: Vec::new(), policy: Policy::Allow }), "Policy: 0\n");
    assert_eq!(ax25_calls(&Table { users: Vec::new(), policy: Policy::Block }), "Policy: 1\n");
}

fn any_path() -> impl Strategy<Value = Vec<u8>> {
    let under_proc_net = vec(any::<u8>(), 0..16).prop_map(|name| [NET, &name].concat());
    let near_a_name = (select(&SERVED[..]), vec(any::<u8>(), 0..3))
        .prop_map(|((path, _), tail)| [path.as_bytes(), &tail].concat());
    prop_oneof![vec(any::<u8>(), 0..32), under_proc_net, near_a_name]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn every_file_served_reads_back_from_the_path_its_name_makes(
        (path, file) in select(&SERVED[..]),
    ) {
        let named = [NET, file.name().as_bytes()].concat();
        prop_assert_eq!(&named, path.as_bytes());
        prop_assert_eq!(File::read(&named), Some(file));
    }

    #[test]
    fn any_path_is_one_of_the_files_served_or_none(path in any_path()) {
        let served = SERVED.iter().find(|(known, _)| known.as_bytes() == path.as_slice());
        prop_assert_eq!(File::read(&path), served.map(|&(_, file)| file));
    }
}
