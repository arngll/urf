// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;
use crate::codec::strategy;
use crate::types::station::testing::id;

fn alias(text: &str) -> Alias {
    Alias::new(text).unwrap()
}

fn entry(dst: &str, best: &str, quality: u8) -> NodesEntry {
    NodesEntry {
        destination: id(dst),
        alias: Alias::BLANK,
        best_neighbor: id(best),
        quality: Quality::new(quality),
    }
}

fn nodes(entries: Vec<NodesEntry>) -> Nodes {
    Nodes { alias: alias("RAZOR"), entries }
}

#[test]
fn a_broadcast_whose_own_alias_is_not_one_is_refused() {
    assert_eq!(Nodes::parse(&[0xFF, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00]), Err(NodesError::Alias));
}

#[test]
fn an_entry_whose_alias_is_not_one_is_skipped() {
    let mut bytes = nodes(vec![entry("K1A", "K2B", 200), entry("K3C", "K2B", 150)]).encode();
    bytes[7 + 7] = 0x80;
    assert_eq!(Nodes::parse(&bytes), Ok(nodes(vec![entry("K3C", "K2B", 150)])));
}

#[test]
fn a_nodes_broadcast_roundtrips_and_parse_strips_the_prefix() {
    let broadcast = nodes(vec![
        NodesEntry {
            destination: id("VK3XX"),
            alias: alias("MELB"),
            best_neighbor: id("VK3XX-1"),
            quality: Quality::new(200),
        },
        NodesEntry {
            destination: id("W1AW"),
            alias: alias("HIRAM"),
            best_neighbor: id("VK3XX-1"),
            quality: None,
        },
    ]);
    let bytes = broadcast.encode();
    assert_eq!(bytes.len(), 7 + 2 * 21);
    assert_eq!(bytes[0], 0xFF);
    assert_eq!(&bytes[1..7], b"RAZOR ");
    assert_eq!(bytes[7 + 20], 200);
    assert_eq!(bytes[7 + 21 + 20], 0);
    assert_eq!(Nodes::parse(&bytes).unwrap(), broadcast);
}

#[test]
fn linbpq_wire_format_is_signature_alias_then_entries() {
    let mut frame = vec![0xFF];
    frame.extend_from_slice(b"LNBPQ ");
    frame.extend_from_slice(&NodeAddress::from(id("KZ2X")).encode());
    frame.extend_from_slice(b"UBPQ  ");
    frame.extend_from_slice(&NodeAddress::from(id("G8BPQ")).encode());
    frame.push(192);
    let parsed = Nodes::parse(&frame).unwrap();
    assert_eq!(parsed.alias, alias("LNBPQ"));
    assert_eq!(
        parsed.entries,
        vec![NodesEntry {
            destination: id("KZ2X"),
            alias: alias("UBPQ"),
            best_neighbor: id("G8BPQ"),
            quality: Quality::new(192),
        }]
    );
}

#[test]
fn what_is_not_a_nodes_broadcast_says_why_and_a_partial_entry_is_ignored() {
    assert_eq!(Nodes::parse(&[0xFF]), Err(NodesError::TooShort(1)));
    assert_eq!(Nodes::parse(&[0x00; 30]), Err(NodesError::NotNodes(0x00)));
    let mut bytes = nodes(vec![entry("W1AW", "W1AW", 5)]).encode();
    bytes.extend_from_slice(&[0; 5]);
    assert_eq!(Nodes::parse(&bytes).unwrap().entries.len(), 1);
    let empty = nodes(vec![]).encode();
    assert_eq!(empty.len(), 7);
    assert_eq!(Nodes::parse(&empty).unwrap().entries, vec![]);
}

#[test]
fn an_entry_whose_callsign_does_not_decode_is_skipped_and_the_next_is_read() {
    let mut bytes = nodes(vec![entry("W1AW", "W1AW", 5), entry("K1AA", "W1AW", 6)]).encode();
    bytes[7..14].fill(0x40);
    assert_eq!(Nodes::parse(&bytes).unwrap().entries, vec![entry("K1AA", "W1AW", 6)]);
}

#[test]
fn fragments_fit_paclen_and_an_empty_broadcast_still_says_alive() {
    let entries: Vec<_> =
        (0..15).map(|i| entry(&format!("T{}X-{}", i / 10, i % 10), "NJ7P", 100)).collect();
    let frames = nodes(entries).fragments(236);
    assert_eq!(frames.len(), 2, "(236 - 7) / 21 is 10 per frame");
    assert_eq!(Nodes::parse(&frames[0]).unwrap().entries.len(), 10);
    assert_eq!(Nodes::parse(&frames[1]).unwrap().entries.len(), 5);
    assert!(frames.iter().all(|f| f.len() <= 236));

    let frames = nodes(vec![entry("A1A", "A1A", 1); 3]).fragments(128);
    assert_eq!(frames.len(), 1, "(128 - 7) / 21 is 5");
    let frames = nodes(vec![entry("A1A", "A1A", 1); 3]).fragments(20);
    assert_eq!(frames.len(), 3, "too small for one: one per frame anyway");

    assert_eq!(nodes(vec![]).fragments(236), vec![nodes(vec![]).encode()]);
}

#[test]
fn a_nodes_broadcast_is_too_short_at_six_bytes_and_whole_at_seven() {
    assert_eq!(Nodes::parse(&[0xFF; 6]), Err(NodesError::TooShort(6)));
    assert_eq!(
        Nodes::parse(&[0x00; 6]),
        Err(NodesError::TooShort(6)),
        "shortness before the signature"
    );
    assert_eq!(Nodes::parse(b"\xFFNODE  "), Ok(Nodes { alias: alias("NODE"), entries: vec![] }));
}

#[test]
fn a_parse_error_is_its_own_inner_error() {
    assert_eq!(
        <NodesError as ParserError<Input<'_>>>::into_inner(NodesError::Alias),
        Ok(NodesError::Alias)
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn fragments_fit_and_hold_every_entry(nodes in strategy::nodes(), paclen in 0usize..300) {
        let frames = nodes.fragments(paclen);
        prop_assert!(!frames.is_empty());
        let entries: Vec<_> = frames.iter().flat_map(|f| Nodes::parse(f).unwrap().entries).collect();
        prop_assert_eq!(entries, nodes.entries);
        let per_frame = (paclen.saturating_sub(7) / 21).max(1);
        for f in &frames {
            prop_assert!(f.len() <= 7 + per_frame * 21);
        }
    }
}
