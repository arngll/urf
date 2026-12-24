// SPDX-License-Identifier: ISC

use std::path::Path;

use rax25_testkit::program::Linking;
use rax25_testkit::script::{Lsockemud, Socket};
use rax25_wire::{Call, Family, Kind, Reply, Request};

use crate::librax25::programs::SOURCES;

const SIOCGIFNAME: u64 = 0x8910;
const SIOCGIFCONF: u64 = 0x8912;
const SIOCGIFFLAGS: u64 = 0x8913;
const SIOCGIFHWADDR: u64 = 0x8927;
const SIOCGIFINDEX: u64 = 0x8933;
const SIOCSIFFLAGS: u64 = 0x8914;
const SIOCSIFADDR: u64 = 0x8916;
const SIOCSIFMTU: u64 = 0x8922;
const SIOCSIFHWADDR: u64 = 0x8924;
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
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("ioctl.c", Linking::Linked).start(lsockemud.path(), &[]);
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

const INET_ANY: [u8; 16] = [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

fn asked_for_its_interfaces(lsockemud: &Lsockemud) {
    let both = [ifreq(b"ax0", &INET_ANY), ifreq(b"rose0", &INET_ANY)].concat();
    lsockemud.asked(interface(SIOCGIFCONF, Vec::new())).alone().reply(&done_with(both));
}

fn lists_lsockemuds_interfaces(linking: Linking) {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("interface_list.c", linking).start(lsockemud.path(), &[]);
    for _ in 0..4 {
        asked_for_its_interfaces(&lsockemud);
    }
    let expected = "ioctl(SIOCGIFCONF, NULL): 0 EDOM\n\
                    \x20 after the kernel's: 2\n\
                    ioctl(SIOCGIFCONF): 0 EDOM\n\
                    \x20 after the kernel's: 2 and 0 octets\n\
                    \x20 first: lo\n\
                    \x20 ax0 family: 2 address: 0.0.0.0\n\
                    \x20 rose0 family: 2 address: 0.0.0.0\n\
                    \x20 past the end: aa\n\
                    ioctl(SIOCGIFCONF): 0 EDOM\n\
                    \x20 after the kernel's: 1 and 0 octets\n\
                    \x20 first: lo\n\
                    \x20 ax0 family: 2 address: 0.0.0.0\n\
                    \x20 past the end: aa\n\
                    ioctl(SIOCGIFCONF): 0 EDOM\n\
                    \x20 after the kernel's: 0 and 0 octets\n\
                    \x20 first: lo\n\
                    \x20 past the end: aa\n\
                    ioctl(SIOCGIFCONF, no argument): -1 EFAULT\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn siocgifconf_lists_lsockemuds_interfaces_after_the_kernels_as_far_as_the_buffer_has_room() {
    lists_lsockemuds_interfaces(Linking::Linked);
}

#[test]
fn siocgifconf_preloaded_lists_lsockemuds_interfaces_after_the_kernels() {
    lists_lsockemuds_interfaces(Linking::Preloaded);
}

#[test]
fn siocgifconf_linked_statically_lists_lsockemuds_interfaces_after_the_kernels() {
    lists_lsockemuds_interfaces(Linking::Static);
}

const KERNELS_ALONE: &str = "ioctl(SIOCGIFCONF, NULL): 0 EDOM\n\
                             \x20 after the kernel's: 0\n\
                             ioctl(SIOCGIFCONF): 0 EDOM\n\
                             \x20 after the kernel's: 0 and 0 octets\n\
                             \x20 first: lo\n\
                             \x20 past the end: aa\n\
                             ioctl(SIOCGIFCONF): 0 EDOM\n\
                             \x20 after the kernel's: 0 and 0 octets\n\
                             \x20 first: lo\n\
                             \x20 past the end: aa\n\
                             ioctl(SIOCGIFCONF): 0 EDOM\n\
                             \x20 after the kernel's: 0 and 0 octets\n\
                             \x20 first: lo\n\
                             \x20 past the end: aa\n\
                             ioctl(SIOCGIFCONF, no argument): -1 EFAULT\n";

#[test]
fn with_no_service_socket_siocgifconf_is_the_kernels_answer() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let program = SOURCES.build("interface_list.c", Linking::Linked).start(&missing, &[]);
    assert_eq!(program.output(), KERNELS_ALONE);
}

