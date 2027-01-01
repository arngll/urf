// SPDX-License-Identifier: ISC

use std::time::Duration;

use tokio::runtime::Runtime;
use urf::packet::calls::{Ax25, Netrom, Rose, SequenceNumbers};
use urf::packet::wire::Settings;
use urf::packet::{Arrival, Step};
use urf::rose::codec::packet::{Lci, Packet, PacketBody};
use urf::rose::wire::{
    CallState, CallStatus, Dial, Digipeaters, Name, NeighborState, Progress, Role, SwitchedCall,
    SwitchedSide,
};

use crate::packetd::errata::{
    BEYOND_OFF_THE_AIR, Call, GuestAndPeer, OFF_THE_AIR, PEER, PacketdAndPeer, User, call_request,
    packet, restart_request, vhf_route,
};
use crate::packetd::netrom;
use crate::packetd::peer::Peer;
use crate::packetd::rose::{
    ADDRESS, GUEST_ADDRESS, GuestsNeighbor, LINUX_OPTIONS, NEIGHBOR, rose_call, routed,
};
use crate::packetd::station::{CALL, GuestAndPacketd, PORT, axudp};
use interop::guest::Guest;
use interop::packetd::{
    Taken, ax25_dial, bins, client_at, connected, log_dir, netrom_dial, node_answering,
    rose_listen, station, until, x121,
};

const SOON: Duration = Duration::from_secs(30);

fn columns_when(guest: &Guest, file: &str, wanted: impl Fn(&[String]) -> bool) -> Vec<String> {
    until(
        SOON,
        |text| format!("{file} never had the line:\n{text}"),
        || {
            let text = guest.run(&format!("cat {file}"));
            let mut lines =
                text.lines().map(|line| line.split_whitespace().map(str::to_owned).collect());
            lines.find(|line: &Vec<String>| wanted(line)).ok_or(text)
        },
    )
}

fn columns(guest: &Guest, file: &str, holds: &str) -> Vec<String> {
    columns_when(guest, file, |line| line.iter().any(|column| column == holds))
}

async fn neighbor_state(client_socket: &str, neighbor: &str) -> NeighborState {
    let neighbors = client_at(client_socket).await.neighbors().await.unwrap();
    let status = neighbors.into_iter().find(|status| status.neighbor.address == station(neighbor));
    status.and_then(|status| status.rose).expect("a ROSE neighbor")
}

fn seconds(column: &str) -> u64 {
    column.parse().unwrap()
}

#[test]
fn the_guest_and_packetd_each_give_the_other_as_restarted_one_dce_and_one_dte_and_no_timer() {
    let linux = routed(&LINUX_OPTIONS);
    let guests = GuestsNeighbor::find(&linux.guest, "K1URF-0");
    let restarted = GuestsNeighbor {
        calls: 0,
        role: Role::Dce,
        restarted: true,
        t0: Duration::ZERO,
        tf: Duration::ZERO,
        digipeaters: vec![],
        ..guests.clone()
    };
    assert_eq!(guests, restarted);

    let packetds = linux.runtime.block_on(neighbor_state(&linux.client_socket, NEIGHBOR));
    let restarted = NeighborState {
        restarted: true,
        role: Role::Dte,
        restart_again_in: None,
        out_of_order_for: None,
        calls: 0,
    };
    assert_eq!(packetds, restarted, "{}", linux.log());
}

