// SPDX-License-Identifier: ISC

use bytes::Bytes;
use rax25_wire::{Call, Reply};
use rustix::io::Errno;
use urf::monitor::Frame;
use urf::monitor::wire::{Frame as Monitored, How, Observed, Seen, Watch, Watched};
use urf::port;
use urf::station::testing::id;
use urf_protocol::ax25::{ControlField, Pid, Poll, PollFinal, UnnumberedKind};

use super::*;
use crate::testing::addresses::{BEACON, KZ2X_1_LAST, KZ2X_2};
use crate::testing::calls::{bind, getsockopt, set_error};
use crate::testing::interfaces;

const AF_PACKET: [u8; 2] = [0x11, 0x00];
const ARPHRD_AX25: [u8; 2] = [0x03, 0x00];
const ETH_P_AX25: [u8; 2] = [0x00, 0x02];
const ETH_P_ALL: [u8; 2] = [0x00, 0x03];
const ETH_P_IP: [u8; 2] = [0x08, 0x00];
const AX0_INDEX: [u8; 4] = [0x00, 0x00, 0x58, 0x41];
const NR0_INDEX: [u8; 4] = [0x01, 0x00, 0x58, 0x41];
const AX1_INDEX: [u8; 4] = [0x03, 0x00, 0x58, 0x41];

const SOL_SOCKET: i32 = 1;
const SOL_IP: i32 = 0;
const SOL_PACKET: i32 = 263;
const SO_TYPE: i32 = 3;
const SO_ERROR: i32 = 4;
const SO_RCVBUF: i32 = 8;
const SO_ACCEPTCONN: i32 = 30;
const SO_PROTOCOL: i32 = 38;
const SO_DOMAIN: i32 = 39;
const PACKET_ADD_MEMBERSHIP: i32 = 1;
const PACKET_DROP_MEMBERSHIP: i32 = 2;
const PACKET_RX_RING: i32 = 5;
const PACKET_STATISTICS: i32 = 6;
const PACKET_AUXDATA: i32 = 8;
const PACKET_MR_MULTICAST: u16 = 0;
const PACKET_MR_PROMISC: u16 = 1;
const TIOCINQ: u64 = 0x541b;

fn decide(socket: &mut Packet, call: Call) -> Decision {
    socket.decide(call, &interfaces())
}

fn refused(errno: Errno) -> Decision {
    Decision::Reply(Reply::Failed { errno: errno.raw_os_error() })
}

fn done(data: &[u8]) -> Decision {
    Decision::Reply(Reply::Done { result: 0, data: data.to_vec() })
}

fn padded(octets: &[u8], length: usize) -> Vec<u8> {
    let mut padded = octets.to_vec();
    padded.resize(length, 0);
    padded
}

fn sockaddr(name: &[u8]) -> Vec<u8> {
    padded(&[&AF_PACKET[..], name].concat(), 16)
}

fn sockaddr_ll(protocol: [u8; 2], index: [u8; 4]) -> Vec<u8> {
    padded(&[&AF_PACKET[..], &protocol, &index].concat(), 20)
}

fn setsockopt(level: i32, name: i32, value: Vec<u8>) -> Call {
    Call::SetSockOpt { level, name, value }
}

fn membership(index: [u8; 4], kind: u16, alen: u16) -> Vec<u8> {
    padded(&[&index[..], &kind.to_le_bytes(), &alen.to_le_bytes()].concat(), 16)
}

fn send_to(address: Vec<u8>, payload: &[u8]) -> Call {
    Call::SendTo { flags: 0, address, payload: payload.to_vec() }
}

fn beacon() -> Frame {
    Frame {
        src: id("KZ2X-1"),
        dst: id("BEACON"),
        via: vec![],
        control: ControlField::U {
            kind: UnnumberedKind::Ui,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        },
        pid: Some(Pid::NoLayer3),
        info: Bytes::from_static(b"hi"),
    }
}

