// SPDX-License-Identifier: ISC

use super::*;
use crate::types::station::Callsign;

// --- Spec test vectors ---

// N6DRC → 5CAC-70F8
#[test]
fn an_address_is_known_by_its_first_chunk_as_the_specification_says() {
    assert_eq!(HamAddr::EMPTY.kind(), Kind::Empty);
    assert_eq!(HamAddr::try_from_callsign("N6DRC").unwrap().kind(), Kind::Station);
    assert_eq!(HamAddr::from_chunks([0x0001, 0, 0, 0]).kind(), Kind::Short(1));
    assert_eq!(HamAddr::from_chunks([0x0639, 0, 0, 0]).kind(), Kind::Short(0x0639));
    assert_eq!(HamAddr::BROADCAST.kind(), Kind::Broadcast);
    // ff02::1 and 224.0.0.251, the specification's examples.
    assert_eq!(HamAddr::from_chunks([0xFA01, 0, 0, 0]).kind(), Kind::Ipv6Multicast);
    assert_eq!(HamAddr::from_chunks([0xFBFB, 0, 0, 0]).kind(), Kind::Ipv4Multicast);
    // Reserved: the undefined specials, and callsign forms that
    // are not callsigns.
    assert_eq!(HamAddr::from_chunks([0xFC00, 0, 0, 0]).kind(), Kind::Reserved);
    assert_eq!(HamAddr::from_chunks([0xFFFF, 1, 0, 0]).kind(), Kind::Reserved);
    assert_eq!(HamAddr::from_chunks([0x0001, 1, 0, 0]).kind(), Kind::Reserved);
    assert_eq!(HamAddr::from_chunks([0x0000, 0x5CAC, 0, 0]).kind(), Kind::Reserved);
    assert_eq!(HamAddr::from_chunks([0x5CAC, 0x0001, 0, 0]).kind(), Kind::Reserved);
    assert_eq!(HamAddr::from_chunks([0x5CAC, 0, 0x70F8, 0]).kind(), Kind::Reserved);
    assert_eq!(HamAddr::from_chunks([0xFBFB, 0, 1, 0]).kind(), Kind::Reserved);
}

#[test]
fn off_the_wire_only_stations_the_broadcast_and_multicast_groups_are_taken() {
    assert_eq!(HamAddr::parse(&[0x5C, 0xAC, 0x70, 0xF8]).map(|a| a.kind()), Ok(Kind::Station));
    assert_eq!(HamAddr::parse(&[0xFF, 0xFF]), Ok(HamAddr::BROADCAST));
    assert_eq!(HamAddr::parse(&[0xFA, 0x01]).map(|a| a.kind()), Ok(Kind::Ipv6Multicast));
    assert_eq!(HamAddr::parse(&[0xFB, 0xFB]).map(|a| a.kind()), Ok(Kind::Ipv4Multicast));
    assert_eq!(HamAddr::parse(&[0x00, 0x00]), Err(Error::Empty));
    assert_eq!(HamAddr::parse(&[0x00, 0x01]), Err(Error::Reserved(0x0001)));
    assert_eq!(HamAddr::parse(&[0xFC, 0x00]), Err(Error::Reserved(0xFC00)));
    assert_eq!(HamAddr::parse(&[0x5C, 0xAC, 0x00, 0x01]), Err(Error::Reserved(0x5CAC)));
    assert_eq!(HamAddr::try_from_callsign(""), Err(Error::Empty));
}

#[test]
fn only_a_station_s_address_is_unicast() {
    assert!(HamAddr::try_from_callsign("N6DRC").unwrap().is_unicast());
    assert!(!HamAddr::EMPTY.is_unicast());
    assert!(!HamAddr::BROADCAST.is_unicast(), "all nodes");
    assert!(!HamAddr::from_chunks([0xFA01, 0, 0, 0]).is_unicast(), "ff02::1");
    assert!(!HamAddr::from_chunks([0xFBE0, 0x0001, 0, 0]).is_unicast(), "224.0.0.1");
}

