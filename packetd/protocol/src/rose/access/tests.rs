// SPDX-License-Identifier: MIT

use super::*;

fn id(call: &str) -> station::Id {
    station::Id::try_from(call).expect("a station")
}

fn ids(calls: &[&str]) -> Vec<station::Id> {
    calls.iter().map(|call| id(call)).collect()
}

fn address(digits: &str) -> RoseAddress {
    RoseAddress::parse_str(digits).expect("an address")
}

const HOME: &str = "3100555001";

/// What `fields` call, at a switch at [`HOME`]: the address, and the
/// digipeaters on the called side.
fn called(fields: &[&str]) -> Result<(RoseAddress, Vec<station::Id>), Error> {
    Access::parse(&ids(fields)).map(|access| (access.address(address(HOME)), access.digis))
}

#[test]
fn a_field_of_digits_is_an_address_field_whatever_its_ssid() {
    assert!(is_address_field(&id("617385")));
    assert!(is_address_field(&id("3020")));
    assert!(is_address_field(&id("617385-1")));
    assert!(!is_address_field(&id("N7LEM")));
    assert!(!is_address_field(&id("61738A")));
}

#[test]
fn a_national_field_is_at_this_switchs_dnic() {
    assert_eq!(called(&["201478"]), Ok((address("3100201478"), vec![])));
}

#[test]
fn a_dnic_field_before_the_national_field_is_merged_into_the_address() {
    assert_eq!(
        called(&["3020", "617385"]),
        Ok((address("3020617385"), vec![]))
    );
}

#[test]
fn the_fields_after_the_address_are_the_called_sides_digipeaters() {
    assert_eq!(
        called(&["3020", "617385", "VE7XX", "VE7YY-2"]),
        Ok((address("3020617385"), ids(&["VE7XX", "VE7YY-2"])))
    );
    assert_eq!(
        called(&["201478", "VE7XX"]),
        Ok((address("3100201478"), ids(&["VE7XX"])))
    );
}

#[test]
fn fields_that_are_not_an_address_are_refused() {
    for fields in [
        &[][..],
        &["12"],
        &["617385-1"],
        &["3020"],
        &["3020", "6173"],
        &["30201", "617385"],
        &["3020-1", "617385"],
        &["N7LEM"],
    ] {
        assert_eq!(called(fields), Err(Error::NoAddress), "{fields:?}");
    }
}

#[test]
fn an_address_at_this_dnic_is_written_as_its_national_field_alone() {
    assert_eq!(
        fields(address("3100201478"), address(HOME)),
        ids(&["201478"])
    );
}

#[test]
fn an_address_at_another_dnic_is_written_with_its_dnic_field_first() {
    assert_eq!(
        fields(address("3020617385"), address(HOME)),
        ids(&["3020", "617385"])
    );
}

#[test]
fn the_fields_written_for_an_address_parse_back_to_it() {
    for digits in ["3100201478", "3020617385", "0000000000"] {
        let written = fields(address(digits), address(HOME));
        assert_eq!(
            Access::parse(&written).map(|access| access.address(address(HOME))),
            Ok(address(digits))
        );
    }
}