fn beacon_octets() -> Bytes {
    [&BEACON[..], &KZ2X_1_LAST, &[0x03, 0xf0], b"hi"].concat().into()
}

fn beacon_carried() -> Vec<u8> {
    [&[0x00], &beacon_octets()[..]].concat()
}

fn observed(port: &str, how: How, octets: Bytes, frame: Monitored) -> Observed {
    Observed {
        port: port.parse::<port::Name>().unwrap(),
        at: jiff::Timestamp::UNIX_EPOCH,
        how,
        octets,
        frame,
    }
}

fn heard_on(port: &str) -> Observed {
    observed(
        port,
        How::Received(None),
        beacon_octets(),
        Monitored::Ax25(Seen { frame: beacon(), modulus_known: false }),
    )
}

fn sent_on(port: &str) -> Observed {
    observed(
        port,
        How::Transmitted(None),
        beacon_octets(),
        Monitored::Ax25(Seen { frame: beacon(), modulus_known: false }),
    )
}

fn sockaddr_pkt_ax0() -> Vec<u8> {
    [&ARPHRD_AX25[..], &padded(b"ax0", 14), &ETH_P_AX25].concat()
}

fn sockaddr_ll_heard(index: [u8; 4], pkttype: u8) -> Vec<u8> {
    [&AF_PACKET[..], &ETH_P_AX25, &index, &ARPHRD_AX25, &[pkttype, 0x00], &[0; 8]].concat()
}

fn transmit(port: &str, written: i64) -> Decision {
    Decision::Transmit(Transmit {
        port: port.parse::<port::Name>().unwrap(),
        frame: beacon(),
        written,
    })
}

#[test]
fn an_unbound_packet_socket_is_named_af_packet_and_no_device() {
    let mut socket = Packet::new(Type::Packet, Frames::Ax25);
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&sockaddr(b"")));
}

#[test]
fn a_packet_socket_bound_to_an_interface_by_name_is_named_for_it() {
    let mut socket = Packet::new(Type::Packet, Frames::Ax25);
    assert_eq!(decide(&mut socket, bind(sockaddr(b"ax1"))), done(&[]));
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&sockaddr(b"ax1")));
    assert_eq!(decide(&mut socket, bind(sockaddr(b"ax0"))), done(&[]));
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&sockaddr(b"ax0")));
}

#[test]
fn a_packet_socket_bound_to_a_name_that_is_not_one_of_lsockemuds_ax25_interfaces_is_enodev() {
    for name in [&b"eth0"[..], b"nr0", b"rose0", b"", b"ax\xff"] {
        let mut socket = Packet::new(Type::Packet, Frames::Ax25);
        assert_eq!(decide(&mut socket, bind(sockaddr(name))), refused(Errno::NODEV), "{name:?}");
    }
}

#[test]
fn a_packet_socket_bound_with_an_address_that_is_not_a_sockaddr_is_einval() {
    let mut socket = Packet::new(Type::Packet, Frames::Ax25);
    let pkt = [&sockaddr(b"ax0")[..], &ETH_P_AX25].concat();
    assert_eq!(decide(&mut socket, bind(pkt)), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, bind(sockaddr(b"ax0")[..15].to_vec())), refused(Errno::INVAL));
}

#[test]
fn an_unbound_raw_socket_is_named_in_twelve_octets_by_its_protocol_alone() {
    let mut socket = Packet::new(Type::Raw, Frames::Ax25);
    let name = [&AF_PACKET[..], &ETH_P_AX25, &[0; 8]].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
}

#[test]
fn a_raw_socket_bound_to_an_index_is_named_by_it_ax25_and_the_interfaces_hardware_address() {
    let mut socket = Packet::new(Type::Raw, Frames::Ax25);
    assert_eq!(decide(&mut socket, bind(sockaddr_ll(ETH_P_AX25, AX1_INDEX))), done(&[]));
    let name =
        [&AF_PACKET[..], &ETH_P_AX25, &AX1_INDEX, &ARPHRD_AX25, &[0x00, 0x07], &KZ2X_2].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
}

