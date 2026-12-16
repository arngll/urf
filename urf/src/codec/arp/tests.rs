// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

use crate::types::arp::{Operation, Packet};
use crate::types::station;
use proptest::prelude::*;

use super::{Error, parse};
use crate::codec::station::DecodeError;

const W1AW: [u8; 7] = [0xAE, 0x62, 0x82, 0xAE, 0x40, 0x40, 0x60];
const N7LEM_1: [u8; 7] = [0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x62];

fn arp(operation: u8, sender: [u8; 7], target: [u8; 7]) -> Vec<u8> {
    let mut bytes = vec![0, 3, 0x08, 0x00, 7, 4, 0, operation];
    bytes.extend_from_slice(&sender);
    bytes.extend_from_slice(&[44, 88, 1, 1]);
    bytes.extend_from_slice(&target);
    bytes.extend_from_slice(&[44, 88, 2, 2]);
    bytes
}

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

#[test]
fn a_request_names_its_sender_and_asks_for_an_address_with_no_callsign() {
    assert_eq!(
        parse(&arp(1, W1AW, [0; 7])),
        Ok(Packet {
            operation: Operation::Request,
            sender_hardware: id("W1AW"),
            sender: Ipv4Addr::new(44, 88, 1, 1),
            target_hardware: None,
            target: Ipv4Addr::new(44, 88, 2, 2),
        })
    );
}

#[test]
fn a_reply_names_both_callsigns() {
    assert_eq!(
        parse(&arp(2, N7LEM_1, W1AW)).map(|p| (p.operation, p.sender_hardware, p.target_hardware)),
        Ok((Operation::Reply, id("N7LEM-1"), Some(id("W1AW"))))
    );
}

#[test]
fn an_operation_neither_request_nor_reply_is_kept_by_number() {
    assert_eq!(parse(&arp(9, W1AW, [0; 7])).map(|p| p.operation), Ok(Operation::Other(9)));
}

#[test]
fn hardware_other_than_ax25_is_refused() {
    let mut bytes = arp(1, W1AW, [0; 7]);
    bytes[1] = 1;
    assert_eq!(parse(&bytes), Err(Error::Hardware(1)));
}

#[test]
fn address_lengths_other_than_seven_and_four_are_refused() {
    let mut bytes = arp(1, W1AW, [0; 7]);
    bytes[4] = 6;
    assert_eq!(parse(&bytes), Err(Error::Lengths { hardware: 6, protocol: 4 }));
}

#[test]
fn a_sender_that_is_no_callsign_is_refused() {
    assert_eq!(
        parse(&arp(1, [0; 7], [0; 7])),
        Err(Error::Address(DecodeError::InvalidChar { byte_index: 0, raw: 0 }))
    );
}

#[test]
fn fewer_than_thirty_octets_are_too_short() {
    assert_eq!(parse(&arp(1, W1AW, [0; 7])[..20]), Err(Error::TooShort(20)));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_octets_parse_or_are_refused(bytes in proptest::collection::vec(any::<u8>(), 0..40)) {
        let _ = parse(&bytes);
    }
}
