// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;

fn piece(data: &'static [u8], qualified: bool, more: bool) -> Piece {
    Piece { data: Bytes::from_static(data), qualified, more }
}

fn data(data: impl Into<Bytes>) -> Received {
    Received::Data { pid: Pid::NoLayer3, data: data.into() }
}

const LOST: Received = Received::Lost(Loss::Reassembly);

fn read(assembly: &mut Assembly, pieces: impl IntoIterator<Item = Piece>) -> Vec<Received> {
    pieces.into_iter().flat_map(|piece| assembly.take(piece)).flatten().collect()
}

#[test]
fn each_packet_is_read_whole_and_apart_from_the_next() {
    let pieces = [
        piece(b"one", false, false),
        piece(b"tw", false, true),
        piece(b"", false, true),
        piece(b"o", false, false),
        piece(b"", false, false),
        piece(b"three", false, false),
    ];
    let mut assembly = Assembly::default();
    assert_eq!(
        read(&mut assembly, pieces),
        vec![data("one"), data("two"), data(""), data("three")]
    );
    assert_eq!(assembly.cut_short(), None);
}

#[test]
fn a_packet_is_qualified_when_its_pieces_are() {
    let pieces =
        [piece(b"qu", true, true), piece(b"al", true, false), piece(b"plain", false, false)];
    assert_eq!(
        read(&mut Assembly::default(), pieces),
        vec![Received::Qualified(Bytes::from_static(b"qual")), data("plain")]
    );
}

#[test]
fn pieces_that_differ_in_the_q_bit_do_not_make_a_whole() {
    let pieces = [piece(b"qu", true, true), piece(b"pla", false, true), piece(b"in", false, false)];
    assert_eq!(read(&mut Assembly::default(), pieces), vec![LOST, data("plain")]);
}

#[test]
fn a_packet_cut_short_is_lost_and_what_follows_is_a_packet_of_its_own() {
    let mut assembly = Assembly::default();
    assert_eq!(read(&mut assembly, [piece(b"cut", false, true)]), vec![]);
    assert_eq!(assembly.cut_short(), Some(LOST));
    assert_eq!(assembly.cut_short(), None);
    assert_eq!(read(&mut assembly, [piece(b"next", false, false)]), vec![data("next")]);
}

#[test]
fn a_packet_past_the_largest_is_lost_once_and_to_its_end() {
    let half = || Piece { data: vec![b'x'; 16_320].into(), qualified: false, more: true };
    let last = |len| Piece { data: vec![b'x'; len].into(), qualified: false, more: false };
    let mut assembly = Assembly::default();
    let largest = read(&mut assembly, [half(), last(16_319)]);
    assert_eq!(largest, vec![data(vec![b'x'; 32_639])]);
    assert_eq!(read(&mut assembly, [half(), last(16_320)]), vec![LOST]);
    assert_eq!(read(&mut assembly, [half(), half(), half(), last(1)]), vec![LOST]);
    assert_eq!(read(&mut assembly, [half(), half()]), vec![LOST]);
    assert_eq!(assembly.cut_short(), None, "it was said to be lost already");
    assert_eq!(read(&mut assembly, [piece(b"next", false, false)]), vec![data("next")]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn packets_cut_anywhere_are_read_as_they_were_written(
        packets in proptest::collection::vec(
            (proptest::collection::vec(any::<u8>(), 0..600), any::<bool>(), 1..300usize),
            0..8,
        ),
    ) {
        let mut pieces = Vec::new();
        let mut wanted = Vec::new();
        for (packet, qualified, paclen) in packets {
            let packet = Bytes::from(packet);
            let count = packet.len().div_ceil(paclen).max(1);
            pieces.extend((0..count).map(|n| Piece {
                data: packet.slice(n * paclen..packet.len().min((n + 1) * paclen)),
                qualified,
                more: n + 1 < count,
            }));
            wanted.push(if qualified { Received::Qualified(packet) } else { data(packet) });
        }
        prop_assert_eq!(read(&mut Assembly::default(), pieces), wanted);
    }
}