#[test]
fn a_group_is_the_end_of_its_ip_address_reversed_behind_its_family() {
    let written = [
        (Group::Ipv6([0, 0, 0, 0, 0, 0, 1]), "FA01"),
        (Group::Ipv4([0, 0, 251]), "FBFB"),
        (Group::Ipv4([1, 2, 3]), "FB03-0201"),
        (Group::Ipv6([1, 2, 3, 4, 5, 6, 7]), "FA07-0605-0403-0201"),
    ];
    for (group, address) in written {
        assert_eq!(HamAddr::from(group).to_string(), address);
        assert_eq!(group.to_string(), address);
        assert_eq!(Group::of(HamAddr::from(group)), Some(group));
    }
    let others = [HamAddr::EMPTY, HamAddr::BROADCAST, HamAddr::from_chunks([0xFBFB, 0, 1, 0])];
    assert_eq!(others.map(Group::of), [None; 3]);
    assert_eq!(Group::of(HamAddr::try_from_callsign("N6DRC").unwrap()), None);
}

#[test]
fn encode_n6drc() {
    let call = Callsign::try_from("N6DRC").unwrap();
    let addr = HamAddr::try_from_callsign(&call.to_string()).unwrap();
    assert_eq!(addr.chunks(), [0x5CAC, 0x70F8, 0, 0]);
    assert_eq!(addr.to_string(), "5CAC-70F8");
    assert_eq!(addr.len(), 4);
}

// D9K → 1EAB
#[test]
fn encode_d9k() {
    let call = Callsign::try_from("D9K").unwrap();
    let addr = HamAddr::try_from_callsign(&call.to_string()).unwrap();
    assert_eq!(addr.chunks(), [0x1EAB, 0, 0, 0]);
    assert_eq!(addr.to_string(), "1EAB");
    assert_eq!(addr.len(), 2);
}

// NA1SS → 57C4-79B8
#[test]
fn encode_na1ss() {
    let call = Callsign::try_from("NA1SS").unwrap();
    let addr = HamAddr::try_from_callsign(&call.to_string()).unwrap();
    assert_eq!(addr.chunks(), [0x57C4, 0x79B8, 0, 0]);
    assert_eq!(addr.to_string(), "57C4-79B8");
}

// KJ6QOH → 4671-6CA0
#[test]
fn encode_kj6qoh() {
    let call = Callsign::try_from("KJ6QOH").unwrap();
    let addr = HamAddr::try_from_callsign(&call.to_string()).unwrap();
    assert_eq!(addr.chunks(), [0x4671, 0x6CA0, 0, 0]);
    assert_eq!(addr.to_string(), "4671-6CA0");
}

// KJ6QOH/P → 4671-6CA0-E9C0 (via try_from_callsign, not From<Callsign>)
#[test]
fn encode_kj6qoh_portable() {
    let addr = HamAddr::try_from_callsign("KJ6QOH/P").unwrap();
    assert_eq!(addr.chunks(), [0x4671, 0x6CA0, 0xE9C0, 0]);
    assert_eq!(addr.to_string(), "4671-6CA0-E9C0");
    assert_eq!(addr.len(), 6);
}

/// VI2BMARC50-1, twelve characters, fills all four chunks: 8B05-0E89-7118-AECC.
#[test]
fn encode_vi2bmarc50_1() {
    let addr = HamAddr::try_from_callsign("VI2BMARC50-1").unwrap();
    assert_eq!(addr.chunks(), [0x8B05, 0x0E89, 0x7118, 0xAECC]);
    assert_eq!(addr.to_string(), "8B05-0E89-7118-AECC");
    assert_eq!(addr.len(), 8);
    assert_eq!(addr.to_callsign(), "VI2BMARC50-1");
}

// --- from_chunks roundtrip ---

#[test]
fn from_chunks_roundtrip() {
    let chunks = [0x5CAC, 0x70F8, 0, 0];
    let addr = HamAddr::from_chunks(chunks);
    assert_eq!(addr.chunks(), chunks);
}

