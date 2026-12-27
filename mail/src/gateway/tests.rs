// SPDX-License-Identifier: ISC

use super::Gateway;
use crate::caller::{Caller, NotProved};
use crate::message::testing::station;
use crate::message::{At, Destination};

fn ann() -> Destination {
    Destination::Email("ann@example.org".parse().unwrap())
}

#[test]
fn a_gateway_carries_email_and_the_mail_for_its_bbs() {
    let gateway = Gateway { bbs: At::new("ampr.org") };
    assert!(gateway.carries(&ann()));
    assert!(gateway.carries(&station("VK2DOT", "AMPR.ORG")));
    assert!(!gateway.carries(&station("VK2DOT", "GB7XYZ")));
    assert!(!gateway.carries(&station("VK2DOT", "")));
}

#[test]
fn a_gateway_admits_an_unproved_callers_mail_only_when_it_does_not_carry_it() {
    let gateway = Gateway { bbs: At::new("ampr.org") };
    let elsewhere = station("VK2DOT", "GB7XYZ");
    assert_eq!(gateway.admits(Caller::Unproved, &ann()), Err(NotProved));
    assert_eq!(gateway.admits(Caller::Unproved, &station("VK2DOT", "AMPR.ORG")), Err(NotProved));
    assert_eq!(gateway.admits(Caller::Unproved, &elsewhere), Ok(()));
    for believed in [Caller::Proved, Caller::OverTheAir] {
        assert_eq!(gateway.admits(believed, &ann()), Ok(()));
    }
}

#[test]
fn a_gateway_that_has_no_bbs_carries_email_alone() {
    let gateway = Gateway { bbs: None };
    assert!(gateway.carries(&ann()));
    assert!(!gateway.carries(&station("VK2DOT", "AMPR.ORG")));
    assert!(!gateway.carries(&station("VK2DOT", "")));
}
