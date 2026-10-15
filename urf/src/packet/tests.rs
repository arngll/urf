// SPDX-License-Identifier: ISC

use packet_api::v1;
use proptest::prelude::*;

use super::{ClientPid, Malformed};
use crate::types::{arngll, netrom, rose, station};

fn ax25(callsign: &str, ssid: u32) -> v1::ax25::Address {
    v1::ax25::Address { callsign: callsign.to_owned(), ssid }
}

fn refused<T: std::fmt::Debug>(converted: Result<T, Malformed>) -> String {
    converted.unwrap_err().to_string()
}

#[test]
fn a_station_crosses_as_its_callsign_and_ssid() {
    let id = station::Id::parse("VK2DOT-5").unwrap();
    assert_eq!(v1::ax25::Address::from(id), ax25("VK2DOT", 5));
    assert_eq!(station::Id::try_from(&ax25("VK2DOT", 5)), Ok(id));
}

#[test]
fn a_callsign_in_lower_case_is_folded_to_upper() {
    assert_eq!(
        station::Id::try_from(&ax25("vk2dot", 0)),
        Ok(station::Id::parse("VK2DOT").unwrap())
    );
}

#[test]
fn a_callsign_is_one_to_six_letters_and_digits() {
    assert_eq!(station::Id::try_from(&ax25("K", 0)), Ok(station::Id::parse("K").unwrap()));
    assert_eq!(refused(station::Id::try_from(&ax25("", 0))), "callsign: callsign is empty");
    assert_eq!(
        refused(station::Id::try_from(&ax25("VK2DOTX", 0))),
        "callsign: callsign base too long (max 6 characters): VK2DOTX"
    );
    assert_eq!(
        refused(station::Id::try_from(&ax25("VK2-OT", 0))),
        "callsign: invalid character in callsign: -"
    );
}

#[test]
fn an_ssid_is_zero_to_fifteen() {
    assert_eq!(
        station::Id::try_from(&ax25("N7LEM", 15)),
        Ok(station::Id::parse("N7LEM-15").unwrap())
    );
    assert_eq!(refused(station::Id::try_from(&ax25("N7LEM", 16))), "ssid: 16 is not 0 to 15");
    assert_eq!(
        refused(station::Id::try_from(&ax25("N7LEM", 4_294_967_295))),
        "ssid: 4294967295 is not 0 to 15"
    );
}

#[test]
fn a_malformed_field_is_named() {
    assert_eq!(station::Id::try_from(&ax25("N7LEM", 16)).unwrap_err().field(), "ssid");
    assert_eq!(station::Id::try_from(&ax25("", 0)).unwrap_err().field(), "callsign");
}

fn alias(text: &str) -> v1::netrom::Alias {
    v1::netrom::Alias { alias: text.to_owned() }
}

#[test]
fn an_alias_crosses_unpadded() {
    let lemhub = netrom::Alias::parse("LEMHUB").unwrap();
    assert_eq!(v1::netrom::Alias::from(lemhub), alias("LEMHUB"));
    assert_eq!(netrom::Alias::try_from(&alias("lemhub")), Ok(lemhub));
}

#[test]
fn an_alias_is_one_to_six_bytes_from_space_to_z_and_trailing_spaces_are_padding() {
    assert_eq!(netrom::Alias::try_from(&alias("BBS   ")), netrom::Alias::try_from(&alias("BBS")));
    assert_eq!(netrom::Alias::try_from(&alias("#A z")).map(|a| a.to_string()), Ok("#A Z".into()));
    assert_eq!(refused(netrom::Alias::try_from(&alias(""))), "alias: \"\" is not an alias");
    assert_eq!(
        refused(netrom::Alias::try_from(&alias("      "))),
        "alias: \"      \" is not an alias"
    );
    assert_eq!(
        refused(netrom::Alias::try_from(&alias("LEMHUBX"))),
        "alias: \"LEMHUBX\" is not an alias"
    );
    assert_eq!(refused(netrom::Alias::try_from(&alias("A{"))), "alias: \"A{\" is not an alias");
}

fn x121(dnic: &str, number: &str) -> v1::rose::Address {
    v1::rose::Address { dnic: dnic.to_owned(), number: number.to_owned() }
}

#[test]
fn an_x121_address_crosses_as_its_dnic_and_national_number() {
    let address = rose::Address::parse("3100555123").unwrap();
    assert_eq!(v1::rose::Address::from(address), x121("3100", "555123"));
    assert_eq!(rose::Address::try_from(&x121("3100", "555123")), Ok(address));
}

#[test]
fn a_dnic_is_four_digits_and_a_national_number_six() {
    assert_eq!(
        refused(rose::Address::try_from(&x121("310", "555123"))),
        "dnic: \"310\" is not 4 digits"
    );
    assert_eq!(
        refused(rose::Address::try_from(&x121("3100", "5551234"))),
        "number: \"5551234\" is not 6 digits"
    );
    assert_eq!(
        refused(rose::Address::try_from(&x121("31a0", "555123"))),
        "dnic: \"31a0\" is not 4 digits"
    );
    assert_eq!(
        refused(rose::Address::try_from(&x121("3100", "555-23"))),
        "number: \"555-23\" is not 6 digits"
    );
}

