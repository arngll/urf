// SPDX-License-Identifier: ISC

use std::ptr;

use proptest::prelude::*;

use super::{Entry, ax25, callsign_of, entries, netrom, rose};
use crate::field::{octets, text};
use crate::ports::Table;
use crate::ports::netrom::Netrom;

const HEADING: &str = "a heading\n";

fn only<E: Entry>(lines: &str) -> E {
    let read = entries::<E>(lines.as_bytes());
    let [entry] = read[..] else { panic!("{} entries", read.len()) };
    entry
}

#[test]
fn a_line_that_lacks_a_field_or_has_a_word_for_a_number_is_left_out() {
    let lines = "a heading\n\
                 00001 KZ2Y-0 ax0 200 0\n\
                 one KZ2Y-0 ax0 200 0 2 0\n\
                 \n\
                 00003 KZ2Y-0 ax0 200 0 2 0\n";
    assert_eq!(only::<netrom::NetromNeighbor>(lines).addr, 3);
    assert!(entries::<netrom::NetromNeighbor>(b"").is_empty());
    assert!(entries::<netrom::NetromNeighbor>(HEADING.as_bytes()).is_empty());
}

#[test]
fn a_number_with_leading_zeros_is_decimal() {
    let node: rose::RoseNode = only(&format!("{HEADING}3100765432 0010 1 00010\n"));
    assert_eq!((node.mask, node.neigh1), (10, 10));
}

#[test]
fn a_number_a_field_has_no_room_for_is_the_nearest_it_has() {
    let line = "00001 KZ2Y-0 ax0 1 -1 DTE yes 70000 3";
    let neighbor: rose::RoseNeighbor = only(&format!("{HEADING}{line}\n"));
    assert_eq!((neighbor.r#use, neighbor.t0), (0, 65535));
}

#[test]
fn a_circuit_without_a_socket_has_no_queues_and_no_inode() {
    let line = "00ff ax0 KZ2X-1 KZ2Y-0 3 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 * * *";
    let link: ax25::Link = only(line);
    assert_eq!(link.magic, 0xff);
    assert_eq!((link.sndq, link.rcvq, link.inode), (0, 0, 0));
}

#[test]
fn a_digipeater_that_has_repeated_keeps_its_star_and_a_source_that_digipeats_does_not() {
    let line =
        "1 ax0 KZ2XYZ-15* KZ2Y-0,RELAY-15*,WIDE 3 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 7";
    let link: ax25::Link = only(line);
    assert_eq!(link.src_addr, text(b"KZ2XYZ-15"));
    assert_eq!(link.dest_addr, text(b"KZ2Y-0"));
    assert_eq!(link.ndigi, 2);
    assert_eq!(link.digi_addr[0], text(b"RELAY-15*"));
    assert_eq!(link.digi_addr[1], text(b"WIDE"));
}

#[test]
fn a_circuit_is_found_by_its_ends_and_its_device() {
    let line = "1 ax0 KZ2X-1 KZ2Y-0,RELAY-0 3 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 7";
    let link: ax25::Link = only(line);
    assert!(link.is_between(b"KZ2X-1", b"KZ2Y-0", b"ax0"));
    assert!(link.is_between(b"kz2x-1", b"kz2y-0", b"ax0"));
    assert!(!link.is_between(b"KZ2X-1", b"KZ2Y-0", b"AX0"));
    assert!(!link.is_between(b"KZ2X-1", b"KZ2Y-1", b"ax0"));
    assert!(!link.is_between(b"KZ2X", b"KZ2Y-0", b"ax0"));
}

#[test]
fn a_node_is_found_by_its_callsign_or_its_alias() {
    let node: netrom::NetromNode = only(&format!("{HEADING}KZ2Y-0 KZYNOD 1 1 200 6 00001\n"));
    assert!(node.is_named(b"KZ2Y-0"));
    assert!(node.is_named(b"kzynod"));
    assert!(!node.is_named(b"KZ2Y"));
}

#[test]
fn a_port_of_the_stations_is_a_node_of_the_best_quality_with_no_neighbor() {
    let lines = b"netrom KZ2X KZNODE 236 NET/ROM\nother KZ2X-2 OTHER 236 NET/ROM";
    let (table, _) = Table::<Netrom>::read(lines, &[]);
    let nodes: Vec<_> = table.ports().iter().map(netrom::NetromNode::of_port).collect();
    let node = |call, alias| netrom::NetromNode {
        call: text(call),
        alias: text(alias),
        w: 1,
        n: 0,
        qual1: 255,
        qual2: 0,
        qual3: 0,
        obs1: 6,
        obs2: 0,
        obs3: 0,
        addr1: 0,
        addr2: 0,
        addr3: 0,
        next: ptr::null_mut(),
    };
    assert_eq!(nodes, [node(b"KZ2X-0", b"KZNODE"), node(b"KZ2X-2", b"OTHER")]);
}

#[test]
fn a_users_callsign_is_on_the_line_with_the_users_number() {
    let calls = b"Policy: 1000\n  1000 KZ2X-7\n    17 KZ2X-0\n  1000 KZ2X-8\n";
    assert_eq!(callsign_of(calls, 1000), Some(&b"KZ2X-7"[..]));
    assert_eq!(callsign_of(calls, 17), Some(&b"KZ2X-0"[..]));
    assert_eq!(callsign_of(calls, 1), None);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_netrom_neighbor_line_reads_back_as_written(
        addr in 0..=99_999i32,
        call in "[A-Z0-9]{1,6}-[0-9]",
        dev in "[a-z0-9]{1,13}",
        qual in 0..=255i32,
        lock in 0..=1i32,
        cnt in 0..=999i32,
    ) {
        let line = format!("{addr:05} {call:<9} {dev:<4}  {qual:>3}    {lock}   {cnt:>3}      0\n");
        let neighbor: netrom::NetromNeighbor = only(&format!("{HEADING}{line}"));
        prop_assert_eq!(neighbor.addr, addr);
        prop_assert_eq!(octets(&neighbor.call), call.into_bytes());
        prop_assert_eq!(octets(&neighbor.dev), dev.into_bytes());
        prop_assert_eq!((neighbor.qual, neighbor.lock, neighbor.cnt), (qual, lock, cnt));
    }

    #[test]
    fn any_text_is_a_list_of_every_kind_of_entry(lines in prop_oneof![
        proptest::collection::vec(any::<u8>(), 0..256),
        "([-0-9A-Fa-f/*,]{1,12}[ \n]){0,120}".prop_map(String::into_bytes),
    ]) {
        let count = lines.split(|&octet| octet == b'\n').count();
        prop_assert!(entries::<ax25::Link>(&lines).len() <= count);
        prop_assert!(entries::<ax25::Route>(&lines).len() <= count);
        prop_assert!(entries::<netrom::NetromSocket>(&lines).len() <= count);
        prop_assert!(entries::<netrom::NetromNeighbor>(&lines).len() <= count);
        prop_assert!(entries::<netrom::NetromNode>(&lines).len() <= count);
        prop_assert!(entries::<rose::RoseSocket>(&lines).len() <= count);
        prop_assert!(entries::<rose::RoseNeighbor>(&lines).len() <= count);
        prop_assert!(entries::<rose::RoseNode>(&lines).len() <= count);
        prop_assert!(entries::<rose::Switched>(&lines).len() <= count);
        callsign_of(&lines, 7);
    }
}
