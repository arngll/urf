// SPDX-License-Identifier: ISC

use std::time::Duration;

use urf::packet::Arrival;
use urf::packet::calls::{Netrom, Rose};
use urf::packet::wire::Settings;
use urf::rose::wire::{Dial, Digipeaters, Name, Path, Role};

use crate::packetd::frames::{
    Sent, between, rose, rose_digipeaters, rose_octets, sent, unnumbered,
};
use crate::packetd::netrom::{NODE, heard_in_nodes};
use crate::packetd::station::{CALL, GuestAndPacketd, PORT};
use interop::guest::Guest;
use interop::packetd::{
    Netrom as NetromBlock, Taken, client_at, connected, listening, netrom_dial, node_answering,
    placed, rose_listen, station, until, x121,
};

pub const ADDRESS: &str = "2080175502";
pub const GUEST_ADDRESS: &str = "2080175501";
pub const NEIGHBOR: &str = "VM1LNX-1";
const ROSE_NODE: &str = "K1URF-4";
pub const LINUX_OPTIONS: [&str; 6] = [
    "long_info_fields",
    "segment_unnegotiated",
    "long_data_packets",
    "message_per_packet",
    "nointerrupts",
    "confirms_collisions",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestsNeighbor {
    pub number: String,
    pub callsign: String,
    pub calls: i32,
    pub role: Role,
    pub restarted: bool,
    pub t0: Duration,
    pub tf: Duration,
    pub digipeaters: Vec<String>,
}

impl GuestsNeighbor {
    pub fn all(guest: &Guest) -> Vec<Self> {
        let table = guest.run("cat /proc/net/rose_neigh");
        let mut lines = table.lines();
        let names: Vec<&str> = lines.next().expect("a header").split_whitespace().collect();
        lines.map(|line| Self::parse(&names, line)).collect()
    }

    pub fn find(guest: &Guest, callsign: &str) -> Self {
        until(
            Duration::from_secs(30),
            |neighbors| format!("the guest has no ROSE neighbor {callsign}: {neighbors:?}"),
            || {
                let neighbors = Self::all(guest);
                let found = neighbors.iter().find(|neighbor| neighbor.callsign == callsign);
                found.cloned().ok_or(neighbors)
            },
        )
    }

    fn parse(names: &[&str], line: &str) -> Self {
        let words: Vec<&str> = line.split_whitespace().collect();
        let place = |name: &str| {
            let place = names.iter().position(|&named| named == name);
            place.unwrap_or_else(|| panic!("no column {name} in {names:?}"))
        };
        let column = |name: &str| words[place(name)];
        let timer = |name: &str| Duration::from_secs(column(name).parse().expect("seconds"));
        Self {
            number: column("addr").to_owned(),
            callsign: column("callsign").to_owned(),
            calls: column("use").parse().expect("a count of calls"),
            role: match column("mode") {
                "DCE" => Role::Dce,
                "DTE" => Role::Dte,
                mode => panic!("neither DCE nor DTE: {mode}"),
            },
            restarted: match column("restart") {
                "yes" => true,
                "no" => false,
                restart => panic!("neither yes nor no: {restart}"),
            },
            t0: timer("t0"),
            tf: timer("tf"),
            digipeaters: words[place("digipeaters")..].iter().map(|&at| at.to_owned()).collect(),
        }
    }
}

pub fn routed(options: &[&str]) -> GuestAndPacketd {
    routed_from(Guest::reset(), options)
}

pub fn routed_from(guest: Guest, options: &[&str]) -> GuestAndPacketd {
    routed_with(guest, options, &[])
}

pub fn routed_with(guest: Guest, neighbors: &[&str], prefixes: &[&str]) -> GuestAndPacketd {
    routed_to(CALL, guest, neighbors, prefixes)
}

fn routed_to(ax25: &str, guest: Guest, neighbors: &[&str], prefixes: &[&str]) -> GuestAndPacketd {
    guest.run(&format!("sudo rsparms -nodes add {ADDRESS} ax0 {ax25}"));
    let route = format!("route \"{GUEST_ADDRESS}\" via=\"{NEIGHBOR}\" port=\"{PORT}\"");
    let mut statements = vec![route.as_str()];
    statements.extend(prefixes);
    let linux = GuestAndPacketd::start(guest, |station| {
        station
            .block("rose {\n}\n")
            .neighbor(PORT, NEIGHBOR, 50, neighbors)
            .rose(ADDRESS, &statements.join("\n"))
            .rose_node(ax25)
    });
    let in_proc = if ax25.contains('-') { ax25.to_owned() } else { format!("{ax25}-0") };
    until(
        Duration::from_secs(30),
        |neighbors| {
            format!("packetd never restarted the guest's link: {neighbors:?}\n{}", linux.log())
        },
        || {
            let neighbors = GuestsNeighbor::all(&linux.guest);
            let restarted =
                |neighbor: &GuestsNeighbor| neighbor.callsign == in_proc && neighbor.restarted;
            if neighbors.iter().any(restarted) { Ok(()) } else { Err(neighbors) }
        },
    );
    linux
}

fn until_the_guest_has_no_link_to(guest: &Guest, ax25: &str) {
    until(
        Duration::from_secs(30),
        |links| format!("the guest still has its link to {ax25}:\n{links}"),
        || {
            let links = guest.run("cat /proc/net/ax25");
            let linked = links.lines().any(|line| line.split_whitespace().nth(3) == Some(ax25));
            if linked { Err(links) } else { Ok(()) }
        },
    );
}

pub async fn rose_call(client_socket: &str, user: &str, called: &str) -> Taken<Rose> {
    rose_call_via(client_socket, user, called, Digipeaters::DIRECT).await
}

async fn rose_call_via(
    client_socket: &str,
    user: &str,
    called: &str,
    via: Digipeaters,
) -> Taken<Rose> {
    let client = client_at(client_socket).await;
    let from = client.rose_station(station(user)).await.unwrap();
    let dial = Dial {
        destination: x121(GUEST_ADDRESS),
        called: Some(station(called)),
        via,
        options: Settings::default(),
        user_data: Default::default(),
    };
    placed(client, (Name::new(from), dial)).await
}

#[test]
fn packetd_calls_a_listener_on_the_guests_rose_address_and_each_end_sends_a_line() {
    let mut linux = routed(&LINUX_OPTIONS);
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "write", "hello from Linux\\r", "drain"],
    );
    listener.wait_for("listening\n");

    let heard = linux.within("packetd's call", async {
        let mut call = rose_call(&linux.client_socket, "K1URF-5", "VM1LNX-5").await;
        let heard = call.hear().await;
        call.say("hello from packetd").await;
        call.hang_up().await;
        heard
    });
    assert_eq!(heard.as_deref(), Some(&b"hello from Linux\r"[..]), "{}", linux.log());
    assert_eq!(
        listener.exited(Duration::from_secs(30)),
        "listening\naccepted from K1URF-5 at 2080175502\nwrote 17\nread 19 \"hello from packetd\\r\"\nread: ENOTCONN\nclosed\n"
    );

    let frames = linux.frames();
    assert_eq!(
        unnumbered(&between(&frames, [CALL, NEIGHBOR])),
        [
            "K1URF>VM1LNX-1 XID p",
            "VM1LNX-1>K1URF DM f",
            "K1URF>VM1LNX-1 SABME p",
            "VM1LNX-1>K1URF UA f",
            "K1URF>VM1LNX-1 XID p",
            "K1URF>VM1LNX-1 XID p",
        ],
        "{}",
        linux.log()
    );
    assert_eq!(
        rose(&between(&frames, [CALL, NEIGHBOR])),
        [
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "K1URF>VM1LNX-1 call request 50: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
            "VM1LNX-1>K1URF call accepted 50",
            "VM1LNX-1>K1URF data 50 s0 r0 17 octets",
            "K1URF>VM1LNX-1 data 50 s0 r1 19 octets",
            "VM1LNX-1>K1URF RR 50 r1",
            "K1URF>VM1LNX-1 clear request 50: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF clear confirmation 50",
        ],
        "{}",
        linux.log()
    );
}