#[test]
fn without_librax25_siocgifconf_is_the_kernels_answer() {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("interface_list.c", Linking::NotLinked);
    assert_eq!(program.start(lsockemud.path(), &[]).output(), KERNELS_ALONE);
    lsockemud.heard_nothing();
}

#[test]
fn a_signal_while_lsockemud_is_asked_for_its_interfaces_does_not_leave_them_out() {
    let lsockemud = Lsockemud::listen();
    let mut program = SOURCES
        .build("interface_list.c", Linking::Linked)
        .start(lsockemud.path(), &[Path::new("signaled")]);
    let asked = lsockemud.asked(interface(SIOCGIFCONF, Vec::new())).alone();
    program.signal_asleep(libc::SIGUSR2);
    program.printed("  signaled\n");
    asked.reply(&done_with(ifreq(b"ax0", &INET_ANY)));
    let expected = "\x20 signaled\n\
                    ioctl(SIOCGIFCONF): 0 EDOM\n\
                    \x20 after the kernel's: 1 and 0 octets\n\
                    \x20 first: lo\n\
                    \x20 ax0 family: 2 address: 0.0.0.0\n\
                    \x20 past the end: aa\n";
    assert_eq!(program.output(), expected);
}

#[test]
fn a_signal_while_lsockemud_is_asked_about_an_interface_does_not_end_the_request() {
    let lsockemud = Lsockemud::listen();
    let mut program =
        SOURCES.build("interface_interrupted.c", Linking::Linked).start(lsockemud.path(), &[]);
    let hardware = interface(SIOCGIFHWADDR, ifreq(b"ax0", &[]));
    let asked = lsockemud.asked(hardware).alone();
    program.signal_asleep(libc::SIGUSR2);
    program.printed("  signaled\n");
    asked.reply(&done_with(ifreq(b"ax0", &AX0_ADDRESS)));
    let expected = "\x20 signaled\n\
                    ioctl(SIOCGIFHWADDR, ax0): 0 EDOM\n\
                    \x20 family: 3\n\
                    \x20 address: 96 b4 64 b0 40 40 62\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn a_change_to_an_interface_the_kernel_lacks_is_asked_of_lsockemud_and_one_it_has_is_the_kernels() {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("attach.c", Linking::Linked).start(lsockemud.path(), &[]);
    let rose0_address = [0x0e, 0x01, 0x31, 0x00, 0x12, 0x34, 0x56];
    let hardware = interface(SIOCSIFHWADDR, ifreq(b"rose0", &rose0_address));
    lsockemud.asked(hardware).alone().reply(&done_with(Vec::new()));
    let mtu = interface(SIOCSIFMTU, ifreq(b"rose0", &251i32.to_ne_bytes()));
    lsockemud.asked(mtu).alone().reply(&done_with(Vec::new()));
    let flags = interface(SIOCSIFFLAGS, ifreq(b"rose0", &[0xc1, 0x00]));
    lsockemud.asked(flags).alone().reply(&done_with(Vec::new()));
    let address = interface(SIOCSIFADDR, ifreq(b"rose0", &[2, 0, 0, 0, 44, 0, 0, 1]));
    lsockemud.asked(address).alone().reply(&Reply::Failed { errno: libc::EPERM });
    let ax9 = interface(SIOCSIFMTU, ifreq(b"ax9", &256i32.to_ne_bytes()));
    lsockemud.asked(ax9).alone().reply(&Reply::Failed { errno: libc::ENODEV });
    let expected = "socket(AF_INET, SOCK_DGRAM, 0): descriptor EDOM\n\
                    ioctl(SIOCSIFHWADDR, rose0): 0 EDOM\n\
                    ioctl(SIOCSIFMTU, rose0): 0 EDOM\n\
                    ioctl(SIOCSIFFLAGS, rose0): 0 EDOM\n\
                    ioctl(SIOCSIFADDR, rose0): -1 EPERM\n\
                    ioctl(SIOCSIFADDR, lo): -1 EPERM\n\
                    ioctl(SIOCSIFFLAGS, lo): -1 EPERM\n\
                    ioctl(SIOCSIFMTU, ax9): -1 ENODEV\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn a_request_about_an_address_or_metric_on_a_socket_of_ours_is_einval_and_lsockemud_is_not_asked() {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("interface_address.c", Linking::Linked);
    let program = program.start(lsockemud.path(), &[]);
    let sockets = [(3, Family::Ax25), (6, Family::Netrom), (11, Family::Rose)]
        .map(|(domain, family)| (domain, Socket::new(family, Kind::Seqpacket)));
    for (domain, ours) in &sockets {
        let made = Request::Socket { domain: *domain, kind: 5, protocol: 0 };
        lsockemud.asked(made).alone().attaching(&done_with(Vec::new()), &ours.program);
    }
    let refused = "\x20 ioctl(SIOCGIFADDR): -1 EINVAL\n\
                   \x20 ioctl(SIOCSIFADDR): -1 EINVAL\n\
                   \x20 ioctl(SIOCGIFDSTADDR): -1 EINVAL\n\
                   \x20 ioctl(SIOCSIFDSTADDR): -1 EINVAL\n\
                   \x20 ioctl(SIOCGIFBRDADDR): -1 EINVAL\n\
                   \x20 ioctl(SIOCSIFBRDADDR): -1 EINVAL\n\
                   \x20 ioctl(SIOCGIFNETMASK): -1 EINVAL\n\
                   \x20 ioctl(SIOCSIFNETMASK): -1 EINVAL\n\
                   \x20 ioctl(SIOCGIFMETRIC): -1 EINVAL\n\
                   \x20 ioctl(SIOCSIFMETRIC): -1 EINVAL\n";
    let expected = format!(
        "socket(AF_AX25, SOCK_SEQPACKET, 0): descriptor EDOM\n{refused}\
         socket(AF_NETROM, SOCK_SEQPACKET, 0): descriptor EDOM\n{refused}\
         socket(AF_ROSE, SOCK_SEQPACKET, 0): descriptor EDOM\n{refused}"
    );
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

fn ipv6_address(linking: Linking, arguments: &[&Path]) -> String {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("ipv6_address.c", linking);
    let output = program.start(lsockemud.path(), arguments).output();
    lsockemud.heard_nothing();
    output
}

const REFUSED: &str = "socket(AF_INET6, SOCK_DGRAM, 0): descriptor EDOM\n\
                       ioctl(SIOCSIFADDR, fd00::1): -1 EPERM\n";

#[test]
fn without_librax25_the_kernel_refuses_an_unprivileged_siocsifaddr_on_an_ipv6_socket() {
    assert_eq!(ipv6_address(Linking::NotLinked, &[]), REFUSED);
}

#[test]
fn siocsifaddr_on_an_ipv6_socket_is_the_kernels_and_no_more_than_its_in6_ifreq_is_read() {
    assert_eq!(ipv6_address(Linking::Preloaded, &[]), REFUSED);
}

const ADDED: &str = "unshare: 0 EDOM\n\
                     socket(AF_INET6, SOCK_DGRAM, 0): descriptor EDOM\n\
                     ioctl(SIOCSIFADDR, fd00::1): 0 EDOM\n\
                     \x20 lo fd000000000000000000000000000001/64\n";

#[test]
fn without_librax25_siocsifaddr_on_an_ipv6_socket_adds_the_address_in_a_namespace() {
    assert_eq!(ipv6_address(Linking::NotLinked, &[Path::new("in-a-namespace")]), ADDED);
}

#[test]
fn siocsifaddr_on_an_ipv6_socket_adds_the_address_in_a_namespace() {
    assert_eq!(ipv6_address(Linking::Preloaded, &[Path::new("in-a-namespace")]), ADDED);
}

#[test]
fn the_interface_name_functions_give_the_kernels_answer_or_lsockemuds() {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("interfaces.c", Linking::Linked).start(lsockemud.path(), &[]);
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
    let program = SOURCES.build("interfaces.c", Linking::Linked).start(&missing, &[]);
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
