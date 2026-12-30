// SPDX-License-Identifier: ISC

use libc::{c_int, c_ulong, ifreq};
use proptest::prelude::*;
use rax25_wire::ioctl::Shape;
use rax25_wire::{Family, Kind, Name, ReplyHead};

use super::{
    Choice, Target, choose, choose_on, frame_length, free_space, result_of, whole_entries,
};
use crate::errno::Errno;
use crate::owner::Owner;
use crate::service::Answer;

const FIONREAD: c_ulong = 0x541b;
const TIOCOUTQ: c_ulong = 0x5411;
const SIOCPROTOPRIVATE: c_ulong = 0x89e0;
const SIOCNRDECOBS: c_ulong = SIOCPROTOPRIVATE + 2;
const SIOCRSACCEPT: c_ulong = SIOCPROTOPRIVATE + 3;
const SIOCAX25GETINFO: c_ulong = SIOCPROTOPRIVATE + 13;
const CIRCUIT_FAMILIES: [Family; 3] = [Family::Ax25, Family::Netrom, Family::Rose];

fn ours(family: Family) -> Owner {
    let kind = if family == Family::Packet { Kind::Raw } else { Kind::Seqpacket };
    Owner::Ours(Name { family, kind, cookie: 1 })
}

fn done(result: i64, data_length: usize) -> Answer {
    Answer { reply: ReplyHead::Done { result }, data_length, attached: None }
}

#[test]
fn the_list_of_interfaces_is_asked_for_on_any_socket() {
    assert_eq!(choose(libc::SIOCGIFCONF), Choice::Made(Target::InterfaceList));
}

#[test]
fn what_an_interface_is_and_a_change_to_it_are_asked_for_on_any_socket() {
    let requests = [
        libc::SIOCGIFHWADDR,
        libc::SIOCGIFFLAGS,
        libc::SIOCGIFINDEX,
        libc::SIOCGIFNAME,
        libc::SIOCGIFMTU,
        libc::SIOCSIFHWADDR,
        libc::SIOCSIFMTU,
        libc::SIOCSIFFLAGS,
    ];
    for request in requests {
        assert_eq!(choose(request), Choice::Made(Target::Interface), "{request:#x}");
    }
}

#[test]
fn setting_an_interfaces_address_depends_on_the_sockets_domain() {
    assert_eq!(choose(libc::SIOCSIFADDR), Choice::NeedsDomain);
}

#[test]
fn a_request_that_lsockemuds_sockets_answer_depends_on_whose_the_socket_is() {
    let requests = [
        FIONREAD,
        TIOCOUTQ,
        libc::SIOCGIFADDR,
        libc::SIOCSIFMETRIC,
        libc::SIOCADDRT,
        SIOCNRDECOBS,
        SIOCRSACCEPT,
        SIOCAX25GETINFO,
    ];
    for request in requests {
        assert_eq!(choose(request), Choice::NeedsOwner, "{request:#x}");
    }
}

#[test]
fn any_other_request_is_the_kernels_whosever_the_socket_is() {
    for request in [libc::FIONBIO, libc::TCGETS, libc::SIOCGIFMAP, 0] {
        assert_eq!(choose(request), Choice::Made(Target::Kernel), "{request:#x}");
    }
}

#[test]
fn the_kernel_answers_every_request_on_a_socket_of_its_own() {
    for request in [FIONREAD, TIOCOUTQ, libc::SIOCGIFADDR, libc::SIOCSIFADDR, SIOCAX25GETINFO] {
        assert_eq!(choose_on(Owner::Kernel, request), Target::Kernel, "{request:#x}");
    }
}

#[test]
fn the_queues_of_a_socket_of_ours_are_measured_at_its_own_end() {
    for family in CIRCUIT_FAMILIES {
        assert_eq!(choose_on(ours(family), FIONREAD), Target::NextFrameLength, "{family}");
        assert_eq!(choose_on(ours(family), TIOCOUTQ), Target::SendBufferSpace, "{family}");
    }
}

#[test]
fn the_kernel_counts_the_octets_waiting_on_a_stream_and_the_rest_is_as_on_a_circuit_of_packets() {
    let info = Shape { copied_in: 0, copied_out: 76 };
    for family in CIRCUIT_FAMILIES {
        let stream = Owner::Ours(Name { family, kind: Kind::Stream, cookie: 1 });
        assert_eq!(choose_on(stream, FIONREAD), Target::Kernel, "{family}");
        assert_eq!(choose_on(stream, TIOCOUTQ), Target::SendBufferSpace, "{family}");
        assert_eq!(choose_on(stream, libc::SIOCGIFADDR), Target::Refused, "{family}");
    }
    let stream = Owner::Ours(Name { family: Family::Ax25, kind: Kind::Stream, cookie: 1 });
    assert_eq!(choose_on(stream, SIOCAX25GETINFO), Target::Ours(info));
}

#[test]
fn a_packet_socket_has_the_length_of_the_next_frame_and_leaves_the_rest_to_the_kernel() {
    let packet = ours(Family::Packet);
    assert_eq!(choose_on(packet, FIONREAD), Target::NextFrameLength);
    for request in [TIOCOUTQ, libc::SIOCGIFADDR, libc::SIOCSIFADDR, SIOCAX25GETINFO] {
        assert_eq!(choose_on(packet, request), Target::Kernel, "{request:#x}");
    }
}

