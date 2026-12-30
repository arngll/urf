// SPDX-License-Identifier: ISC

use std::time::Duration;

use rax25_testkit::program::Linking;
use urf::ax25::wire::Path as Digipeaters;
use urf::packet::calls::Figures;
use urf::port;
use urf::station::testing::id;
use urf::station::wire::{Neighbor, NeighborOptions, NeighborStatus};

use crate::lsockemud::programs::SOURCES;
use crate::lsockemud::programs::calls::{Station, established};

const INTERFACES: &str = r#"interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
interface "rose0" { rose { address "3100123456"; }; }
user 4000 "KZ2X"
user 17 "KZ2X-3"
"#;

const ROUTES: &str = "  | callsign  dev  mode digipeaters\n\
                      \x20 | KZ2Y-0    ax0     *\n\
                      \x20 | N0CALL-0  ???     * RELAY-0\n";

const CALLS: &str = "  | Policy: 1\n\
                     \x20 |   4001 KZ2X-1\n\
                     \x20 |     17 KZ2X-3\n";

const NETROM_HEADER: &str = "  | user_addr dest_node src_node  dev    my  your  st  vs  vr  va    t1     t2     t4      idle   n2  wnd Snd-Q Rcv-Q inode\n";

const ROSE_HEADER: &str = "  | dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n";

fn neighbor(address: &str, port: &str, via: &[&str]) -> NeighborStatus {
    NeighborStatus {
        neighbor: Neighbor {
            port: port.parse::<port::Name>().unwrap(),
            address: id(address),
            via: Digipeaters::new(via.iter().map(|hop| id(hop)).collect()).unwrap(),
            mode: None,
            netrom: None,
            max_calls: None,
            options: NeighborOptions::default(),
        },
        configured: true,
        heard_in: None,
        last_heard: None,
        frames_sent: 0,
        frames_received: 0,
        bytes_sent: 0,
        bytes_received: 0,
        conditions: None,
        quality: None,
        rose: None,
        opening: None,
    }
}

fn station() -> Station {
    let station = Station::serving(INTERFACES, "ax0");
    station.recorder.circuits_as(Some(established()));
    let figures =
        Figures { round_trip: Some(Duration::from_secs(2)), unsent: 300, ..Figures::default() };
    station.recorder.figures_as(Some(figures));
    station
        .recorder
        .neighbors_as(vec![neighbor("KZ2Y", "vhf", &[]), neighbor("N0CALL", "hf", &["RELAY"])]);
    station
}

fn both_ways(path: &str, text: &str) -> String {
    format!(
        "fopen({path}): stream EDOM\n\
         {text}\
         open({path}): descriptor EDOM\n\
         \x20 close-on-exec: 0\n\
         {text}"
    )
}

fn after<'a>(output: &'a str, label: &str) -> Vec<&'a str> {
    output.lines().filter_map(|line| line.strip_prefix(label)).collect()
}

fn files(linking: Linking) {
    let station = station();
    let output = SOURCES.build("proc.c", linking).start(station.lsockemud.path(), &[]).output();
    let [listener, caller] = after(&output, "  cookie: ")[..] else {
        panic!("two cookies printed: {output}")
    };
    let [listener_inode, caller_inode, netrom_inode, rose_inode] = after(&output, "  inode: ")[..]
    else {
        panic!("four inodes printed: {output}")
    };
    let sockets = format!(
        "  | {caller} ax0 KZ2X-8 N0CALL-0,G4KLX-0 3 0 0 0 0 10 0 3 0 300 0 0 0 10 2 4 256 300 0 {caller_inode}\n\
         \x20 | {listener} ax0 KZ2X-7 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 {listener_inode}\n"
    );
    let netrom = format!(
        "{NETROM_HEADER}  | KZ2X-2    *         KZ2X-2    nr0  00/00 00/00  0   0   0   0   0/120  0/05   0/180   0/000  0/03   4     0     0 {netrom_inode}\n"
    );
    let rose = format!(
        "{ROSE_HEADER}  | *          *         3100123456 KZ2X-9    rose0 000 00000  0  0  0  0   0 200 180 180   5   0/000     0     0 {rose_inode}\n"
    );
    let expected = format!(
        "socket(AF_AX25, SOCK_SEQPACKET, 0): descriptor EDOM\n\
         \x20 cookie: {listener}\n\
         \x20 inode: {listener_inode}\n\
         bind: 0 EDOM\n\
         listen: 0 EDOM\n\
         socket(AF_AX25, SOCK_SEQPACKET, 0): descriptor EDOM\n\
         \x20 cookie: {caller}\n\
         \x20 inode: {caller_inode}\n\
         bind: 0 EDOM\n\
         connect: 0 EDOM\n\
         socket(AF_NETROM, SOCK_SEQPACKET, 0): descriptor EDOM\n\
         \x20 inode: {netrom_inode}\n\
         bind: 0 EDOM\n\
         socket(AF_ROSE, SOCK_SEQPACKET, 0): descriptor EDOM\n\
         \x20 inode: {rose_inode}\n\
         bind: 0 EDOM\n\
         ioctl(SIOCAX25GETUID, KZ2X-0): 4000 EDOM\n\
         ioctl(SIOCAX25GETUID, KZ2X-3): 17 EDOM\n\
         ioctl(SIOCAX25GETUID, KZ2X-1): -1 ENOENT\n\
         ioctl(SIOCAX25ADDUID, KZ2X-1): 0 EDOM\n\
         ioctl(SIOCAX25DELUID, KZ2X-0): 0 EDOM\n\
         ioctl(SIOCAX25NOUID, 1): 0 EDOM\n\
         {}{}{}{}{}\
         fopen(/proc/net/unix): stream EDOM\n\
         \x20 | Num       RefCount Protocol Flags    Type St Inode Path\n",
        both_ways("/proc/net/ax25", &sockets),
        both_ways("/proc/net/ax25_route", ROUTES),
        both_ways("/proc/net/ax25_calls", CALLS),
        both_ways("/proc/net/nr", &netrom),
        both_ways("/proc/net/rose", &rose),
    );
    assert_eq!(output, expected);
}

#[test]
fn a_program_reads_the_ax25_netrom_and_rose_files_and_changes_the_associations_through_lsockemud() {
    files(Linking::Linked);
}

#[test]
fn a_program_preloaded_reads_the_ax25_netrom_and_rose_files_through_lsockemud() {
    files(Linking::Preloaded);
}

#[test]
fn a_program_linked_statically_reads_the_ax25_netrom_and_rose_files_through_lsockemud() {
    files(Linking::Static);
}
