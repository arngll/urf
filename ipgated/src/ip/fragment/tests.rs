// SPDX-License-Identifier: ISC

use bytes::Bytes;
use proptest::prelude::*;

use super::{Uncut, cut};

const RFC_791_EXAMPLE_2: [u8; 20] = [
    0x45, 0x00, 0x01, 0xD8, 0x00, 0x6F, 0x00, 0x00, 0x7B, 0x06, 0xE4, 0xA7, 44, 0, 0, 1, 44, 0, 1,
    9,
];

fn data(length: usize) -> Vec<u8> {
    (0..=0xFF).cycle().take(length).collect()
}

fn datagram(header: &[u8], data: &[u8]) -> Bytes {
    Bytes::from([header, data].concat())
}

#[test]
fn rfc_791s_datagram_of_452_data_octets_is_cut_in_two_for_280_octets() {
    let first = [
        0x45, 0x00, 0x01, 0x14, 0x00, 0x6F, 0x20, 0x00, 0x7B, 0x06, 0xC5, 0x6B, 44, 0, 0, 1, 44, 0,
        1, 9,
    ];
    let second = [
        0x45, 0x00, 0x00, 0xD8, 0x00, 0x6F, 0x00, 0x20, 0x7B, 0x06, 0xE5, 0x87, 44, 0, 0, 1, 44, 0,
        1, 9,
    ];
    let data = data(452);
    assert_eq!(
        cut(&datagram(&RFC_791_EXAMPLE_2, &data), 280),
        Ok(vec![datagram(&first, &data[..256]), datagram(&second, &data[256..])])
    );
}

#[test]
fn only_the_options_with_the_copied_flag_are_in_a_later_fragment() {
    let (timestamp, loose_route, router_alert) =
        ([0x44, 5, 5, 0, 0], [0x83, 3, 4], [0x94, 4, 0, 0]);
    let whole = [
        0x49, 0x00, 0x00, 0x4C, 0x00, 0x6F, 0x00, 0x00, 0x7B, 0x06, 0x0D, 0x96, 44, 0, 0, 1, 44, 0,
        1, 9,
    ];
    let first = [
        0x49, 0x00, 0x00, 0x3C, 0x00, 0x6F, 0x20, 0x00, 0x7B, 0x06, 0xED, 0xA5, 44, 0, 0, 1, 44, 0,
        1, 9,
    ];
    let second = [
        0x47, 0x00, 0x00, 0x2C, 0x00, 0x6F, 0x00, 0x03, 0x7B, 0x06, 0x58, 0xB9, 44, 0, 0, 1, 44, 0,
        1, 9,
    ];
    let all = [&timestamp[..], &[1], &loose_route, &router_alert, &[0, 0, 0]].concat();
    let copied = [&loose_route[..], &router_alert, &[0]].concat();
    let data = data(40);
    assert_eq!(
        cut(&datagram(&[&whole[..], &all].concat(), &data), 60),
        Ok(vec![
            datagram(&[&first[..], &all].concat(), &data[..24]),
            datagram(&[&second[..], &copied].concat(), &data[24..]),
        ])
    );
}

#[test]
fn a_fragment_is_cut_from_its_own_offset_and_its_last_piece_keeps_its_more_fragments_flag() {
    let middle = [
        0x45, 0x00, 0x00, 0x34, 0x00, 0x6F, 0x20, 0x20, 0x7B, 0x06, 0xC6, 0x2B, 44, 0, 0, 1, 44, 0,
        1, 9,
    ];
    let first = [
        0x45, 0x00, 0x00, 0x2C, 0x00, 0x6F, 0x20, 0x20, 0x7B, 0x06, 0xC6, 0x33, 44, 0, 0, 1, 44, 0,
        1, 9,
    ];
    let second = [
        0x45, 0x00, 0x00, 0x1C, 0x00, 0x6F, 0x20, 0x23, 0x7B, 0x06, 0xC6, 0x40, 44, 0, 0, 1, 44, 0,
        1, 9,
    ];
    let data = data(32);
    assert_eq!(
        cut(&datagram(&middle, &data), 44),
        Ok(vec![datagram(&first, &data[..24]), datagram(&second, &data[24..])])
    );
}