#[test]
fn a_neighbor_that_leaves_a_restart_unconfirmed_is_not_restarted_and_is_asked_again_within_180_seconds()
 {
    let guest = Guest::reset();
    guest.run(&format!("sudo rsparms -nodes add {ADDRESS} ax0 {CALL}"));
    let dir = log_dir();
    let (_ipmodemd, modem) = axudp(&bins(), &dir);
    let runtime = Runtime::new().unwrap();
    let mut peer = runtime.block_on(Peer::attach(&modem, PORT, CALL, NEIGHBOR));
    let _caller = guest.spawn(
        "caller",
        "sock",
        &["rose", "call", GUEST_ADDRESS, "VM1LNX-6", ADDRESS, "K1URF-9"],
    );
    let asked = runtime.block_on(async {
        peer.linked().await;
        peer.heard().await
    });
    assert_eq!(asked, restart_request());
    let guests = GuestsNeighbor::find(&guest, "K1URF-0");
    assert_eq!((guests.role, guests.restarted, guests.tf), (Role::Dte, false, Duration::ZERO));
    assert!((150..=180).contains(&guests.t0.as_secs()), "{guests:?}");

    let packetd = PacketdAndPeer::linked(|station| {
        station.port("vhf", "2m").rose(ADDRESS, &vhf_route(GUEST_ADDRESS, PEER))
    });
    let packetds = packetd.runtime.block_on(neighbor_state(&packetd.client_socket, PEER));
    let asked_again = packetds.restart_again_in.expect("a restart unconfirmed");
    assert!((150..=180).contains(&asked_again.as_secs()), "{packetds:?}");
    let unconfirmed = NeighborState {
        restarted: false,
        role: Role::Dte,
        restart_again_in: Some(asked_again),
        out_of_order_for: None,
        calls: 0,
    };
    assert_eq!(packetds, unconfirmed);
}

#[test]
fn a_neighbor_whose_link_failed_is_passed_over_for_no_more_than_120_seconds() {
    let guest = Guest::reset();
    guest.run(&format!("sudo rsparms -nodes add {BEYOND_OFF_THE_AIR} ax0 {OFF_THE_AIR}"));
    guest.run("sudo sysctl net.ax25.ax0.t1_timeout=1000 net.ax25.ax0.maximum_retry_count=1");
    let caller = guest.spawn(
        "caller",
        "sock",
        &["rose", "call", GUEST_ADDRESS, "VM1LNX-6", BEYOND_OFF_THE_AIR, "N0DEAD-5"],
    );
    assert_eq!(caller.exited(SOON), "connect: ENETUNREACH\n");
    let guests = GuestsNeighbor::find(&guest, "N0DEAD-0");
    assert_eq!((guests.restarted, guests.t0), (false, Duration::ZERO));
    assert!((60..=120).contains(&guests.tf.as_secs()), "{guests:?}");

    let mut packetd = PacketdAndPeer::restarted_as(|station| {
        let routes = [vhf_route(GUEST_ADDRESS, PEER), vhf_route(BEYOND_OFF_THE_AIR, OFF_THE_AIR)];
        station
            .port_with("vhf", "2m", "n2 1")
            .block(&format!("peers {{\n    \"{OFF_THE_AIR}\" \"v20\"\n}}\n"))
            .rose(ADDRESS, &routes.join("\n"))
    });
    let PacketdAndPeer { runtime, peer, client_socket, .. } = &mut packetd;
    let packetds = runtime.block_on(async {
        let calling = User { call: "N0PEER-5", address: GUEST_ADDRESS };
        let called = User { call: "N0DEAD-5", address: BEYOND_OFF_THE_AIR };
        peer.send(&call_request(Call { lci: 1, calling, called })).await;
        peer.heard().await;
        neighbor_state(client_socket, OFF_THE_AIR).await
    });
    let passed_over = packetds.out_of_order_for.expect("passed over");
    assert!((60..=120).contains(&passed_over.as_secs()), "{packetds:?}");
    assert_eq!((packetds.restarted, packetds.restart_again_in), (false, None));
}

fn guests_numbers(columns: &[String]) -> SequenceNumbers {
    let [send, receive, acknowledged] = [8, 9, 10].map(|column| columns[column].parse().unwrap());
    SequenceNumbers { send, receive, acknowledged }
}