#[test]
fn a_raw_socket_bound_to_index_0_is_bound_to_no_interface() {
    let mut socket = Packet::new(Type::Dgram, Frames::Ax25);
    decide(&mut socket, bind(sockaddr_ll(ETH_P_AX25, AX1_INDEX)));
    assert_eq!(decide(&mut socket, bind(sockaddr_ll(ETH_P_AX25, [0; 4]))), done(&[]));
    let name = [&AF_PACKET[..], &ETH_P_AX25, &[0; 8]].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
}

#[test]
fn a_raw_socket_bound_with_protocol_0_keeps_its_protocol_and_with_eth_p_all_takes_it() {
    let mut socket = Packet::new(Type::Raw, Frames::Ax25);
    assert_eq!(decide(&mut socket, bind(sockaddr_ll([0, 0], [0; 4]))), done(&[]));
    let name = [&AF_PACKET[..], &ETH_P_AX25, &[0; 8]].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
    assert_eq!(decide(&mut socket, bind(sockaddr_ll(ETH_P_ALL, [0; 4]))), done(&[]));
    let name = [&AF_PACKET[..], &ETH_P_ALL, &[0; 8]].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
}

#[test]
fn a_raw_socket_bound_to_a_protocol_other_than_ax25_or_all_is_eprotonosupport() {
    let mut socket = Packet::new(Type::Raw, Frames::Ax25);
    let bound = bind(sockaddr_ll(ETH_P_IP, AX0_INDEX));
    assert_eq!(decide(&mut socket, bound), refused(Errno::PROTONOSUPPORT));
    let name = [&AF_PACKET[..], &ETH_P_AX25, &[0; 8]].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
}

#[test]
fn a_raw_socket_bound_to_an_index_that_is_not_one_of_lsockemuds_ax25_interfaces_is_enodev() {
    for index in [[0x02, 0x00, 0x00, 0x00], NR0_INDEX, [0xff, 0xff, 0xff, 0xff]] {
        let mut socket = Packet::new(Type::Raw, Frames::Ax25);
        let bound = bind(sockaddr_ll(ETH_P_AX25, index));
        assert_eq!(decide(&mut socket, bound), refused(Errno::NODEV), "{index:x?}");
    }
}

#[test]
fn a_raw_socket_bound_with_another_family_or_fewer_than_twenty_octets_is_einval() {
    let mut socket = Packet::new(Type::Raw, Frames::Ax25);
    let mut other = sockaddr_ll(ETH_P_AX25, AX0_INDEX);
    other[0] = 0x03;
    assert_eq!(decide(&mut socket, bind(other)), refused(Errno::INVAL));
    let short = sockaddr_ll(ETH_P_AX25, AX0_INDEX)[..19].to_vec();
    assert_eq!(decide(&mut socket, bind(short)), refused(Errno::INVAL));
}

#[test]
fn what_a_packet_socket_cannot_do_is_eopnotsupp_and_an_ioctl_enotty() {
    for kind in [Type::Packet, Type::Raw, Type::Dgram] {
        let mut socket = Packet::new(kind, Frames::Ax25);
        let calls = [
            Call::GetPeerName,
            Call::Connect { nonblocking: false, address: sockaddr(b"ax0") },
            Call::Listen { backlog: 1 },
            Call::Shutdown { how: 2 },
        ];
        for call in calls {
            assert_eq!(decide(&mut socket, call.clone()), refused(Errno::OPNOTSUPP), "{call:?}");
        }
        let ioctl = Call::Ioctl { request: TIOCINQ, argument: Vec::new() };
        assert_eq!(decide(&mut socket, ioctl), refused(Errno::NOTTY));
        assert_eq!(decide(&mut socket, Call::Filled { count: 1 }), refused(Errno::INVAL));
    }
}