// --- parse ---

#[test]
fn from_bytes_4() {
    let addr = HamAddr::parse(&[0x5C, 0xAC, 0x70, 0xF8]).unwrap();
    assert_eq!(addr.chunks(), [0x5CAC, 0x70F8, 0, 0]);
}

#[test]
fn from_bytes_invalid_length() {
    assert_eq!(HamAddr::parse(&[0x5C]), Err(Error::InvalidLength(1)));
    assert_eq!(HamAddr::parse(&[0x5C, 0xAC, 0x70]), Err(Error::InvalidLength(3)));
}

// --- as_bytes trimming ---

#[test]
fn as_bytes_trimmed() {
    let addr = HamAddr::from_chunks([0x5CAC, 0x70F8, 0, 0]);
    assert_eq!(addr.as_bytes(), &[0x5C, 0xAC, 0x70, 0xF8]);
}

// --- empty ---

#[test]
fn empty_addr() {
    assert_eq!(HamAddr::EMPTY.len(), 2);
    assert_eq!(HamAddr::EMPTY.to_string(), "0000");
}

/// Only the all-zero address is empty.
#[test]
fn only_the_empty_address_is_empty() {
    assert!(HamAddr::EMPTY.is_empty());
    assert!(!HamAddr::try_from_callsign("N6DRC").unwrap().is_empty());
    assert!(!HamAddr::BROADCAST.is_empty());
}

/// Debug names the address in its display form.
#[test]
fn debug_names_the_address() {
    assert_eq!(format!("{:?}", HamAddr::try_from_callsign("N6DRC").unwrap()), "HamAddr(5CAC-70F8)");
}

// --- error cases ---

#[test]
fn invalid_char_rejected() {
    assert_eq!(HamAddr::try_from_callsign("N6DRC!"), Err(Error::InvalidChar(5, b'!')));
}

#[test]
fn too_long_rejected() {
    assert_eq!(HamAddr::try_from_callsign("ABCDEFGHIJKLM"), Err(Error::TooLong));
}

// --- case insensitive ---

#[test]
fn case_insensitive() {
    let upper = HamAddr::try_from_callsign("N6DRC").unwrap();
    let lower = HamAddr::try_from_callsign("n6drc").unwrap();
    assert_eq!(upper, lower);
}

mod properties {
    use proptest::prelude::*;

    use super::*;

    /// A callsign as HAM-64 writes one: letters, digits, `/` and
    /// `-`, whose first chunk makes it a station's address.
    fn station() -> impl Strategy<Value = String> {
        "[A-Z0-9/-]{1,12}".prop_filter("a station's address", |text| {
            HamAddr::try_from_callsign(text).is_ok_and(|a| a.kind() == Kind::Station)
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_callsign_reads_back_from_its_address(text in station()) {
            let address = HamAddr::try_from_callsign(&text).expect("filtered");
            prop_assert_eq!(address.to_callsign(), text);
            prop_assert_eq!(HamAddr::parse(address.as_bytes()), Ok(address));
        }

        #[test]
        fn a_group_reads_back_from_its_address(
            group in prop_oneof![
                any::<[u8; 3]>().prop_map(Group::Ipv4),
                any::<[u8; 7]>().prop_map(Group::Ipv6),
            ],
        ) {
            let address = HamAddr::from(group);
            prop_assert!(!address.is_unicast());
            prop_assert_eq!(HamAddr::parse(address.as_bytes()), Ok(address));
            prop_assert_eq!(Group::of(address), Some(group));
        }

        #[test]
        fn any_bytes_or_text_are_an_address_or_are_refused(
            bytes in prop::collection::vec(any::<u8>(), 0..12),
            text in ".{0,14}",
        ) {
            if let Ok(address) = HamAddr::parse(&bytes) {
                let _ = format!("{address} {address:?} {}", address.to_callsign());
            }
            if let Ok(address) = HamAddr::try_from_callsign(&text) {
                let _ = format!("{address} {address:?} {}", address.to_callsign());
            }
        }
    }
}