#[test]
fn the_guest_calls_a_listener_on_packetds_rose_address_and_each_end_sends_a_line() {
    let mut linux = routed(&LINUX_OPTIONS);
    let listener =
        linux.runtime.block_on(listening(&linux.client_socket, rose_listen("K1URF-9", ADDRESS)));
    let server = linux.runtime.spawn(async move {
        let mut taken = listener.accept().await;
        let heard = taken.hear().await;
        taken.say("hello from packetd").await;
        (heard, taken.read_to_end().await)
    });

    let caller = linux.guest.spawn(
        "caller",
        "sock",
        &[
            "rose",
            "call",
            GUEST_ADDRESS,
            "VM1LNX-6",
            ADDRESS,
            "K1URF-9",
            "write",
            "hello from Linux\\r",
            "read",
        ],
    );
    assert_eq!(
        caller.exited(Duration::from_secs(30)),
        "connected\nwrote 17\nread 19 \"hello from packetd\\r\"\nclosed\n"
    );
    let heard = linux.within("packetd's listener", server).unwrap();
    assert_eq!(heard, (Some(b"hello from Linux\r"[..].into()), vec![]), "{}", linux.log());

    let frames = linux.frames();
    assert_eq!(
        unnumbered(&between(&frames, [CALL, NEIGHBOR])),
        [
            "K1URF>VM1LNX-1 XID p",
            "VM1LNX-1>K1URF DM f",
            "K1URF>VM1LNX-1 SABME p",
            "VM1LNX-1>K1URF UA f",
            "K1URF>VM1LNX-1 XID p",
            "K1URF>VM1LNX-1 XID p",
        ],
        "{}",
        linux.log()
    );
    assert_eq!(
        rose(&between(&frames, [CALL, NEIGHBOR])),
        [
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "VM1LNX-1>K1URF call request 1: VM1LNX-6 at 2080175501 to K1URF-9 at 2080175502",
            "K1URF>VM1LNX-1 call accepted 1",
            "VM1LNX-1>K1URF data 1 s0 r0 17 octets",
            "K1URF>VM1LNX-1 data 1 s0 r1 19 octets",
            "VM1LNX-1>K1URF clear request 1: DTE originated, diagnostic 0",
            "K1URF>VM1LNX-1 clear confirmation 1",
        ],
        "{}",
        linux.log()
    );
}