#[test]
fn so_type_so_domain_and_so_protocol_read_as_the_kernels_packet_socket_with_protocol_0() {
    let cases = [(Type::Packet, 10), (Type::Raw, 3), (Type::Dgram, 2)];
    for (kind, number) in cases {
        let mut socket = Packet::new(kind, Frames::All);
        assert_eq!(
            decide(&mut socket, getsockopt(SOL_SOCKET, SO_TYPE, 4)),
            done(&[number, 0, 0, 0])
        );
        assert_eq!(decide(&mut socket, getsockopt(SOL_SOCKET, SO_DOMAIN, 4)), done(&[17, 0, 0, 0]));
        assert_eq!(
            decide(&mut socket, getsockopt(SOL_SOCKET, SO_PROTOCOL, 4)),
            done(&[0, 0, 0, 0])
        );
        assert_eq!(
            decide(&mut socket, getsockopt(SOL_SOCKET, SO_ACCEPTCONN, 4)),
            done(&[0, 0, 0, 0])
        );
        assert_eq!(decide(&mut socket, getsockopt(SOL_SOCKET, SO_ERROR, 4)), done(&[0, 0, 0, 0]));
    }
}

#[test]
fn an_error_set_on_a_packet_socket_is_so_error_once() {
    for kind in [Type::Packet, Type::Raw, Type::Dgram] {
        let mut socket = Packet::new(kind, Frames::All);
        assert_eq!(decide(&mut socket, set_error(libc::EINTR)), done(&[]));
        let so_error = getsockopt(SOL_SOCKET, SO_ERROR, 4);
        assert_eq!(decide(&mut socket, so_error.clone()), done(&[4, 0, 0, 0]));
        assert_eq!(decide(&mut socket, so_error), done(&[0, 0, 0, 0]));
        assert_eq!(decide(&mut socket, set_error(0)), refused(Errno::INVAL));
    }
}

#[test]
fn a_socket_level_option_read_into_less_room_than_an_int_gives_what_fits() {
    let mut socket = Packet::new(Type::Packet, Frames::Ax25);
    let call = Call::GetSockOpt { level: SOL_SOCKET, name: SO_TYPE, length: 1 };
    assert_eq!(decide(&mut socket, call), done(&[10]));
    let call = Call::GetSockOpt { level: SOL_SOCKET, name: SO_TYPE, length: u32::MAX };
    assert_eq!(decide(&mut socket, call), refused(Errno::INVAL));
}

#[test]
fn another_socket_level_option_is_enoprotoopt() {
    let mut socket = Packet::new(Type::Raw, Frames::Ax25);
    assert_eq!(
        decide(&mut socket, getsockopt(SOL_SOCKET, SO_RCVBUF, 4)),
        refused(Errno::NOPROTOOPT)
    );
}

#[test]
fn a_packet_socket_has_no_options_at_any_other_level_and_is_eopnotsupp() {
    let mut socket = Packet::new(Type::Packet, Frames::Ax25);
    let value = membership(AX0_INDEX, PACKET_MR_PROMISC, 0);
    let set = setsockopt(SOL_PACKET, PACKET_ADD_MEMBERSHIP, value);
    assert_eq!(decide(&mut socket, set), refused(Errno::OPNOTSUPP));
    let get = getsockopt(SOL_PACKET, PACKET_STATISTICS, 4);
    assert_eq!(decide(&mut socket, get), refused(Errno::OPNOTSUPP));
}

#[test]
fn a_raw_socket_takes_and_ignores_membership_of_an_interface() {
    let mut socket = Packet::new(Type::Raw, Frames::Ax25);
    for name in [PACKET_ADD_MEMBERSHIP, PACKET_DROP_MEMBERSHIP] {
        let value = membership(AX0_INDEX, PACKET_MR_PROMISC, 0);
        assert_eq!(decide(&mut socket, setsockopt(SOL_PACKET, name, value)), done(&[]));
    }
}