#[test]
fn the_last_piece_of_a_last_fragment_is_the_last() {
    let last = [
        0x45, 0x00, 0x00, 0x34, 0x00, 0x6F, 0x00, 0x20, 0x7B, 0x06, 0xE6, 0x2B, 44, 0, 0, 1, 44, 0,
        1, 9,
    ];
    let first = [
        0x45, 0x00, 0x00, 0x2C, 0x00, 0x6F, 0x20, 0x20, 0x7B, 0x06, 0xC6, 0x33, 44, 0, 0, 1, 44, 0,
        1, 9,
    ];
    let second = [
        0x45, 0x00, 0x00, 0x1C, 0x00, 0x6F, 0x00, 0x23, 0x7B, 0x06, 0xE6, 0x40, 44, 0, 0, 1, 44, 0,
        1, 9,
    ];
    let data = data(32);
    assert_eq!(
        cut(&datagram(&last, &data), 44),
        Ok(vec![datagram(&first, &data[..24]), datagram(&second, &data[24..])])
    );
}

#[test]
fn a_packet_that_fits_is_whole_and_ends_at_its_total_length() {
    let packet = datagram(&RFC_791_EXAMPLE_2, &data(452));
    assert_eq!(cut(&packet, 472), Ok(vec![packet.clone()]));
    assert_eq!(cut(&datagram(&packet, &[0xAA; 6]), 472), Ok(vec![packet]));
}

#[test]
fn a_packet_that_may_not_be_fragmented_is_not() {
    let mut packet = datagram(&RFC_791_EXAMPLE_2, &data(452)).to_vec();
    packet[6] = 0x40;
    assert_eq!(cut(&packet, 280), Err(Uncut::MayNot));
}

#[test]
fn a_size_without_room_for_the_header_and_eight_octets_cannot_be_cut_for() {
    let packet = datagram(&RFC_791_EXAMPLE_2, &data(452));
    assert_eq!(cut(&packet, 27), Err(Uncut::Cannot));
    assert_eq!(cut(&packet, 0), Err(Uncut::Cannot));
    assert_eq!(cut(&packet, 28).map(|fragments| fragments.len()), Ok(57));
}

#[test]
fn a_packet_that_is_not_well_formed_cannot_be_cut() {
    let whole = datagram(&RFC_791_EXAMPLE_2, &data(452));
    let altered = |changes: &[(usize, u8)]| {
        let mut packet = whole.to_vec();
        for (at, value) in changes {
            packet[*at] = *value;
        }
        packet
    };
    let cases = [
        ("no octets", Vec::new()),
        ("shorter than a header", whole[..19].to_vec()),
        ("shorter than its total length", whole[..471].to_vec()),
        ("IPv6", altered(&[(0, 0x65)])),
        ("a header of 16 octets", altered(&[(0, 0x44)])),
        ("a total length inside the header", altered(&[(2, 0), (3, 19)])),
        ("an option of no length", altered(&[(0, 0x46), (20, 0x83), (21, 0)])),
        ("an option past the header", altered(&[(0, 0x46), (20, 0x83), (21, 5)])),
        ("an offset past the last there is", altered(&[(6, 0x1F), (7, 0xFF)])),
    ];
    for (what, packet) in cases {
        assert_eq!(cut(&packet, 280), Err(Uncut::Cannot), "{what}");
    }
}

fn word(octets: &[u8], at: usize) -> usize {
    usize::from(octets[at]) << 8 | usize::from(octets[at + 1])
}

fn header_length(fragment: &[u8]) -> usize {
    usize::from(fragment[0] % 16) * 4
}