async fn quiet(call: &Taken<Rose>, numbers: SequenceNumbers) -> (u32, CallStatus) {
    let settled = async {
        loop {
            let status = call.circuit.status().await.unwrap();
            let under = status.call.expect("an X.25 call");
            if status.figures.sequence == numbers && under.timer_left.is_none() {
                return (status.established.lci, under);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(SOON, settled).await.expect("every packet acknowledged")
}

#[test]
fn both_ends_of_a_call_give_its_channel_its_state_and_sequence_numbers_that_mirror_each_other() {
    let linux = routed(&LINUX_OPTIONS);
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "write", "one", "write", "two", "drain"],
    );
    listener.wait_for("listening\n");
    let (_call, lci, under) = linux.within("packetd's call", async {
        let mut call = rose_call(&linux.client_socket, "K1URF-5", "VM1LNX-5").await;
        assert_eq!(call.hear().await.as_deref(), Some(&b"one"[..]));
        assert_eq!(call.hear().await.as_deref(), Some(&b"two"[..]));
        call.say("three").await;
        let numbers = SequenceNumbers { send: 1, receive: 2, acknowledged: 1 };
        let (lci, under) = quiet(&call, numbers).await;
        (call, lci, under)
    });
    let quiet = CallStatus { state: CallState::DataTransfer, timer_left: None, idle_left: None };
    assert_eq!((lci, under), (50, quiet));

    let neighbor = GuestsNeighbor::find(&linux.guest, "K1URF-0");
    let guests = columns(&linux.guest, "/proc/net/rose", "K1URF-5");
    assert_eq!(guests[..5], [ADDRESS, "K1URF-5", GUEST_ADDRESS, "VM1LNX-5", "rose0"]);
    assert_eq!(guests[5..8], ["032", &neighbor.number, "3"]);
    assert_eq!(guests_numbers(&guests), SequenceNumbers { send: 2, receive: 1, acknowledged: 2 });
    assert_eq!(guests[11], "0");
    assert_eq!(neighbor.calls, 1);
    let packetds = linux.runtime.block_on(neighbor_state(&linux.client_socket, NEIGHBOR));
    assert_eq!(packetds.calls, 1);
}

#[test]
fn a_call_packetd_places_is_reported_on_the_channel_the_guest_holds_it_ringing_on() {
    let linux = routed(&LINUX_OPTIONS);
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "defer", GUEST_ADDRESS, "VM1LNX-5", "drain"],
    );
    listener.wait_for("listening\n");
    let (dialing, requested) = linux.within("packetd's call request", async {
        let client = client_at(&linux.client_socket).await;
        let from = client.rose_station(station("K1URF-5")).await.unwrap();
        let dial = Dial {
            destination: x121(GUEST_ADDRESS),
            called: Some(station("VM1LNX-5")),
            via: Digipeaters::DIRECT,
            options: Settings::default(),
            user_data: Default::default(),
        };
        let mut dialing = client.dial::<Rose>(Name::new(from), dial).await.unwrap();
        loop {
            if let Some(Step::Progress(Progress::Requested(requested))) = dialing.next().await {
                return (dialing, requested);
            }
        }
    });
    assert_eq!(requested.through.neighbor, station(NEIGHBOR));
    assert_eq!(requested.lci, Lci::try_from(50).unwrap());

    let neighbor = GuestsNeighbor::find(&linux.guest, "K1URF-0");
    let guests = columns(&linux.guest, "/proc/net/rose", "K1URF-5");
    assert_eq!(guests[5..8], ["032", &neighbor.number, "5"]);
    drop(dialing);
}

