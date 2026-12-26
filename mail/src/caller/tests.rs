// SPDX-License-Identifier: ISC

use super::{Caller, NotProved};
use crate::message::Destination;
use crate::message::testing::station;

fn ann() -> Destination {
    Destination::Email("ann@example.org".parse().unwrap())
}

#[test]
fn a_caller_is_believed_over_the_air_and_from_the_internet_only_with_proof() {
    assert!(Caller::OverTheAir.is_believed());
    assert!(Caller::Proved.is_believed());
    assert!(!Caller::Unproved.is_believed());
}

#[test]
fn a_caller_from_the_internet_who_has_proved_nothing_may_not_send_mail_there() {
    assert_eq!(Caller::Unproved.may_send_to(&ann()), Err(NotProved));
    assert_eq!(
        NotProved.to_string(),
        "You have not proved who you are, so you may not send mail to the Internet"
    );
}

#[test]
fn a_caller_over_the_air_may_send_mail_to_the_internet() {
    assert_eq!(Caller::OverTheAir.may_send_to(&ann()), Ok(()));
}

#[test]
fn a_caller_who_has_proved_who_they_are_may_send_mail_to_the_internet() {
    assert_eq!(Caller::Proved.may_send_to(&ann()), Ok(()));
}

#[test]
fn a_caller_who_has_proved_nothing_may_send_mail_to_a_station() {
    assert_eq!(Caller::Unproved.may_send_to(&station("W1AW", "KZ2X")), Ok(()));
}