#[test]
fn the_guest_calls_an_address_nobody_answers_at_packetd_while_a_call_of_packetds_is_up() {
    let mut linux = routed(&LINUX_OPTIONS);
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "read", "write", "trying\\r", "drain"],
    );
    listener.wait_for("listening\n");

    let mut call =
        linux.within("packetd's call", rose_call(&linux.client_socket, "K1URF-5", "VM1LNX-5"));
    linux.within("the line to the guest", call.say("call back"));
    let caller = linux.guest.spawn(
        "caller",
        "sock",
        &["rose", "call", GUEST_ADDRESS, "VM1LNX-6", ADDRESS, "K1URF-8"],
    );
    let heard = linux.within("the guest's line", call.hear());
    assert_eq!(heard.as_deref(), Some(&b"trying\r"[..]), "{}", linux.log());
    assert_eq!(
        caller.exited(Duration::from_secs(30)),
        "connect: ECONNREFUSED\n",
        "{}",
        linux.log()
    );
    linux.within("hanging up", call.hang_up());

    let frames = linux.frames();
    assert_eq!(
        rose(&between(&frames, [CALL, NEIGHBOR])),
        [
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "K1URF>VM1LNX-1 call request 50: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
            "VM1LNX-1>K1URF call accepted 50",
            "K1URF>VM1LNX-1 data 50 s0 r0 10 octets",
            "VM1LNX-1>K1URF data 50 s0 r1 7 octets",
            "VM1LNX-1>K1URF call request 1: VM1LNX-6 at 2080175501 to K1URF-8 at 2080175502",
            "K1URF>VM1LNX-1 clear request 1: network congestion, diagnostic 120",
            "VM1LNX-1>K1URF clear confirmation 1",
            "K1URF>VM1LNX-1 clear request 50: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF clear confirmation 50",
        ],
        "{}",
        linux.log()
    );
}