#[test]
fn membership_of_an_index_that_is_not_one_of_lsockemuds_ax25_interfaces_is_enodev() {
    let mut socket = Packet::new(Type::Dgram, Frames::Ax25);
    let value = membership(NR0_INDEX, PACKET_MR_MULTICAST, 8);
    let set = setsockopt(SOL_PACKET, PACKET_ADD_MEMBERSHIP, value);
    assert_eq!(decide(&mut socket, set), refused(Errno::NODEV));
}

#[test]
fn membership_with_an_address_an_ax25_interface_cannot_have_or_too_short_a_value_is_einval() {
    let mut socket = Packet::new(Type::Raw, Frames::Ax25);
    let cases = [
        membership(AX0_INDEX, PACKET_MR_PROMISC, 8),
        membership(AX0_INDEX, PACKET_MR_MULTICAST, 6),
        membership(AX0_INDEX, PACKET_MR_PROMISC, 0)[..15].to_vec(),
    ];
    for value in cases {
        let set = setsockopt(SOL_PACKET, PACKET_ADD_MEMBERSHIP, value.clone());
        assert_eq!(decide(&mut socket, set), refused(Errno::INVAL), "{value:x?}");
    }
}

#[test]
fn every_other_option_of_a_raw_socket_is_enoprotoopt() {
    let mut socket = Packet::new(Type::Raw, Frames::Ax25);
    let calls = [
        setsockopt(SOL_PACKET, PACKET_AUXDATA, vec![1, 0, 0, 0]),
        setsockopt(SOL_PACKET, PACKET_RX_RING, vec![0; 16]),
        setsockopt(SOL_IP, 1, vec![1, 0, 0, 0]),
        getsockopt(SOL_PACKET, PACKET_STATISTICS, 4),
        getsockopt(SOL_PACKET, PACKET_AUXDATA, 4),
        getsockopt(SOL_IP, 1, 4),
    ];
    for call in calls {
        assert_eq!(decide(&mut socket, call.clone()), refused(Errno::NOPROTOOPT), "{call:?}");
    }
}

#[test]
fn a_frame_received_on_an_interfaces_port_comes_after_the_kiss_octet_with_its_sockaddr_pkt() {
    let socket = Packet::new(Type::Packet, Frames::Ax25);
    let delivery = Delivery { frame: beacon_carried(), address: sockaddr_pkt_ax0() };
    assert_eq!(socket.delivery(&heard_on("vhf"), &interfaces()), Some(delivery));
}

#[test]
fn a_raw_socket_is_given_a_sockaddr_ll_with_the_interfaces_index_and_packet_host() {
    let socket = Packet::new(Type::Raw, Frames::Ax25);
    let delivery = Delivery { frame: beacon_carried(), address: sockaddr_ll_heard(AX1_INDEX, 0) };
    assert_eq!(socket.delivery(&heard_on("hf"), &interfaces()), Some(delivery));
}

#[test]
fn a_dgram_socket_is_given_the_kiss_octet_and_the_frame_as_a_raw_socket_is() {
    let socket = Packet::new(Type::Dgram, Frames::Ax25);
    let delivery = Delivery { frame: beacon_carried(), address: sockaddr_ll_heard(AX0_INDEX, 0) };
    assert_eq!(socket.delivery(&heard_on("vhf"), &interfaces()), Some(delivery));
}

