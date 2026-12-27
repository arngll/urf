// SPDX-License-Identifier: ISC

use super::Gateway;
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
fn a_gateway_that_has_no_bbs_carries_email_alone() {
    let gateway = Gateway { bbs: None };
    assert!(gateway.carries(&ann()));
    assert!(!gateway.carries(&station("VK2DOT", "AMPR.ORG")));
    assert!(!gateway.carries(&station("VK2DOT", "")));
}
