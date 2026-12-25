// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

use proptest::prelude::*;
use urf::arp::{self, Operation, Packet};

use super::{Error, encode_ethernet, parse_ethernet};

mod arngll_form {
    use std::net::Ipv4Addr;

    use proptest::prelude::*;
    use urf::arngll::Address;
    use urf::arp::{self, Operation, Packet};

    use super::super::{Error, encode_arngll, parse_arngll};

    const N6DRC: [u8; 8] = [0x5C, 0xAC, 0x70, 0xF8, 0, 0, 0, 0];
    const NA1SS: [u8; 8] = [0x57, 0xC4, 0x79, 0xB8, 0, 0, 0, 0];

    fn arp(operation: u8, sender: [u8; 8], target: [u8; 8]) -> Vec<u8> {
        let mut bytes = vec![0x22, 0x01, 0x08, 0x00, 8, 4, 0, operation];
        bytes.extend_from_slice(&sender);
        bytes.extend_from_slice(&[44, 0, 0, 1]);
        bytes.extend_from_slice(&target);
        bytes.extend_from_slice(&[44, 0, 0, 2]);
        bytes
    }

    fn ham(text: &str) -> Address {
        Address::parse(text).unwrap()
    }

    #[test]
    fn a_request_is_written_as_the_specification_lays_it_out() {
        let request = Packet {
            operation: Operation::Request,
            sender_hardware: ham("N6DRC"),
            sender: Ipv4Addr::new(44, 0, 0, 1),
            target_hardware: None,
            target: Ipv4Addr::new(44, 0, 0, 2),
        };
        let bytes = arp(1, N6DRC, [0; 8]);
        assert_eq!(encode_arngll(&request), bytes);
        assert_eq!(parse_arngll(&bytes), Ok(request));
    }

    #[test]
    fn a_reply_names_both_stations() {
        let reply = Packet {
            operation: Operation::Reply,
            sender_hardware: ham("NA1SS"),
            sender: Ipv4Addr::new(44, 0, 0, 1),
            target_hardware: Some(ham("N6DRC")),
            target: Ipv4Addr::new(44, 0, 0, 2),
        };
        let bytes = arp(2, NA1SS, N6DRC);
        assert_eq!(encode_arngll(&reply), bytes);
        assert_eq!(parse_arngll(&bytes), Ok(reply));
    }

    #[test]
    fn what_is_not_arp_over_arngll_is_refused() {
        let mut ax25 = arp(1, N6DRC, [0; 8]);
        ax25[..2].copy_from_slice(&[0, 3]);
        assert_eq!(parse_arngll(&ax25), Err(Error::Arp(arp::Error::Hardware(3))));
        let mut over_ax25 = arp(1, N6DRC, [0; 8]);
        over_ax25[2..4].copy_from_slice(&[0x00, 0xCC]);
        assert_eq!(parse_arngll(&over_ax25), Err(Error::Arp(arp::Error::Protocol(0x00CC))));
        let mut seven = arp(1, N6DRC, [0; 8]);
        seven[4] = 7;
        assert_eq!(
            parse_arngll(&seven),
            Err(Error::Arp(arp::Error::Lengths { hardware: 7, protocol: 4 }))
        );
        assert_eq!(parse_arngll(&arp(1, [0; 8], [0; 8])), Err(Error::NoStation));
        let broadcast = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        assert_eq!(parse_arngll(&arp(1, broadcast, [0; 8])), Err(Error::NoStation));
        assert_eq!(
            parse_arngll(&arp(1, N6DRC, [0; 8])[..27]),
            Err(Error::Arp(arp::Error::TooShort(27)))
        );
    }

    #[test]
    fn a_refusal_says_what_was_wrong() {
        let said = |bytes: &[u8]| parse_arngll(bytes).unwrap_err().to_string();
        assert_eq!(said(&arp(1, [0; 8], [0; 8])), "ARP sender is no station");
        assert_eq!(said(&arp(1, N6DRC, [0; 8])[..27]), "ARP packet too short: 27 bytes");
    }

    fn any_address() -> impl Strategy<Value = Address> {
        "[A-Z][0-9][A-Z]{1,3}".prop_map(|call| Address::parse(&call).unwrap())
    }

    fn any_packet() -> impl Strategy<Value = Packet<Address>> {
        let operation = prop_oneof![
            Just(Operation::Request),
            Just(Operation::Reply),
            (3..=u16::MAX).prop_map(Operation::Other),
        ];
        let hardware = (any_address(), proptest::option::of(any_address()));
        (operation, hardware, any::<u32>(), any::<u32>()).prop_map(
            |(operation, (sender_hardware, target_hardware), sender, target)| Packet {
                operation,
                sender_hardware,
                sender: Ipv4Addr::from(sender),
                target_hardware,
                target: Ipv4Addr::from(target),
            },
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_packet_parses_to_what_encoded_it(packet in any_packet()) {
            prop_assert_eq!(parse_arngll(&encode_arngll(&packet)), Ok(packet));
        }

        #[test]
        fn no_input_panics(bytes in proptest::collection::vec(any::<u8>(), 0..40)) {
            let _ = parse_arngll(&bytes);
        }
    }
}

const ETHERNET_REQUEST: [u8; 28] = [
    0x00, 0x01, 0x08, 0x00, 0x06, 0x04, 0x00, 0x01, 0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00, 44, 0, 0,
    1, 0, 0, 0, 0, 0, 0, 44, 0, 0, 2,
];

fn ethernet_request() -> Packet<[u8; 6]> {
    Packet {
        operation: Operation::Request,
        sender_hardware: [0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00],
        sender: Ipv4Addr::new(44, 0, 0, 1),
        target_hardware: None,
        target: Ipv4Addr::new(44, 0, 0, 2),
    }
}

#[test]
fn arp_in_ethernets_form_is_read_and_written() {
    assert_eq!(parse_ethernet(&ETHERNET_REQUEST), Ok(ethernet_request()));
    assert_eq!(encode_ethernet(&ethernet_request()), ETHERNET_REQUEST);
    let padded = [&ETHERNET_REQUEST[..], &[0; 18]].concat();
    assert_eq!(parse_ethernet(&padded), Ok(ethernet_request()));
    let mut ax25 = ETHERNET_REQUEST;
    ax25[1] = 3;
    assert_eq!(parse_ethernet(&ax25), Err(Error::Arp(arp::Error::Hardware(3))));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn arp_in_ethernets_form_parses_back(
        reply in any::<bool>(),
        sender_hardware in any::<[u8; 6]>(),
        target_hardware in proptest::option::of(any::<[u8; 6]>().prop_filter("not zero", |t| *t != [0; 6])),
        sender in any::<u32>(),
        target in any::<u32>(),
    ) {
        let operation = if reply { Operation::Reply } else { Operation::Request };
        let (sender, target) = (Ipv4Addr::from(sender), Ipv4Addr::from(target));
        let packet = Packet { operation, sender_hardware, sender, target_hardware, target };
        prop_assert_eq!(parse_ethernet(&encode_ethernet(&packet)), Ok(packet));
    }

    #[test]
    fn any_bytes_are_ethernet_arp_or_are_refused(bytes in proptest::collection::vec(any::<u8>(), 0..40)) {
        let _ = parse_ethernet(&bytes);
    }
}