#[test]
fn a_call_the_guest_places_rings_at_packetd_on_the_channel_its_rose_line_gives() {
    let linux = routed(&LINUX_OPTIONS);
    let mut endpoint = linux.runtime.block_on(async {
        let client = client_at(&linux.client_socket).await;
        client.bind::<Rose>(rose_listen("K1URF-9", ADDRESS)).await.unwrap()
    });
    let _caller = linux.guest.spawn(
        "caller",
        "sock",
        &["rose", "call", GUEST_ADDRESS, "VM1LNX-6", ADDRESS, "K1URF-9"],
    );
    let rung = linux.within("the guest's call", async {
        loop {
            if let Arrival::Ring(rung) = endpoint.next().await.expect("a call") {
                return rung;
            }
        }
    });
    assert_eq!(rung.caller().lci, Lci::try_from(1).unwrap());
    assert_eq!(rung.caller().through.neighbor, station(NEIGHBOR));

    let neighbor = GuestsNeighbor::find(&linux.guest, "K1URF-0");
    let guests = columns(&linux.guest, "/proc/net/rose", "K1URF-9");
    assert_eq!(guests[5..8], ["001", &neighbor.number, "1"]);
    assert!((170..=200).contains(&seconds(&guests[11])), "{guests:?}");
}

#[derive(Debug, PartialEq, Eq)]
struct Side {
    lci: u16,
    address: String,
    callsign: String,
    neighbor: String,
}

impl Side {
    fn new(lci: u16, address: &str, callsign: &str, neighbor: &str) -> Self {
        let [address, callsign, neighbor] = [address, callsign, neighbor].map(str::to_owned);
        Self { lci, address, callsign, neighbor }
    }

    fn of_the_guest(columns: &[String], neighbors: &[GuestsNeighbor]) -> Self {
        let [lci, address, callsign, number] = columns else { panic!("four columns: {columns:?}") };
        let numbered = neighbors.iter().find(|neighbor| neighbor.number == *number);
        let neighbor = numbered.expect("a neighbor of that number");
        Self::new(u16::from_str_radix(lci, 16).unwrap(), address, callsign, &neighbor.callsign)
    }

    fn of_packetd(side: &SwitchedSide) -> Self {
        let callsign = side.station.ax25.expect("a callsign").to_string();
        let neighbor = format!("{}-0", side.neighbor);
        Self::new(side.lci.value(), &side.station.address.to_string(), &callsign, &neighbor)
    }
}

async fn restarted_by(peer: &mut Peer) {
    peer.link().await;
    peer.send(&restart_request()).await;
    peer.heard().await;
}

async fn switched_to(caller: &mut Peer, called: &mut Peer, request: &[u8]) -> u16 {
    caller.send(request).await;
    let heard = called.heard().await;
    let request = Packet::parse(&heard).expect("a CALL REQUEST");
    assert!(matches!(request.body, PacketBody::CallRequest { .. }), "{request:?}");
    called.send(&packet(request.lci.value(), PacketBody::CallAccepted)).await;
    caller.heard().await;
    request.lci.value()
}

