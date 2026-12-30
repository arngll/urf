// SPDX-License-Identifier: ISC

use libc::{c_char, c_int, sa_family_t, sockaddr_un, socklen_t};
use proptest::prelude::*;
use rax25_wire::{Family, Kind, Name};

use super::Owner;

const FAMILY_LENGTH: usize = 2;
const PATH_ROOM: usize = 108;

fn address(family: c_int, path: &[u8]) -> sockaddr_un {
    let mut sun_path = [0; PATH_ROOM];
    for (slot, octet) in sun_path.iter_mut().zip(path) {
        *slot = *octet as c_char;
    }
    sockaddr_un { sun_family: family as sa_family_t, sun_path }
}

fn owner(path: &[u8]) -> Owner {
    let length = (FAMILY_LENGTH + path.len()) as socklen_t;
    Owner::named(&address(libc::AF_UNIX, path), length)
}

fn any_name() -> impl Strategy<Value = Name> {
    let family = prop_oneof![
        Just(Family::Ax25),
        Just(Family::Netrom),
        Just(Family::Rose),
        Just(Family::Packet),
    ];
    let kind = prop_oneof![
        Just(Kind::Seqpacket),
        Just(Kind::Stream),
        Just(Kind::Dgram),
        Just(Kind::Raw),
        Just(Kind::Packet)
    ];
    (family, kind, any::<u64>()).prop_map(|(family, kind, cookie)| Name { family, kind, cookie })
}

#[test]
fn a_socket_with_one_of_lsockemuds_abstract_names_is_ours() {
    let name = Name { family: Family::Ax25, kind: Kind::Seqpacket, cookie: 0x1f };
    assert_eq!(owner(b"\0rax25/ax25/seqpacket/1f"), Owner::Ours(name));
    let name = Name { family: Family::Packet, kind: Kind::Dgram, cookie: 0 };
    assert_eq!(owner(b"\0rax25/packet/dgram/0"), Owner::Ours(name));
}

#[test]
fn a_socket_without_a_name_is_the_kernels() {
    assert_eq!(owner(b""), Owner::Kernel);
    assert_eq!(Owner::named(&address(libc::AF_UNIX, b""), 0), Owner::Kernel);
}

#[test]
fn a_socket_bound_to_a_path_is_the_kernels_even_when_the_path_reads_as_a_name() {
    assert_eq!(owner(b"/run/dbus/system_bus_socket\0"), Owner::Kernel);
    assert_eq!(owner(b"rax25/ax25/seqpacket/1f"), Owner::Kernel);
}

#[test]
fn a_socket_with_another_programs_abstract_name_is_the_kernels() {
    assert_eq!(owner(b"\0"), Owner::Kernel);
    assert_eq!(owner(b"\0/tmp/.X11-unix/X0"), Owner::Kernel);
    assert_eq!(owner(b"\0rax25/ax25/seqpacket"), Owner::Kernel);
}

#[test]
fn a_socket_of_another_family_is_the_kernels_whatever_follows_the_family() {
    let path = b"\0rax25/ax25/seqpacket/1f";
    let length = (FAMILY_LENGTH + path.len()) as socklen_t;
    assert_eq!(Owner::named(&address(libc::AF_INET, path), length), Owner::Kernel);
}

#[test]
fn the_name_ends_where_the_length_says() {
    let written = address(libc::AF_UNIX, b"\0rax25/ax25/seqpacket/1f");
    let name = Name { family: Family::Ax25, kind: Kind::Seqpacket, cookie: 1 };
    assert_eq!(Owner::named(&written, 25), Owner::Ours(name));
    assert_eq!(Owner::named(&written, 27), Owner::Kernel);
}

#[test]
fn a_length_past_the_end_of_the_address_is_the_kernels() {
    let written = address(libc::AF_UNIX, b"\0rax25/ax25/seqpacket/1f");
    assert_eq!(Owner::named(&written, 111), Owner::Kernel);
    assert_eq!(Owner::named(&written, socklen_t::MAX), Owner::Kernel);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_socket_lsockemud_named_is_ours_under_that_name(name in any_name()) {
        prop_assert_eq!(owner(format!("\0{name}").as_bytes()), Owner::Ours(name));
    }

    #[test]
    fn a_socket_with_any_octets_for_a_name_is_the_kernels_or_ours_under_the_name_they_write(
        family in prop_oneof![Just(libc::AF_UNIX), Just(libc::AF_INET)],
        path in prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..=PATH_ROOM),
            "\0?rax25/(ax25|rose|x25)/(raw|dgram|stream)/[0-9a-fA-F]{0,17}"
                .prop_map(String::into_bytes),
        ],
        length in prop_oneof![0..128u32, any::<socklen_t>()],
    ) {
        if let Owner::Ours(name) = Owner::named(&address(family, &path), length) {
            prop_assert_eq!(family, libc::AF_UNIX);
            let written = format!("\0{name}");
            prop_assert_eq!(written.len() + FAMILY_LENGTH, length as usize);
            prop_assert_eq!(&path[..written.len()], written.as_bytes());
        }
    }
}