#[test]
fn addresses_and_metrics_are_refused_on_a_socket_with_circuits() {
    let requests = [
        libc::SIOCGIFADDR,
        libc::SIOCSIFADDR,
        libc::SIOCGIFDSTADDR,
        libc::SIOCSIFNETMASK,
        libc::SIOCGIFMETRIC,
        libc::SIOCSIFMETRIC,
    ];
    for family in CIRCUIT_FAMILIES {
        for request in requests {
            assert_eq!(choose_on(ours(family), request), Target::Refused, "{family} {request:#x}");
        }
    }
}

#[test]
fn a_request_of_the_sockets_family_goes_to_lsockemud_with_its_shape() {
    let info = Shape { copied_in: 0, copied_out: 76 };
    assert_eq!(choose_on(ours(Family::Ax25), SIOCAX25GETINFO), Target::Ours(info));
    let nothing = Shape { copied_in: 0, copied_out: 0 };
    assert_eq!(choose_on(ours(Family::Netrom), SIOCNRDECOBS), Target::Ours(nothing));
    assert_eq!(choose_on(ours(Family::Rose), SIOCRSACCEPT), Target::Ours(nothing));
}

#[test]
fn a_request_of_another_family_is_the_kernels_to_refuse() {
    assert_eq!(choose_on(ours(Family::Netrom), SIOCAX25GETINFO), Target::Kernel);
    assert_eq!(choose_on(ours(Family::Rose), SIOCAX25GETINFO), Target::Kernel);
    assert_eq!(choose_on(ours(Family::Netrom), SIOCRSACCEPT), Target::Kernel);
}

#[test]
fn the_next_frame_is_as_long_as_the_peek_says() {
    assert_eq!(frame_length(Ok(256)), Ok(256));
    assert_eq!(frame_length(Ok(0)), Ok(0));
}

#[test]
fn no_frame_waiting_is_a_length_of_zero_and_any_other_error_is_the_calls() {
    assert_eq!(frame_length(Err(Errno(libc::EAGAIN))), Ok(0));
    assert_eq!(frame_length(Err(Errno(libc::EINTR))), Err(Errno(libc::EINTR)));
    assert_eq!(frame_length(Err(Errno(libc::ENOTCONN))), Err(Errno(libc::ENOTCONN)));
}

#[test]
fn the_space_to_send_in_is_the_buffer_less_what_is_unsent_and_never_negative() {
    assert_eq!(free_space(212_992, 0), 212_992);
    assert_eq!(free_space(212_992, 2_304), 210_688);
    assert_eq!(free_space(2_304, 2_304), 0);
    assert_eq!(free_space(2_304, 4_608), 0);
}

#[test]
fn our_interfaces_have_the_whole_entries_left_after_the_kernels() {
    assert_eq!(whole_entries(400, 80), 320);
    assert_eq!(whole_entries(120, 80), 40);
    assert_eq!(whole_entries(119, 80), 0);
    assert_eq!(whole_entries(159, 80), 40);
}

#[test]
fn our_interfaces_have_no_room_when_the_kernels_took_it_or_there_was_none() {
    assert_eq!(whole_entries(80, 80), 0);
    assert_eq!(whole_entries(0, 0), 0);
    assert_eq!(whole_entries(-1, 0), 0);
}

#[test]
fn a_request_returns_the_replys_result_with_as_much_data_as_it_has_room_for() {
    let shape = Shape { copied_in: 0, copied_out: 76 };
    assert_eq!(result_of(&done(0, 76), shape), Ok(0));
    assert_eq!(result_of(&done(3, 0), shape), Ok(3));
}

#[test]
fn more_data_than_a_request_has_room_for_is_a_protocol_error() {
    let shape = Shape { copied_in: 0, copied_out: 76 };
    assert_eq!(result_of(&done(0, 77), shape), Err(Errno(libc::EPROTO)));
}

#[test]
fn a_request_fails_as_the_reply_says() {
    let shape = Shape { copied_in: 40, copied_out: 40 };
    let reply = ReplyHead::Failed { errno: libc::ENODEV };
    let failed = Answer { reply, data_length: 0, attached: None };
    assert_eq!(result_of(&failed, shape), Err(Errno(libc::ENODEV)));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn the_room_for_our_interfaces_is_whole_entries_within_what_the_kernel_left(
        (given, kernels) in (-64..4096 as c_int).prop_flat_map(|given| (Just(given), 0..=given.max(0))),
    ) {
        let room = whole_entries(given, kernels);
        let left = (given - kernels).max(0) as usize;
        prop_assert_eq!(room % size_of::<ifreq>(), 0);
        prop_assert!(room <= left && left < room + size_of::<ifreq>());
    }

    #[test]
    fn a_packet_sockets_requests_are_measured_or_the_kernels(request in any::<c_ulong>()) {
        prop_assume!(request != FIONREAD);
        prop_assert_eq!(choose_on(ours(Family::Packet), request), Target::Kernel);
    }
}
