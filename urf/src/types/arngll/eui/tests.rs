// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;
use crate::types::arngll::Group;

fn ham(callsign: &str) -> HamAddr {
    HamAddr::try_from_callsign(callsign).unwrap()
}

fn eui48(octets: [u8; 6]) -> Eui48 {
    Eui48::from(octets)
}

fn eui64(octets: [u8; 8]) -> Eui64 {
    Eui64::from(octets)
}

#[test]
fn a_callsign_of_eight_or_fewer_has_both_forms_the_longer_padded() {
    assert_eq!(ham("N6DRC").eui48(), Some(eui48([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00])));
    assert_eq!(ham("N6DRC").eui64(), Some(eui64([0x02, 0x5C, 0xAC, 0xFF, 0xFE, 0x70, 0xF8, 0x00])));
    assert_eq!(ham("N6DRC^M2").eui48(), Some(eui48([0xCA, 0x5C, 0xAC, 0x71, 0x1F, 0x55])));
    assert_eq!(
        ham("N6DRC^M2").eui64(),
        Some(eui64([0xCA, 0x5C, 0xAC, 0xFF, 0xFE, 0x71, 0x1F, 0x55]))
    );
    assert_eq!(ham("KJ6QOH/P").eui48(), Some(eui48([0xC2, 0x46, 0x71, 0x6C, 0xA0, 0xE9])));
    assert_eq!(
        ham("KJ6QOH/P").eui64(),
        Some(eui64([0xC2, 0x46, 0x71, 0xFF, 0xFE, 0x6C, 0xA0, 0xE9]))
    );
    assert_eq!(ham("D9K").eui48(), Some(eui48([0x02, 0x1E, 0xAB, 0x00, 0x00, 0x00])));
    assert_eq!(ham("D9K").eui64(), Some(eui64([0x02, 0x1E, 0xAB, 0xFF, 0xFE, 0x00, 0x00, 0x00])));
    assert_eq!(ham("NA1SS").eui48(), Some(eui48([0x02, 0x57, 0xC4, 0x79, 0xB8, 0x00])));
    assert_eq!(ham("NA1SS").eui64(), Some(eui64([0x02, 0x57, 0xC4, 0xFF, 0xFE, 0x79, 0xB8, 0x00])));
}

#[test]
fn nine_characters_ending_one_to_four_fit_the_shorter_form() {
    assert_eq!(ham("KJ6QOH-23").eui48(), Some(eui48([0x22, 0x46, 0x71, 0x6C, 0xA0, 0xF2])));
    assert_eq!(
        ham("KJ6QOH-23").eui64(),
        Some(eui64([0x22, 0x46, 0x71, 0xFF, 0xFE, 0x6C, 0xA0, 0xF2]))
    );
}

#[test]
fn other_nine_characters_and_up_to_eleven_have_only_the_longer_form() {
    assert_eq!(ham("KJ6QOH-2X").eui48(), None);
    assert_eq!(
        ham("KJ6QOH-2X").eui64(),
        Some(eui64([0x02, 0x46, 0x71, 0x6C, 0xA0, 0xF2, 0x20, 0x00]))
    );
    assert_eq!(ham("KJ6QOH-99").eui48(), None);
    assert_eq!(
        ham("KJ6QOH-99").eui64(),
        Some(eui64([0x02, 0x46, 0x71, 0x6C, 0xA0, 0xF3, 0x44, 0x00]))
    );
    assert_eq!(ham("VI2BMARC50").eui48(), None);
    assert_eq!(
        ham("VI2BMARC50").eui64(),
        Some(eui64([0xC2, 0x8B, 0x05, 0x0E, 0x89, 0x71, 0x18, 0xA8]))
    );
}