#[test]
fn the_guest_calls_an_address_nobody_answers_while_netrom_and_rose_calls_of_packetds_are_up() {
    let guest = Guest::reset();
    guest.run(&format!("sudo rsparms -nodes add {ADDRESS} ax0 {CALL}"));
    let route = format!("route \"{GUEST_ADDRESS}\" via=\"{NEIGHBOR}\" port=\"{PORT}\"");
    let mut linux = GuestAndPacketd::start(guest, |station| {
        station
            .block(&NetromBlock::every(1).kdl())
            .netrom_alias("URFNOD")
            .netrom_route(&format!("route \"{NODE}\" port=\"{PORT}\" quality=200"))
            .block("rose {\n}\n")
            .neighbor(PORT, NEIGHBOR, 50, &LINUX_OPTIONS)
            .rose(ADDRESS, &route)
            .rose_node(CALL)
    });
    linux.guest.run("sudo netromd -i </dev/null >/dev/null 2>&1");
    let _node = linux.runtime.block_on(node_answering(&linux.client_socket, CALL));
    heard_in_nodes(&linux);
    let node_listener = linux.guest.spawn(
        "node-listener",
        "sock",
        &["netrom", "listen", NODE, "write", "hello from Linux\\r", "drain"],
    );
    node_listener.wait_for("listening\n");
    let mut over_netrom = linux.within(
        "packetd's NET/ROM call",
        connected::<Netrom>(&linux.client_socket, netrom_dial(NODE, "K1URF-5")),
    );
    let greeting = linux.within("the guest's line over NET/ROM", over_netrom.hear());
    assert_eq!(greeting.as_deref(), Some(&b"hello from Linux\r"[..]), "{}", linux.log());

    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "read", "write", "trying\\r", "drain"],
    );
    listener.wait_for("listening\n");
    let mut call =
        linux.within("packetd's ROSE call", rose_call(&linux.client_socket, "K1URF-5", "VM1LNX-5"));
    linux.within("the line to the guest", call.say("call back"));
    let caller = linux.guest.spawn(
        "caller",
        "sock",
        &["rose", "call", GUEST_ADDRESS, "VM1LNX-6", ADDRESS, "K1URF-8"],
    );
    let heard = linux.within("the guest's line over ROSE", call.hear());
    assert_eq!(heard.as_deref(), Some(&b"trying\r"[..]), "{}", linux.log());
    assert_eq!(
        caller.exited(Duration::from_secs(30)),
        "connect: ECONNREFUSED\n",
        "{}",
        linux.log()
    );
    linux.within("hanging up the ROSE call", call.hang_up());
    linux.within("hanging up the NET/ROM call", over_netrom.hang_up());

    let frames = linux.frames();
    assert_eq!(
        rose(&between(&frames, [CALL, NEIGHBOR])),
        [
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "K1URF>VM1LNX-1 call request 50: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
            "VM1LNX-1>K1URF call accepted 50",
            "K1URF>VM1LNX-1 data 50 s0 r0 10 octets",
            "VM1LNX-1>K1URF data 50 s0 r1 7 octets",
            "VM1LNX-1>K1URF call request 1: VM1LNX-6 at 2080175501 to K1URF-8 at 2080175502",
            "K1URF>VM1LNX-1 clear request 1: network congestion, diagnostic 120",
            "VM1LNX-1>K1URF clear confirmation 1",
            "K1URF>VM1LNX-1 clear request 50: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF clear confirmation 50",
        ],
        "{}",
        linux.log()
    );
}