#[test]
fn a_call_the_guest_switches_and_one_packetd_switches_have_the_channel_station_and_neighbor_of_each_side()
 {
    let mut linux = GuestAndPeer::restarted();
    linux.guest.run(&format!("sudo rsparms -nodes add {BEYOND_OFF_THE_AIR} ax0 {OFF_THE_AIR}"));
    let GuestAndPeer { runtime, peer, modem, .. } = &mut linux;
    let called = User { call: "N0DEAD-5", address: BEYOND_OFF_THE_AIR };
    let (_beyond, lci) = runtime.block_on(async {
        let mut beyond = Peer::attach(modem, PORT, OFF_THE_AIR, NEIGHBOR).await;
        restarted_by(&mut beyond).await;
        let calling = User { call: "K1URF-5", address: ADDRESS };
        let request = call_request(Call { lci: 1, calling, called });
        let lci = switched_to(peer, &mut beyond, &request).await;
        (beyond, lci)
    });
    assert_eq!(lci, 1);
    let neighbors = GuestsNeighbor::all(&linux.guest);
    let route = columns(&linux.guest, "/proc/net/rose_routes", "K1URF-5");
    let sides = [&route[..4], &route[4..]].map(|side| Side::of_the_guest(side, &neighbors));
    let expected = [
        Side::new(1, ADDRESS, "K1URF-5", "K1URF-0"),
        Side::new(1, BEYOND_OFF_THE_AIR, "N0DEAD-5", "N0DEAD-0"),
    ];
    assert_eq!(sides, expected);
    for neighbor in ["K1URF-0", "N0DEAD-0"] {
        assert_eq!(GuestsNeighbor::find(&linux.guest, neighbor).calls, 1, "{neighbor}");
    }

    let mut packetd = PacketdAndPeer::restarted_as(|station| {
        let routes = [vhf_route(GUEST_ADDRESS, PEER), vhf_route(BEYOND_OFF_THE_AIR, OFF_THE_AIR)];
        station
            .port("vhf", "2m")
            .neighbor("vhf", OFF_THE_AIR, 50, &[])
            .rose(ADDRESS, &routes.join("\n"))
    });
    let PacketdAndPeer { runtime, peer, client_socket, ether, .. } = &mut packetd;
    let (_beyond, lci, switched, counts) = runtime.block_on(async {
        let mut beyond = Peer::attach(&ether.at, "2m", OFF_THE_AIR, CALL).await;
        beyond.linked().await;
        beyond.heard().await;
        beyond.send(&packet(0, PacketBody::RestartConfirmation)).await;
        let calling = User { call: "N0PEER-5", address: GUEST_ADDRESS };
        let request = call_request(Call { lci: 1, calling, called });
        let lci = switched_to(peer, &mut beyond, &request).await;
        let switched = client_at(client_socket).await.objects().await.unwrap().switched;
        let counts = [
            neighbor_state(client_socket, PEER).await.calls,
            neighbor_state(client_socket, OFF_THE_AIR).await.calls,
        ];
        (beyond, lci, switched, counts)
    });
    assert_eq!(lci, 50);
    let [SwitchedCall { calling: Some(calling), called: Some(called), .. }] = &switched[..] else {
        panic!("one call with both its sides: {switched:?}")
    };
    let expected = [
        Side::new(1, GUEST_ADDRESS, "N0PEER-5", "N0PEER-0"),
        Side::new(50, BEYOND_OFF_THE_AIR, "N0DEAD-5", "N0DEAD-0"),
    ];
    assert_eq!([calling, called].map(Side::of_packetd), expected);
    assert_eq!(counts, [1, 1]);
}

const AX25: &str = "/proc/net/ax25";
const NR: &str = "/proc/net/nr";

#[test]
fn a_listening_ax25_socket_has_no_far_end_and_one_it_accepted_has_the_calls_sequence_numbers() {
    let linux = GuestAndPacketd::start(Guest::reset(), |station| station);
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["ax25", "listen", "VM1LNX-5", "VM1LNX-1", "write", "one", "write", "two", "drain"],
    );
    listener.wait_for("listening\n");
    let listening = columns(&linux.guest, AX25, "VM1LNX-5");
    assert_eq!(
        listening[1..23].join(" "),
        "ax0 VM1LNX-5 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0"
    );

    let _call = linux.within("packetd's call", async {
        let dial = ax25_dial("VM1LNX-5", CALL, PORT);
        let mut call = connected::<Ax25>(&linux.client_socket, dial).await;
        assert_eq!(call.hear().await.as_deref(), Some(&b"one"[..]));
        assert_eq!(call.hear().await.as_deref(), Some(&b"two"[..]));
        call.say("three").await;
        call
    });
    let accepted = columns_when(&linux.guest, AX25, |line| {
        line[2..4] == ["VM1LNX-5", "K1URF-0"] && line[5..8] == ["2", "1", "2"]
    });
    assert_eq!(accepted[4], "3");
    assert!((1..=300).contains(&seconds(&accepted[12])), "{accepted:?}");
    assert_eq!(accepted[13..18].join(" "), "300 0 0 0 10");
    assert_eq!(accepted[19..23].join(" "), "32 256 0 0");
}