fn header_sum(fragment: &[u8]) -> usize {
    let sum: usize = (0..header_length(fragment)).step_by(2).map(|at| word(fragment, at)).sum();
    let folded = sum % 0x1_0000 + sum / 0x1_0000;
    folded % 0x1_0000 + folded / 0x1_0000
}

fn reassembled(fragments: &[Bytes], from: usize) -> Vec<Option<u8>> {
    let mut buffer = Vec::new();
    for fragment in fragments.iter().rev() {
        let at = word(fragment, 6) % 0x2000 * 8 - from;
        let data = &fragment[header_length(fragment)..word(fragment, 2)];
        if buffer.len() < at + data.len() {
            buffer.resize(at + data.len(), None);
        }
        for (place, octet) in buffer[at..].iter_mut().zip(data) {
            assert_eq!(place.replace(*octet), None, "no two fragments hold the same octet");
        }
    }
    buffer
}

fn options() -> impl Strategy<Value = Vec<u8>> {
    let option = prop_oneof![
        Just(vec![1]),
        (2..=0xFFu8, prop::collection::vec(any::<u8>(), 0..8)).prop_map(|(kind, body)| {
            let length = u8::try_from(body.len() + 2).unwrap();
            [vec![kind, length], body].concat()
        }),
    ];
    prop::collection::vec(option, 0..5).prop_map(|options| {
        let mut options = options.concat();
        options.resize(options.len().next_multiple_of(4), 0);
        options
    })
}

prop_compose! {
    fn packet()(
        options in options()
            .prop_filter("a header has room for 40 octets", |options| options.len() <= 40),
        id in any::<[u8; 2]>(),
        (offset, more) in (0..4096u16, any::<bool>()),
        (service, ttl, protocol) in any::<(u8, u8, u8)>(),
        addresses in any::<[u8; 8]>(),
        data in prop::collection::vec(any::<u8>(), 1..2000),
    ) -> Vec<u8> {
        let length = 20 + options.len();
        let first = 0x40 | u8::try_from(length / 4).unwrap();
        let [high, low] = u16::try_from(length + data.len()).unwrap().to_be_bytes();
        let [flags, rest] = (offset | if more { 0x2000 } else { 0 }).to_be_bytes();
        let fixed =
            [first, service, high, low, id[0], id[1], flags, rest, ttl, protocol, 0, 0];
        [&fixed[..], &addresses, &options, &data].concat()
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn the_fragments_of_any_packet_for_any_size_that_admits_them_make_it_again(
        packet in packet(),
        over in 8..1500usize,
    ) {
        let length = header_length(&packet);
        let most = length + over;
        let fragments = cut(&packet, most).unwrap();
        let data: Vec<_> = packet[length..].iter().copied().map(Some).collect();
        let from = word(&packet, 6) % 0x2000 * 8;
        prop_assert_eq!(reassembled(&fragments, from), data);
        for fragment in &fragments {
            prop_assert!(fragment.len() <= most);
            prop_assert_eq!(word(fragment, 2), fragment.len());
            prop_assert_eq!(header_sum(fragment), 0xFFFF);
            prop_assert_eq!(&fragment[4..6], &packet[4..6]);
            prop_assert_eq!(&fragment[8..10], &packet[8..10]);
            prop_assert_eq!(&fragment[12..20], &packet[12..20]);
        }
        let (last, others) = fragments.split_last().unwrap();
        prop_assert_eq!(last[6] & 0x20, packet[6] & 0x20);
        for fragment in others {
            prop_assert_eq!((fragment.len() - header_length(fragment)) % 8, 0);
            prop_assert_eq!(fragment[6] & 0x20, 0x20);
        }
    }

    #[test]
    fn any_octets_and_any_size_are_cut_or_refused(
        octets in prop::collection::vec(any::<u8>(), 0..200),
        most in 0..300usize,
    ) {
        for fragment in cut(&octets, most).into_iter().flatten() {
            prop_assert!(fragment.len() <= most);
        }
    }
}
