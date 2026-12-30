// SPDX-License-Identifier: ISC

use urf::arngll::Address;

use super::*;
use crate::arngll::beacon::MacCommand;

const PAYLOAD: [u8; 14] = [128, 100, 0x59, 0x32, 0x64, 0, 0, 0, 0, 0, 2, 128, 0x01, 0x02];

fn identity(priority: u8, address: &str) -> Identity {
    Identity { priority, address: Address::parse(address).unwrap() }
}

fn with(at: usize, octets: &[u8]) -> Vec<u8> {
    let mut payload = PAYLOAD.to_vec();
    payload[at..at + octets.len()].copy_from_slice(octets);
    payload
}

#[test]
fn a_hello_is_command_128_and_thirteen_octets() {
    let hello = MacCommand::Hello(Hello {
        root: identity(100, "NJ7P"),
        switches_to_root: 2,
        priority: 128,
        port: 258,
    });
    assert_eq!(hello.encode(), PAYLOAD);
    assert_eq!(MacCommand::parse(&PAYLOAD), Ok(hello));
}

#[test]
fn command_128_with_another_length_is_refused() {
    assert_eq!(MacCommand::parse(&PAYLOAD[..13]), Err(Error::HelloLength(12)));
    let fifteen = [&PAYLOAD[..], &[0, 60]].concat();
    assert_eq!(MacCommand::parse(&fifteen), Err(Error::HelloLength(15)));
    assert_eq!(MacCommand::parse(&[128]), Err(Error::HelloLength(0)));
}

#[test]
fn a_hello_whose_root_is_not_a_station_is_refused() {
    assert_eq!(MacCommand::parse(&with(2, &[0xFF, 0xFF, 0, 0])), Err(Error::HelloRoot));
    assert_eq!(MacCommand::parse(&with(2, &[0; 8])), Err(Error::HelloRoot));
}

#[test]
fn an_identity_is_less_by_its_priority_and_then_by_the_octets_of_its_address() {
    assert!(identity(127, "W1AW") < identity(128, "K1MAL"));
    assert!(identity(128, "K1MAL") < identity(128, "W1AW"));
    assert!(identity(128, "KZ2X") < identity(128, "KZ2X-7"));
    assert!(identity(128, "NJ7P") < identity(128, "9A1A"));
}
