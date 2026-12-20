// SPDX-License-Identifier: ISC

use rax25_wire::{Call, Family, Kind, Reply, Request};

use crate::program::{Linking, Program};
use crate::script::{Lsockemud, Socket};

const SIOCGIFNAME: u64 = 0x8910;
const SIOCGIFFLAGS: u64 = 0x8913;
const SIOCGIFHWADDR: u64 = 0x8927;
const SIOCGIFINDEX: u64 = 0x8933;
const SIOCAX25GETINFO: u64 = 0x89ed;

const AX0_ADDRESS: [u8; 9] = [0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x62];

pub fn ifreq(name: &[u8], union: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; 40];
    bytes[..name.len()].copy_from_slice(name);
    bytes[16..16 + union.len()].copy_from_slice(union);
    bytes
}

fn interface(request: u64, argument: Vec<u8>) -> Request {
    Request::Interface { request, argument }
}

fn done_with(data: Vec<u8>) -> Reply {
    Reply::Done { result: 0, data }
}

#[test]
fn a_socket_ioctl_of_ours_is_forwarded_and_an_interface_the_kernel_lacks_is_asked_of_lsockemud() {
    let lsockemud = Lsockemud::new();
    let program = Program::build("ioctl.c", Linking::Linked).start(lsockemud.path(), &[]);
    let ours = Socket::new(Family::Ax25, Kind::Seqpacket);
    let made = Request::Socket { domain: 3, kind: 5, protocol: 0 };
    lsockemud.asked(made).alone().attaching(&done_with(Vec::new()), &ours.program);
    let info: Vec<u8> = (1..=19u32).flat_map(u32::to_le_bytes).collect();
    let get_info = Request::Call(Call::Ioctl { request: SIOCAX25GETINFO, argument: Vec::new() });
    lsockemud.asked(get_info).about(&ours.name).reply(&done_with(info));
    let flags = interface(SIOCGIFFLAGS, ifreq(b"ax0", &[]));
    lsockemud.asked(flags).alone().reply(&done_with(ifreq(b"ax0", &[0x43, 0x10])));
    let ax0 = interface(SIOCGIFHWADDR, ifreq(b"ax0", &[]));
    lsockemud.asked(ax0).alone().reply(&done_with(ifreq(b"ax0", &AX0_ADDRESS)));
    let ax9 = interface(SIOCGIFHWADDR, ifreq(b"ax9", &[]));
    lsockemud.asked(ax9).alone().reply(&Reply::Failed { errno: 19 });
    let expected = "socket(AF_AX25, SOCK_SEQPACKET, 0): descriptor EDOM\n\
                    ioctl(SIOCAX25GETINFO): 0 EDOM\n\
                    \x20 n2 1 2 t1 3 4 t2 5 6 t3 7 8 idle 9 10 state 11 queues 12 13\n\
                    \x20 vs 14 vr 15 va 16 vs_max 17 paclen 18 window 19\n\
                    ioctl(TIOCGWINSZ): -1 ENOTTY\n\
                    ioctl(SIOCGIFFLAGS, ax0): 0 EDOM\n\
                    \x20 flags: 0x1043\n\
                    socket(AF_INET, SOCK_DGRAM, 0): descriptor EDOM\n\
                    ioctl(SIOCGIFHWADDR, lo): 0 EDOM\n\
                    \x20 family: 772\n\
                    \x20 address: 00 00 00 00 00 00 00\n\
                    ioctl(SIOCGIFHWADDR, ax0): 0 EDOM\n\
                    \x20 family: 3\n\
                    \x20 address: 96 b4 64 b0 40 40 62\n\
                    ioctl(SIOCGIFHWADDR, ax9): -1 ENODEV\n\
                    \x20 family: 0\n\
                    \x20 address: 00 00 00 00 00 00 00\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn the_interface_name_functions_give_the_kernels_answer_or_lsockemuds() {
    let lsockemud = Lsockemud::new();
    let program = Program::build("interfaces.c", Linking::Linked).start(lsockemud.path(), &[]);
    let ax0_index = [0x00, 0x00, 0x58, 0x41];
    let rose0_index = [0x02, 0x00, 0x58, 0x41];
    let unknown_index = [0x09, 0x00, 0x58, 0x41];
    let ax0 = interface(SIOCGIFINDEX, ifreq(b"ax0", &[]));
    lsockemud.asked(ax0).alone().reply(&done_with(ifreq(b"ax0", &ax0_index)));
    let ax9 = interface(SIOCGIFINDEX, ifreq(b"ax9", &[]));
    lsockemud.asked(ax9).alone().reply(&Reply::Failed { errno: 19 });
    let rose0 = interface(SIOCGIFNAME, ifreq(b"", &rose0_index));
    lsockemud.asked(rose0).alone().reply(&done_with(ifreq(b"rose0", &rose0_index)));
    let unknown = interface(SIOCGIFNAME, ifreq(b"", &unknown_index));
    lsockemud.asked(unknown).alone().reply(&Reply::Failed { errno: 19 });
    let hardware = interface(SIOCGIFHWADDR, ifreq(b"ax0", &[]));
    lsockemud.asked(hardware).alone().reply(&done_with(ifreq(b"ax0", &AX0_ADDRESS)));
    let expected = "if_nametoindex(lo): 0x1 EDOM\n\
                    if_nametoindex(ax0): 0x41580000 EDOM\n\
                    if_nametoindex(ax9): 0 ENODEV\n\
                    if_indextoname(0x1): lo EDOM\n\
                    if_indextoname(0x41580002): rose0 EDOM\n\
                    if_indextoname(0x41580009): NULL ENXIO\n\
                    ioctl(SIOCGIFHWADDR, ax0): 0 EDOM\n\
                    \x20 family: 3\n\
                    \x20 address: 96 b4 64 b0 40 40 62\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn with_no_service_socket_an_interface_the_kernel_does_not_know_is_enodev() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let program = Program::build("interfaces.c", Linking::Linked).start(&missing, &[]);
    let expected = "if_nametoindex(lo): 0x1 EDOM\n\
                    if_nametoindex(ax0): 0 ENODEV\n\
                    if_nametoindex(ax9): 0 ENODEV\n\
                    if_indextoname(0x1): lo EDOM\n\
                    if_indextoname(0x41580002): NULL ENXIO\n\
                    if_indextoname(0x41580009): NULL ENXIO\n\
                    ioctl(SIOCGIFHWADDR, ax0): -1 ENODEV\n\
                    \x20 family: 0\n\
                    \x20 address: 00 00 00 00 00 00 00\n";
    assert_eq!(program.output(), expected);
}
