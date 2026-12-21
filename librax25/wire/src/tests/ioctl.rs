// SPDX-License-Identifier: ISC

use crate::Family;
use crate::ioctl::{INTERFACE, Shape, changes_interface, shape};

const NOTHING: Option<Shape> = Some(Shape { copied_in: 0, copied_out: 0 });

const OURS: [Family; 4] = [Family::Ax25, Family::Netrom, Family::Rose, Family::Packet];

fn copied_in(size: usize) -> Shape {
    Shape { copied_in: size, copied_out: 0 }
}

fn copied_out(size: usize) -> Shape {
    Shape { copied_in: 0, copied_out: size }
}

fn assert_shapes(family: Family, cases: &[(u64, Option<Shape>)]) {
    for &(request, expected) in cases {
        assert_eq!(shape(Some(family), request), expected, "{family} {request:#x}");
    }
}

#[test]
fn an_interface_request_carries_an_ifreq_each_way_on_any_socket() {
    let both = Some(Shape { copied_in: 40, copied_out: 40 });
    let families =
        [None, Some(Family::Ax25), Some(Family::Netrom), Some(Family::Rose), Some(Family::Packet)];
    for family in families {
        for request in [0x8927, 0x8913, 0x8933, 0x8910, 0x8921] {
            assert_eq!(shape(family, request), both, "{family:?} {request:#x}");
        }
    }
}

#[test]
fn a_change_to_an_interface_carries_an_ifreq_each_way_on_any_socket() {
    let both = Some(Shape { copied_in: 40, copied_out: 40 });
    let families =
        [None, Some(Family::Ax25), Some(Family::Netrom), Some(Family::Rose), Some(Family::Packet)];
    for family in families {
        for request in [0x8916, 0x8924, 0x8922, 0x8914] {
            assert_eq!(shape(family, request), both, "{family:?} {request:#x}");
        }
    }
}

#[test]
fn siocsifaddr_siocsifhwaddr_siocsifmtu_and_siocsifflags_change_an_interface_and_no_other_does() {
    let changes = [0x8916, 0x8924, 0x8922, 0x8914];
    assert_eq!(changes.map(changes_interface), [true; 4]);
    let others = [0x8915, 0x8927, 0x8921, 0x8913, 0x8933, 0x8910, 0x890b, 0x89e2];
    assert_eq!(others.map(changes_interface), [false; 8]);
}

#[test]
fn the_interface_shape_is_an_ifreq_each_way() {
    assert_eq!(INTERFACE, Shape { copied_in: 40, copied_out: 40 });
}

#[test]
fn the_queue_and_timestamp_requests_have_no_shape_on_any_socket_of_ours() {
    for family in OURS {
        assert_shapes(family, &[(0x5411, None), (0x541b, None), (0x8906, None)]);
    }
}

#[test]
fn the_ax25_requests_carry_their_structures() {
    assert_shapes(
        Family::Ax25,
        &[
            (0x89ed, Some(copied_out(76))),
            (0x89e9, Some(copied_out(52))),
            (0x89e0, Some(copied_in(16))),
            (0x89e1, Some(copied_in(16))),
            (0x89e2, Some(copied_in(16))),
            (0x89e3, Some(copied_in(8))),
            (0x89e7, Some(copied_in(24))),
            (0x89e8, Some(copied_in(104))),
            (0x89ea, Some(copied_in(14))),
            (0x89eb, Some(copied_in(14))),
            (0x890b, Some(copied_in(71))),
            (0x890c, Some(copied_in(71))),
        ],
    );
}

#[test]
fn the_netrom_requests_carry_their_structures() {
    assert_shapes(
        Family::Netrom,
        &[(0x890b, Some(copied_in(112))), (0x890c, Some(copied_in(112))), (0x89e2, NOTHING)],
    );
}

#[test]
fn the_rose_requests_carry_their_structures() {
    assert_shapes(
        Family::Rose,
        &[
            (0x890b, Some(copied_in(88))),
            (0x890c, Some(copied_in(88))),
            (0x89e0, Some(copied_out(2))),
            (0x89e1, Some(copied_in(2))),
            (0x89e2, Some(copied_in(7))),
            (0x89e3, NOTHING),
            (0x89e4, NOTHING),
            (0x89e5, Some(copied_out(7))),
        ],
    );
}

#[test]
fn siocrsgfacilities_has_no_shape_since_the_kernel_never_answered_it() {
    assert_shapes(Family::Rose, &[(0x89e6, None)]);
}

#[test]
fn a_protocol_private_request_means_what_the_family_says() {
    assert_shapes(Family::Ax25, &[(0x89e0, Some(copied_in(16))), (0x89e2, Some(copied_in(16)))]);
    assert_shapes(Family::Netrom, &[(0x89e0, None), (0x89e2, NOTHING)]);
    assert_shapes(Family::Rose, &[(0x89e0, Some(copied_out(2))), (0x89e2, Some(copied_in(7)))]);
    assert_shapes(Family::Packet, &[(0x89e0, None), (0x89e2, None)]);
}

#[test]
fn a_socket_not_ours_has_shapes_for_the_interface_requests_alone() {
    for request in [0x5411, 0x541b, 0x8906, 0x890b, 0x890c, 0x89e0, 0x89ed] {
        assert_eq!(shape(None, request), None, "{request:#x}");
    }
}

#[test]
fn a_packet_socket_has_no_routes() {
    assert_shapes(Family::Packet, &[(0x890b, None), (0x890c, None)]);
}

#[test]
fn a_request_not_named_has_no_shape() {
    for family in OURS {
        for request in [0x89ec, 0x89ef, 0x8912, 0x8915, 0x5421, 0, u64::MAX] {
            assert_eq!(shape(Some(family), request), None, "{family} {request:#x}");
        }
    }
    assert_shapes(Family::Ax25, &[(0x89e4, None), (0x89e5, None), (0x89e6, None)]);
}