#[test]
fn packetd_calls_the_guest_on_a_link_from_its_rose_nodes_address_and_not_its_ports() {
    let mut linux = routed_to(ROSE_NODE, Guest::reset(), &LINUX_OPTIONS, &[]);
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "write", "hello from Linux\\r", "drain"],
    );
    listener.wait_for("listening\n");

    let heard = linux.within("packetd's call", async {
        let mut call = rose_call(&linux.client_socket, "K1URF-5", "VM1LNX-5").await;
        let heard = call.hear().await;
        call.hang_up().await;
        heard
    });
    assert_eq!(heard.as_deref(), Some(&b"hello from Linux\r"[..]), "{}", linux.log());
    assert_eq!(
        listener.exited(Duration::from_secs(30)),
        "listening\naccepted from K1URF-5 at 2080175502\nwrote 17\nread: ENOTCONN\nclosed\n"
    );

    let frames = linux.frames();
    assert_eq!(unnumbered(&between(&frames, [CALL, NEIGHBOR])), [""; 0], "{}", linux.log());
    assert_eq!(
        unnumbered(&between(&frames, [ROSE_NODE, NEIGHBOR])),
        [
            "K1URF-4>VM1LNX-1 XID p",
            "VM1LNX-1>K1URF-4 DM f",
            "K1URF-4>VM1LNX-1 SABME p",
            "VM1LNX-1>K1URF-4 UA f",
            "K1URF-4>VM1LNX-1 XID p",
            "K1URF-4>VM1LNX-1 XID p",
        ],
        "{}",
        linux.log()
    );
    assert_eq!(
        rose(&between(&frames, [ROSE_NODE, NEIGHBOR])),
        [
            "K1URF-4>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF-4 restart confirmation",
            "K1URF-4>VM1LNX-1 call request 50: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
            "VM1LNX-1>K1URF-4 call accepted 50",
            "VM1LNX-1>K1URF-4 data 50 s0 r0 17 octets",
            "K1URF-4>VM1LNX-1 clear request 50: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF-4 clear confirmation 50",
        ],
        "{}",
        linux.log()
    );
}

#[test]
fn the_guest_calls_packetd_on_a_link_it_places_to_packetds_rose_nodes_address() {
    let mut linux = routed_to(ROSE_NODE, Guest::reset(), &LINUX_OPTIONS, &[]);
    let listener =
        linux.runtime.block_on(listening(&linux.client_socket, rose_listen("K1URF-9", ADDRESS)));
    let server = linux.runtime.spawn(async move { listener.accept().await.hear().await });
    linux.guest.run(&format!("sudo axctl ax0 {ROSE_NODE} {NEIGHBOR} kill"));
    until_the_guest_has_no_link_to(&linux.guest, ROSE_NODE);
    for change in ["del", "add"] {
        linux.guest.run(&format!("sudo rsparms -nodes {change} {ADDRESS} ax0 {ROSE_NODE}"));
    }

    let caller = linux.guest.spawn(
        "caller",
        "sock",
        &[
            "rose",
            "call",
            GUEST_ADDRESS,
            "VM1LNX-6",
            ADDRESS,
            "K1URF-9",
            "write",
            "hello from Linux\\r",
            "drain",
        ],
    );
    let heard = linux.within("packetd's listener", server).unwrap();
    assert_eq!(heard.as_deref(), Some(&b"hello from Linux\r"[..]), "{}", linux.log());
    assert_eq!(
        caller.exited(Duration::from_secs(30)),
        "connected\nwrote 17\nread: ENOTCONN\nclosed\n"
    );

    let frames = linux.frames();
    assert_eq!(unnumbered(&between(&frames, [CALL, NEIGHBOR])), [""; 0], "{}", linux.log());
    let mut links = unnumbered(&between(&frames, [ROSE_NODE, NEIGHBOR]));
    let ua_found_no_link = links.get(8).is_some_and(|frame| frame == "VM1LNX-1>K1URF-4 DM f");
    if ua_found_no_link {
        links.remove(8);
    }
    assert_eq!(
        links,
        [
            "K1URF-4>VM1LNX-1 XID p",
            "VM1LNX-1>K1URF-4 DM f",
            "K1URF-4>VM1LNX-1 SABME p",
            "VM1LNX-1>K1URF-4 UA f",
            "K1URF-4>VM1LNX-1 XID p",
            "K1URF-4>VM1LNX-1 XID p",
            "VM1LNX-1>K1URF-4 DISC p",
            "K1URF-4>VM1LNX-1 UA f",
            "VM1LNX-1>K1URF-4 SABM p",
            "K1URF-4>VM1LNX-1 UA f",
        ],
        "{}",
        linux.log()
    );
    assert_eq!(
        rose(&between(&frames, [ROSE_NODE, NEIGHBOR])),
        [
            "K1URF-4>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF-4 restart confirmation",
            "VM1LNX-1>K1URF-4 restart request: DTE originated, diagnostic 0",
            "K1URF-4>VM1LNX-1 restart confirmation",
            "VM1LNX-1>K1URF-4 call request 50: VM1LNX-6 at 2080175501 to K1URF-9 at 2080175502",
            "K1URF-4>VM1LNX-1 call accepted 50",
            "VM1LNX-1>K1URF-4 data 50 s0 r0 17 octets",
            "K1URF-4>VM1LNX-1 clear request 50: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF-4 clear confirmation 50",
        ],
        "{}",
        linux.log()
    );
}