#[test]
fn twelve_characters_have_a_form_only_ending_one_to_four() {
    assert_eq!(
        ham("VI2BMARC50-1").eui64(),
        Some(eui64([0xBA, 0x8B, 0x05, 0x0E, 0x89, 0x71, 0x18, 0xAE]))
    );
    assert_eq!(ham("VI2BMARC50-X").eui64(), None);
    let three = Eui64::from([0xCA, 0x8B, 0x05, 0x0E, 0x89, 0x71, 0x18, 0xAE]);
    assert_eq!(ham("VI2BMARC50-3").eui64(), Some(three));
    assert_eq!(three.ham_addr(), Some(ham("VI2BMARC50-3")));
    assert_eq!(ham("VI2BMARC50-1").eui48(), None);
}

#[test]
fn a_special_address_has_no_form() {
    assert_eq!(HamAddr::BROADCAST.eui48(), None);
    assert_eq!(HamAddr::BROADCAST.eui64(), None);
    let all_nodes = HamAddr::from(Group::Ipv6([0x01, 0, 0, 0, 0, 0, 0]));
    assert_eq!(all_nodes.eui64(), None);
}

#[test]
fn a_form_reads_back_as_its_callsign() {
    for callsign in ["N6DRC", "N6DRC^M2", "KJ6QOH/P", "KJ6QOH-23", "D9K", "NA1SS"] {
        let address = ham(callsign);
        assert_eq!(address.eui48().unwrap().ham_addr(), Some(address));
        assert_eq!(address.eui64().unwrap().ham_addr(), Some(address));
    }
    for callsign in ["KJ6QOH-2X", "KJ6QOH-99", "VI2BMARC50", "VI2BMARC50-1"] {
        let address = ham(callsign);
        assert_eq!(address.eui64().unwrap().ham_addr(), Some(address));
    }
}

#[test]
fn octets_that_are_no_form_read_as_no_address() {
    assert_eq!(Eui48::from([0x00, 0x5C, 0xAC, 0x70, 0xF8, 0x00]).ham_addr(), None);
    assert_eq!(Eui48::from([0x02, 0x00, 0x00, 0x70, 0xF8, 0x00]).ham_addr(), None);
    assert_eq!(Eui48::from([0x02, 0xFA, 0x01, 0x00, 0x00, 0x00]).ham_addr(), None);
    assert_eq!(Eui64::from([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00, 0x00, 0x00]).ham_addr(), None);
    assert_eq!(Eui64::from([0x02, 0x06, 0x41, 0x00, 0x00, 0x06, 0x40, 0x00]).ham_addr(), None);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_callsign_of_eight_or_fewer_reads_back_from_its_eui48_padded_in_its_eui64(
        callsign in "[A-Z0-9/-]{1,8}|[A-Z0-9/-]{8}[1-4]",
    ) {
        let address = ham(&callsign);
        let short = address.eui48().unwrap();
        prop_assert_eq!(short.ham_addr(), Some(address));
        let [a, b, c, d, e, f] = short.octets();
        prop_assert_eq!(address.eui64(), Some(eui64([a, b, c, 0xFF, 0xFE, d, e, f])));
    }

    #[test]
    fn a_callsign_with_a_form_reads_back_from_its_eui64(
        callsign in "[A-Z0-9/-]{1,11}|[A-Z0-9/-]{11}[1-4]",
    ) {
        let address = ham(&callsign);
        prop_assert_eq!(address.eui64().unwrap().ham_addr(), Some(address));
    }

    #[test]
    fn twelve_characters_not_ending_one_to_four_have_no_form(
        callsign in "[A-Z0-9/-]{11}[A-Z05-9/-]",
    ) {
        prop_assert_eq!(ham(&callsign).eui64(), None);
        prop_assert_eq!(ham(&callsign).eui48(), None);
    }

    #[test]
    fn any_octets_are_a_form_or_are_refused(six in any::<[u8; 6]>(), eight in any::<[u8; 8]>()) {
        if let Some(address) = Eui48::from(six).ham_addr() {
            prop_assert_eq!(address.eui48(), Some(eui48(six)));
        }
        if let Some(address) = Eui64::from(eight).ham_addr() {
            prop_assert_eq!(address.eui64(), Some(eui64(eight)));
        }
    }
}