#[test]
fn a_frame_sent_is_given_only_under_eth_p_all_and_to_a_raw_socket_as_packet_outgoing() {
    let ax25 = Packet::new(Type::Packet, Frames::Ax25);
    assert_eq!(ax25.delivery(&sent_on("vhf"), &interfaces()), None);
    let all = Packet::new(Type::Packet, Frames::All);
    let delivery = Delivery { frame: beacon_carried(), address: sockaddr_pkt_ax0() };
    assert_eq!(all.delivery(&sent_on("vhf"), &interfaces()), Some(delivery));
    let mut raw = Packet::new(Type::Raw, Frames::Ax25);
    decide(&mut raw, bind(sockaddr_ll(ETH_P_ALL, [0; 4])));
    let delivery = Delivery { frame: beacon_carried(), address: sockaddr_ll_heard(AX0_INDEX, 4) };
    assert_eq!(raw.delivery(&sent_on("vhf"), &interfaces()), Some(delivery));
}

#[test]
fn a_frame_on_a_port_that_is_no_interface_is_given_to_none() {
    for kind in [Type::Packet, Type::Raw, Type::Dgram] {
        let socket = Packet::new(kind, Frames::All);
        assert_eq!(socket.delivery(&heard_on("uhf"), &interfaces()), None, "{kind:?}");
    }
}

#[test]
fn a_socket_bound_to_an_interface_is_given_only_that_interfaces_frames() {
    let mut socket = Packet::new(Type::Packet, Frames::Ax25);
    decide(&mut socket, bind(sockaddr(b"ax1")));
    assert_eq!(socket.delivery(&heard_on("vhf"), &interfaces()), None);
    let hf = socket.delivery(&heard_on("hf"), &interfaces()).map(|delivery| delivery.address);
    assert_eq!(hf, Some([&ARPHRD_AX25[..], &padded(b"ax1", 14), &ETH_P_AX25].concat()));
}

#[test]
fn a_frame_packetd_could_not_decode_is_given_as_its_octets() {
    let socket = Packet::new(Type::Packet, Frames::Ax25);
    let undecodable = observed(
        "vhf",
        How::Received(None),
        Bytes::from_static(&[1, 2, 3]),
        Monitored::Undecodable,
    );
    let delivery = Delivery { frame: vec![0x00, 1, 2, 3], address: sockaddr_pkt_ax0() };
    assert_eq!(socket.delivery(&undecodable, &interfaces()), Some(delivery));
}

#[test]
fn a_frame_is_given_with_the_reserved_bits_its_station_sent() {
    let socket = Packet::new(Type::Packet, Frames::Ax25);
    let octets = [&BEACON[..], &KZ2X_1_LAST[..6], &[0x23, 0x03, 0xf0], b"hi"].concat();
    let carried = [&[0x00], &octets[..]].concat();
    let marked = Observed { octets: octets.into(), ..heard_on("vhf") };
    let delivery = Delivery { frame: carried, address: sockaddr_pkt_ax0() };
    assert_eq!(socket.delivery(&marked, &interfaces()), Some(delivery));
}

#[test]
fn a_frame_sent_to_an_interface_by_name_is_transmitted_on_its_port() {
    let mut socket = Packet::new(Type::Packet, Frames::Ax25);
    let sent = send_to(sockaddr(b"ax0"), &beacon_carried());
    assert_eq!(decide(&mut socket, sent), transmit("vhf", 19));
    let sent = send_to(sockaddr_pkt_ax0(), &beacon_carried());
    assert_eq!(decide(&mut socket, sent), transmit("vhf", 19));
}

#[test]
fn a_frame_sent_to_a_name_that_is_not_one_of_lsockemuds_ax25_interfaces_is_enodev() {
    let mut socket = Packet::new(Type::Packet, Frames::Ax25);
    for name in [&b"eth0"[..], b"nr0"] {
        let sent = send_to(sockaddr(name), &beacon_carried());
        assert_eq!(decide(&mut socket, sent), refused(Errno::NODEV), "{name:?}");
    }
}