fn ham64(text: &str) -> v1::arngll::Address {
    v1::arngll::Address { address: text.to_owned() }
}

#[test]
fn a_ham64_address_crosses_as_its_text() {
    let address = arngll::Address::parse("N7LEM/1").unwrap();
    assert_eq!(v1::arngll::Address::from(address), ham64("N7LEM/1"));
    assert_eq!(arngll::Address::try_from(&ham64("n7lem/1")), Ok(address));
}

#[test]
fn a_ham64_address_is_one_to_twelve_of_its_alphabet() {
    assert_eq!(refused(arngll::Address::try_from(&ham64(""))), "address: HAM-64 address is empty");
    assert_eq!(
        refused(arngll::Address::try_from(&ham64("ABCDEFGHIJKLM"))),
        "address: HAM-64 address too long (max 12 characters): ABCDEFGHIJKLM"
    );
    assert_eq!(
        refused(arngll::Address::try_from(&ham64("N7LEM.1"))),
        "address: HAM-64 address has a character outside its alphabet: '.'"
    );
}

#[test]
fn a_client_may_use_any_pid_but_the_implementations_own() {
    assert_eq!(ClientPid::try_from(0xF0).map(u32::from), Ok(0xF0));
    assert_eq!(ClientPid::try_from(0x00).map(u32::from), Ok(0x00));
    assert_eq!(ClientPid::try_from(0xFF).map(u32::from), Ok(0xFF));
    assert_eq!(refused(ClientPid::try_from(0x01)), "pid: 0x01 is the implementation's (ROSE)");
    assert_eq!(
        refused(ClientPid::try_from(0x08)),
        "pid: 0x08 is the implementation's (segmentation)"
    );
    assert_eq!(refused(ClientPid::try_from(0xCF)), "pid: 0xCF is the implementation's (NET/ROM)");
    assert_eq!(refused(ClientPid::try_from(0x100)), "pid: 256 is not 0 to 255");
}

mod properties {
    use super::*;

    fn owned(pid: u32) -> bool {
        matches!(pid, 0x01 | 0x08 | 0xCF)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_station_crosses_and_comes_back(callsign in "[A-Z0-9]{1,6}", ssid in 0u32..16) {
            let id = station::Id::try_from(&ax25(&callsign, ssid)).unwrap();
            prop_assert_eq!(station::Id::try_from(&v1::ax25::Address::from(id)), Ok(id));
            prop_assert_eq!(v1::ax25::Address::from(id), ax25(&callsign, ssid));
        }

        #[test]
        fn any_ax25_address_is_a_station_or_is_refused(callsign in any::<String>(), ssid in any::<u32>()) {
            if let Ok(id) = station::Id::try_from(&ax25(&callsign, ssid)) {
                prop_assert_eq!(v1::ax25::Address::from(id), ax25(&callsign.to_ascii_uppercase(), ssid));
            }
        }

        #[test]
        fn an_alias_crosses_and_comes_back(text in "[ -z]{0,5}[!-z]") {
            let parsed = netrom::Alias::try_from(&alias(&text)).unwrap();
            prop_assert_eq!(v1::netrom::Alias::from(parsed), alias(&text.to_ascii_uppercase()));
            prop_assert_eq!(netrom::Alias::try_from(&v1::netrom::Alias::from(parsed)), Ok(parsed));
        }

        #[test]
        fn any_text_is_an_alias_or_is_refused(text in any::<String>()) {
            if let Ok(parsed) = netrom::Alias::try_from(&alias(&text)) {
                prop_assert_eq!(netrom::Alias::try_from(&v1::netrom::Alias::from(parsed)), Ok(parsed));
            }
        }

        #[test]
        fn an_x121_address_crosses_and_comes_back(dnic in "[0-9]{4}", number in "[0-9]{6}") {
            let address = rose::Address::try_from(&x121(&dnic, &number)).unwrap();
            prop_assert_eq!(v1::rose::Address::from(address), x121(&dnic, &number));
        }

        #[test]
        fn any_dnic_and_number_are_an_address_or_are_refused(dnic in any::<String>(), number in any::<String>()) {
            if let Ok(address) = rose::Address::try_from(&x121(&dnic, &number)) {
                prop_assert_eq!(v1::rose::Address::from(address), x121(&dnic, &number));
            }
        }

        #[test]
        fn a_ham64_address_crosses_and_comes_back(text in "[A-Za-z0-9/-]{1,12}") {
            let address = arngll::Address::try_from(&ham64(&text)).unwrap();
            prop_assert_eq!(v1::arngll::Address::from(address), ham64(&text.to_ascii_uppercase()));
        }

        #[test]
        fn any_text_is_a_ham64_address_or_is_refused(text in any::<String>()) {
            if let Ok(address) = arngll::Address::try_from(&ham64(&text)) {
                prop_assert_eq!(arngll::Address::try_from(&v1::arngll::Address::from(address)), Ok(address));
            }
        }

        #[test]
        fn a_pid_is_a_clients_exactly_when_it_is_a_byte_the_implementation_does_not_own(pid in 0u32..512) {
            let client = ClientPid::try_from(pid);
            prop_assert_eq!(client.is_ok(), pid < 256 && !owned(pid));
            if let Ok(client) = client {
                prop_assert_eq!(u32::from(client), pid);
            }
        }
    }
}