#[test]
fn the_guest_is_given_the_calling_sides_digipeaters_in_the_order_packetd_was_given_them() {
    let mut linux = routed(&LINUX_OPTIONS);
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "write", "hello from Linux\\r", "drain"],
    );
    listener.wait_for("listening\n");

    let calling = Path::new(vec![station("KZ2Q-1"), station("KZ2R-2")]).unwrap();
    let via = Digipeaters::DIRECT.with_calling_side(calling).unwrap();
    linux.within("packetd's call", async {
        let mut call = rose_call_via(&linux.client_socket, "K1URF-5", "VM1LNX-5", via).await;
        call.hear().await;
        call.hang_up().await;
    });
    assert_eq!(
        listener.exited(Duration::from_secs(30)),
        "listening\naccepted from K1URF-5 at 2080175502 via KZ2Q-1 via KZ2R-2\nwrote 17\nread: ENOTCONN\nclosed\n"
    );

    let packets = rose_octets(&sent(&linux.frames(), Sent { from: CALL, to: NEIGHBOR }));
    assert_eq!(
        rose_digipeaters(&packets[1]),
        [
            0xef, 14, 0x96, 0xb4, 0x64, 0xa2, 0x40, 0x40, 0xe2, 0x96, 0xb4, 0x64, 0xa4, 0x40, 0x40,
            0xe4
        ],
        "{}",
        linux.log()
    );
}

#[test]
fn packetd_rings_with_the_calling_sides_digipeaters_in_the_reverse_of_the_guests_order() {
    let mut linux = routed(&LINUX_OPTIONS);
    let (client, mut endpoint) = linux.runtime.block_on(async {
        let client = client_at(&linux.client_socket).await;
        let endpoint = client.bind::<Rose>(rose_listen("K1URF-9", ADDRESS)).await.unwrap();
        (client, endpoint)
    });
    let rung = linux.runtime.spawn(async move {
        let _client = client;
        loop {
            if let Arrival::Ring(mut rung) = endpoint.next().await.expect("a call") {
                let via = rung.caller().via.clone();
                let circuit = rung.answer(Settings::default()).await.expect("answered");
                circuit.disconnect(None).await;
                return via;
            }
        }
    });

    let caller = linux.guest.spawn(
        "caller",
        "sock",
        &[
            "rose",
            "call",
            GUEST_ADDRESS,
            "VM1LNX-6",
            "via",
            "KZ2Q-1",
            "via",
            "KZ2R-2",
            ADDRESS,
            "K1URF-9",
            "drain",
        ],
    );
    let via = linux.within("packetd's listener", rung).unwrap();
    assert_eq!(caller.exited(Duration::from_secs(30)), "connected\nread: ENOTCONN\nclosed\n");
    assert_eq!(
        via,
        Path::new(vec![station("KZ2R-2"), station("KZ2Q-1")]).unwrap(),
        "{}",
        linux.log()
    );

    let packets = rose_octets(&sent(&linux.frames(), Sent { from: NEIGHBOR, to: CALL }));
    assert_eq!(
        rose_digipeaters(&packets[1]),
        [
            0xef, 14, 0x96, 0xb4, 0x64, 0xa2, 0x40, 0x40, 0x82, 0x96, 0xb4, 0x64, 0xa4, 0x40, 0x40,
            0x84
        ],
        "{}",
        linux.log()
    );
}
