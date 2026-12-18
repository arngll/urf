// SPDX-License-Identifier: ISC

use std::net::{Ipv4Addr, Ipv6Addr};

use urf::types::ip::Membership;

use super::*;

const MDNS: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const SSDP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);

#[test]
fn a_join_adds_a_leave_removes_and_each_says_whether_the_groups_changed() {
    let mut groups = Groups::default();
    assert!(groups.heard(&[Membership::Join(MDNS), Membership::Join(SSDP)]));
    assert_eq!(groups.joined().collect::<Vec<_>>(), [MDNS, SSDP]);
    assert!(!groups.heard(&[Membership::Join(MDNS)]));
    assert!(groups.heard(&[Membership::Leave(MDNS)]));
    assert_eq!(groups.joined().collect::<Vec<_>>(), [SSDP]);
    assert!(!groups.heard(&[Membership::Leave(MDNS)]));
}

#[test]
fn ipv6_groups_are_held_alike() {
    let mdns: Ipv6Addr = "ff02::fb".parse().unwrap();
    let mut groups = Groups::default();
    assert!(groups.heard(&[Membership::Join(mdns)]));
    assert_eq!(groups.joined().collect::<Vec<_>>(), [mdns]);
    assert!(groups.heard(&[Membership::Leave(mdns)]));
    assert_eq!(groups.joined().count(), 0);
}