#[test]
fn a_closed_ax25_socket_is_in_state_2_with_the_inode_0_while_its_disc_is_unanswered() {
    let guest = Guest::reset();
    let dir = log_dir();
    let (_ipmodemd, modem) = axudp(&bins(), &dir);
    let listener =
        guest.spawn("listener", "sock", &["ax25", "listen", "VM1LNX-5", "VM1LNX-1", "drain"]);
    listener.wait_for("listening\n");
    let runtime = Runtime::new().unwrap();
    let _silent = runtime.block_on(async {
        let mut peer = Peer::attach(&modem, PORT, CALL, "VM1LNX-5").await;
        peer.link().await;
        peer
    });
    listener.wait_for("accepted from K1URF\n");
    assert_eq!(columns(&guest, AX25, "VM1LNX-5")[2..5], ["VM1LNX-5", "K1URF-0", "3"]);
    listener.stop();
    let closed = columns(&guest, AX25, "VM1LNX-5");
    assert_eq!(closed[2..8], ["VM1LNX-5", "K1URF-0", "2", "0", "0", "0"]);
    assert_eq!(closed[21..], ["0", "0", "0"]);
}

#[test]
fn a_listening_netrom_socket_has_no_user_or_far_node_and_one_it_accepted_has_both() {
    let linux = netrom::routed();
    let _node = linux.runtime.block_on(node_answering(&linux.client_socket, CALL));
    netrom::heard_in_nodes(&linux);
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["netrom", "listen", netrom::NODE, "write", "one", "write", "two", "drain"],
    );
    listener.wait_for("listening\n");
    let listening = columns(&linux.guest, NR, netrom::NODE);
    assert_eq!(
        listening[..17].join(" "),
        "* * VM1LNX-2 nr0 00/00 00/00 0 0 0 0 0/120 0/05 0/180 0/000 0/03 4 0"
    );

    let _call = linux.within("packetd's call", async {
        let dial = netrom_dial(netrom::NODE, "K1URF-5");
        let mut call = connected::<Netrom>(&linux.client_socket, dial).await;
        assert_eq!(call.hear().await.as_deref(), Some(&b"one"[..]));
        assert_eq!(call.hear().await.as_deref(), Some(&b"two"[..]));
        call.say("three").await;
        call
    });
    let accepted = columns_when(&linux.guest, NR, |line| {
        line[0] == "K1URF-5" && line[7..10] == ["2", "1", "2"]
    });
    assert_eq!(accepted[1..4], ["K1URF-0", netrom::NODE, "nr0"]);
    assert_eq!(accepted[6], "3");
    assert_eq!(accepted[12..17].join(" "), "0/180 0/000 0/03 4 0");
}

#[test]
fn a_node_with_two_routes_names_the_better_first_by_the_numbers_nr_neigh_gives_its_neighbors() {
    let guest = Guest::reset();
    guest.run(
        "sudo nrparms -nodes N0DE-1 + TWOWAY 100 4 ax0 N0NE-3 N0DIG-1 N0DIG-2 && \
         sudo nrparms -nodes N0DE-1 + TWOWAY 200 5 ax0 N0NE-2",
    );
    let worse = columns(&guest, "/proc/net/nr_neigh", "N0NE-3");
    let better = columns(&guest, "/proc/net/nr_neigh", "N0NE-2");
    assert_eq!(worse[1..3], ["N0NE-3", "ax0"]);
    assert_eq!(worse[4..], ["0", "1", "0", "N0DIG-1", "N0DIG-2"]);
    assert_eq!(better[1..3], ["N0NE-2", "ax0"]);
    assert_eq!(better[4..], ["0", "1", "0"]);
    let node = columns(&guest, "/proc/net/nr_nodes", "N0DE-1");
    assert_eq!(node, ["N0DE-1", "TWOWAY", "1", "2", "200", "5", &better[0], "100", "4", &worse[0]]);
}