#[test]
fn a_frame_sent_from_a_packet_socket_to_an_address_shorter_than_a_sockaddr_is_einval() {
    let mut socket = Packet::new(Type::Packet, Frames::Ax25);
    let sent = send_to(sockaddr(b"ax0")[..15].to_vec(), &beacon_carried());
    assert_eq!(decide(&mut socket, sent), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, send_to(Vec::new(), &beacon_carried())), refused(Errno::INVAL));
}

#[test]
fn a_frame_sent_from_a_raw_or_dgram_socket_to_an_index_is_transmitted_on_its_port() {
    for kind in [Type::Raw, Type::Dgram] {
        let mut socket = Packet::new(kind, Frames::Ax25);
        let sent = send_to(sockaddr_ll(ETH_P_AX25, AX1_INDEX), &beacon_carried());
        assert_eq!(decide(&mut socket, sent), transmit("hf", 19), "{kind:?}");
    }
}

#[test]
fn a_frame_sent_from_a_raw_socket_to_an_index_that_is_not_one_of_lsockemuds_is_enxio() {
    let mut socket = Packet::new(Type::Raw, Frames::Ax25);
    for index in [[0; 4], NR0_INDEX] {
        let sent = send_to(sockaddr_ll(ETH_P_AX25, index), &beacon_carried());
        assert_eq!(decide(&mut socket, sent), refused(Errno::NXIO), "{index:x?}");
    }
}

#[test]
fn a_raw_destination_shorter_than_a_sockaddr_ll_or_than_its_hardware_address_is_einval() {
    let mut socket = Packet::new(Type::Raw, Frames::Ax25);
    let short = sockaddr_ll(ETH_P_AX25, AX0_INDEX)[..19].to_vec();
    assert_eq!(decide(&mut socket, send_to(short, &beacon_carried())), refused(Errno::INVAL));
    let mut long = sockaddr_ll(ETH_P_AX25, AX0_INDEX);
    long[11] = 9;
    assert_eq!(decide(&mut socket, send_to(long, &beacon_carried())), refused(Errno::INVAL));
}

#[test]
fn a_dgram_socket_sends_only_under_eth_p_ax25_and_any_other_protocol_is_eprotonosupport() {
    let mut socket = Packet::new(Type::Dgram, Frames::Ax25);
    for protocol in [ETH_P_IP, ETH_P_ALL, [0, 0]] {
        let sent = send_to(sockaddr_ll(protocol, AX0_INDEX), &beacon_carried());
        assert_eq!(decide(&mut socket, sent), refused(Errno::PROTONOSUPPORT), "{protocol:x?}");
    }
    let mut raw = Packet::new(Type::Raw, Frames::Ax25);
    let sent = send_to(sockaddr_ll(ETH_P_IP, AX0_INDEX), &beacon_carried());
    assert_eq!(decide(&mut raw, sent), transmit("vhf", 19));
}

#[test]
fn a_frame_sent_that_is_empty_a_kiss_command_too_long_or_no_ax25_frame_is_refused() {
    let mut socket = Packet::new(Type::Packet, Frames::Ax25);
    let mut long = beacon_carried();
    long.resize(330, b'x');
    let cases = [
        (Vec::new(), Errno::INVAL),
        (vec![0x01, 0x32], Errno::OPNOTSUPP),
        (long, Errno::MSGSIZE),
        (vec![0x00, 0x84], Errno::INVAL),
    ];
    for (payload, errno) in cases {
        let sent = send_to(sockaddr(b"ax0"), &payload);
        assert_eq!(decide(&mut socket, sent), refused(errno), "{payload:x?}");
    }
}

#[test]
fn the_monitor_watches_the_frames_of_every_port() {
    let expected = Watch {
        watched: Watched::Frames,
        ports: vec![],
        directions: vec![],
        ax25: None,
        arngll: None,
    };
    assert_eq!(watch_request(&interfaces()), Some(expected));
}

#[test]
fn with_no_ax25_interface_there_is_no_monitor() {
    assert_eq!(watch_request(&Interfaces::new(vec![])), None);
}
