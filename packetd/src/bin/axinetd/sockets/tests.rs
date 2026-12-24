// SPDX-License-Identifier: ISC

use super::*;

const IPV4: io::Result<&str> = Ok("the IPv4 socket");
const IPV6: io::Result<&str> = Ok("the IPv6 socket");

fn failed(errno: Errno) -> io::Result<&'static str> {
    Err(errno.into())
}

fn refusal(ipv4: io::Result<&str>, ipv6: io::Result<&str>) -> io::ErrorKind {
    usable(ipv4, ipv6).unwrap_err().kind()
}

#[test]
fn both_sockets_are_used_when_both_families_open() {
    let opened = usable(IPV4, IPV6).unwrap();
    assert_eq!(opened.sockets, ["the IPv4 socket", "the IPv6 socket"]);
    assert_eq!(opened.families, Families::Both);
    assert_eq!(opened.families.missing(), None);
}

#[test]
fn the_ipv4_socket_is_used_alone_when_the_machine_makes_no_ipv6_socket() {
    let opened = usable(IPV4, failed(Errno::AFNOSUPPORT)).unwrap();
    assert_eq!(opened.sockets, ["the IPv4 socket"]);
    assert_eq!(opened.families, Families::V4);
    assert_eq!(opened.families.missing(), Some("IPv6"));
}

#[test]
fn the_ipv4_socket_is_used_alone_when_the_machine_has_no_ipv6_address_to_bind() {
    let opened = usable(IPV4, failed(Errno::ADDRNOTAVAIL)).unwrap();
    assert_eq!(opened.sockets, ["the IPv4 socket"]);
    assert_eq!(opened.families, Families::V4);
}

#[test]
fn the_ipv6_socket_is_used_alone_when_the_machine_has_no_ipv4() {
    let opened = usable(failed(Errno::AFNOSUPPORT), IPV6).unwrap();
    assert_eq!(opened.sockets, ["the IPv6 socket"]);
    assert_eq!(opened.families, Families::V6);
    assert_eq!(opened.families.missing(), Some("IPv4"));
}

#[test]
fn a_machine_with_neither_family_is_an_error() {
    let refused = usable(failed(Errno::AFNOSUPPORT), failed(Errno::ADDRNOTAVAIL)).unwrap_err();
    assert_eq!(refused.to_string(), "this machine has neither IPv4 nor IPv6");
}

#[test]
fn a_port_that_is_taken_in_either_family_is_an_error() {
    assert_eq!(refusal(IPV4, failed(Errno::ADDRINUSE)), io::ErrorKind::AddrInUse);
    assert_eq!(refusal(failed(Errno::ADDRINUSE), IPV6), io::ErrorKind::AddrInUse);
}

#[test]
fn permission_that_is_refused_in_either_family_is_an_error() {
    assert_eq!(refusal(IPV4, failed(Errno::ACCESS)), io::ErrorKind::PermissionDenied);
    assert_eq!(refusal(failed(Errno::ACCESS), IPV6), io::ErrorKind::PermissionDenied);
}

#[test]
fn the_error_of_the_family_the_machine_has_is_the_one_reported() {
    let (taken, absent) = (Errno::ADDRINUSE, Errno::AFNOSUPPORT);
    assert_eq!(refusal(failed(taken), failed(absent)), io::ErrorKind::AddrInUse);
    assert_eq!(refusal(failed(absent), failed(taken)), io::ErrorKind::AddrInUse);
}
