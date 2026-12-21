// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use bytes::Bytes;
use urf::types::ax25::Hop;

use super::*;
use crate::config::Workaround;

const N0CALL_HEARD: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x60];
const G4KLX_HEARD: [u8; 7] = [0x8e, 0x68, 0x96, 0x98, 0xb0, 0x40, 0x60];
const G4KLX_REPEATED_LAST: [u8; 7] = [0x8e, 0x68, 0x96, 0x98, 0xb0, 0x40, 0xe1];
const KZ2X_1_REPEATED_LAST: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0xe3];

impl Lsockemud {
    async fn datagram(&self, kind: i32, protocol: i32, address: Vec<u8>) -> OwnedFd {
        let (socket, _) = self.made(AF_AX25, kind, protocol).await;
        assert_eq!(self.call(&socket, bind(address)).await, done(&[]));
        socket
    }

    async fn dgram_on_vhf(&self) -> OwnedFd {
        self.datagram(SOCK_DGRAM, 0, sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1])).await
    }
}

fn sent(pid: u32, info: &'static [u8]) -> v1::SendPktRequest {
    let send = v1::ax25::Send {
        port: "vhf".to_owned(),
        source: Some(v1::ax25::Address { callsign: "KZ2X".to_owned(), ssid: 7 }),
        destination: Some(address("N0CALL")),
        via: vec![address("G4KLX")],
        pid,
        info: Bytes::from_static(info),
        mode: None,
    };
    v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Ax25(send)) }
}

const OCTETS: &[u8] = &[b'x'; 301];

fn send_to(payload: &[u8]) -> Call {
    Call::SendTo { flags: 0, address: to_n0call(), payload: payload.to_vec() }
}

fn written_out(result: i64) -> Reply {
    Reply::Done { result, data: Vec::new() }
}

fn ui(source: &str, destination: &str, pid: u8, info: &[u8]) -> wire::Received {
    wire::Received {
        port: port::Name::parse("vhf").unwrap(),
        at: jiff::Timestamp::UNIX_EPOCH,
        source: id(source),
        destination: id(destination),
        via: vec![Hop { id: id("G4KLX"), repeated: true }],
        pid,
        command: true,
        poll: false,
        info: Bytes::copy_from_slice(info),
        reception: None,
    }
}

fn from_n0call(frame: &[u8]) -> Heard {
    let address = sockaddr_ax25(N0CALL_HEARD, 1, &[G4KLX_REPEATED_LAST]);
    Heard { frame: frame.to_vec(), address }
}

async fn sent_count(recorder: &Recorder, count: usize) -> Vec<v1::SendPktRequest> {
    until(|| Some(recorder.sent()).filter(|sent| sent.len() >= count)).await
}

#[tokio::test]
async fn a_datagram_socket_holds_its_name_at_packetd_as_a_sequenced_packet_socket_does() {
    let (lsockemud, recorder) = recorded().await;
    let _socket = lsockemud.dgram_on_vhf().await;
    assert_eq!(recorder.binds(), vec![bind_request("KZ2X", 7, &["vhf"])]);
}

#[tokio::test]
async fn sendto_is_the_unconnected_packet_packetd_is_asked_to_send() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.dgram_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, send_to(b"hello")).await, written_out(5));
    assert_eq!(recorder.sent(), vec![sent(0xf0, b"hello")]);
}

#[tokio::test]
async fn a_datagram_socket_sends_up_to_the_mtu_its_interface_was_last_given() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.dgram_on_vhf().await;
    for (count, mtu) in [128, 300].into_iter().enumerate() {
        lsockemud.set_mtu(b"ax0", mtu).await;
        let longest = &OCTETS[..mtu as usize];
        let longer = &OCTETS[..=mtu as usize];
        assert_eq!(lsockemud.call(&socket, send_to(longer)).await, failed(libc::EMSGSIZE));
        assert_eq!(lsockemud.call(&socket, send_to(longest)).await, written_out(mtu.into()));
        assert_eq!(recorder.sent()[count..], [sent(0xf0, longest)]);
    }
}

#[tokio::test]
async fn sendto_with_ax25_pidincl_sends_under_the_first_octet() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.dgram_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, setsockopt(AX25_PIDINCL, 1)).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, send_to(b"\xcchi")).await, written_out(3));
    assert_eq!(recorder.sent(), vec![sent(0xcc, b"hi")]);
}

#[tokio::test]
async fn a_datagram_under_a_pid_packetd_keeps_is_sent_raw_and_a_refusal_is_its_errno() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.datagram(SOCK_DGRAM, 0xcf, sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1])).await;
    assert_eq!(lsockemud.call(&socket, send_to(b"nodes")).await, written_out(5));
    let unnumbered =
        v1::ax25::Unnumbered { kind: v1::ax25::unnumbered::Kind::Ui.into(), poll_final: false };
    let frame = v1::ax25::Frame {
        destination: Some(address("N0CALL")),
        source: Some(v1::ax25::Address { callsign: "KZ2X".to_owned(), ssid: 7 }),
        via: vec![v1::ax25::Digipeater { address: Some(address("G4KLX")), repeated: false }],
        command: true,
        control: Some(v1::ax25::FrameControl {
            kind: Some(v1::ax25::frame_control::Kind::U(unnumbered)),
        }),
        modulus: None,
        pid: Some(0xcf),
        info: Bytes::from_static(b"nodes"),
    };
    let raw = v1::ax25::SendRaw { port: "vhf".to_owned(), frame: Some(frame), mode: None };
    let expected = v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Ax25Raw(raw)) };
    assert_eq!(recorder.sent(), vec![expected]);
    recorder.refuse_raw_frames();
    assert_eq!(lsockemud.call(&socket, send_to(b"nodes")).await, failed(libc::EADDRNOTAVAIL));
}

#[tokio::test]
async fn a_write_on_a_connected_datagram_socket_is_sent_to_its_peer() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.dgram_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    send(&socket, b"hi", None);
    send(&socket, b"there", None);
    assert_eq!(sent_count(&recorder, 2).await, vec![sent(0xf0, b"hi"), sent(0xf0, b"there")]);
}

#[tokio::test]
async fn a_write_on_a_datagram_socket_that_is_not_connected_is_not_sent() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.dgram_on_vhf().await;
    send(&socket, b"lost", None);
    tokio::time::sleep(HELD_OFF).await;
    assert_eq!(recorder.sent(), Vec::new());
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    send(&socket, b"kept", None);
    assert_eq!(sent_count(&recorder, 1).await, vec![sent(0xf0, b"kept")]);
}

#[tokio::test]
async fn a_ui_frame_reaches_each_raw_socket_of_its_pid_bound_to_its_destination() {
    let (lsockemud, recorder) = recorded().await;
    let text = lsockemud.datagram(SOCK_RAW, 0xf0, sockaddr_ax25(KZ2X_1, 0, &[])).await;
    let also_text = lsockemud.datagram(SOCK_RAW, 0xf0, sockaddr_ax25(KZ2X_1, 0, &[])).await;
    let ip = lsockemud.datagram(SOCK_RAW, 0xcc, sockaddr_ax25(KZ2X_1, 0, &[])).await;
    let elsewhere = lsockemud.datagram(SOCK_RAW, 0xf0, sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1])).await;
    recorder.hears(0, ui("N0CALL", "KZ2X-1", 0xf0, b"hi"));
    recorder.hears(0, ui("N0CALL", "KZ2X-1", 0xcc, b"ip"));
    recorder.hears(1, ui("N0CALL", "KZ2X-7", 0xf0, b"seven"));
    assert_eq!(heard(&text, 1).await, [from_n0call(b"\xf0hi")]);
    assert_eq!(heard(&also_text, 1).await, [from_n0call(b"\xf0hi")]);
    assert_eq!(heard(&ip, 1).await, [from_n0call(b"\xccip")]);
    assert_eq!(heard(&elsewhere, 1).await, [from_n0call(b"\xf0seven")]);
}

#[tokio::test]
async fn a_raw_socket_with_ax25_pidincl_reads_the_control_field_first() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.datagram(SOCK_RAW, 0xf0, sockaddr_ax25(KZ2X_1, 0, &[])).await;
    assert_eq!(lsockemud.call(&socket, setsockopt(AX25_PIDINCL, 1)).await, done(&[]));
    recorder.hears(0, ui("N0CALL", "KZ2X-1", 0xf0, b"hi"));
    assert_eq!(heard(&socket, 1).await, [from_n0call(b"\x03\xf0hi")]);
}

#[tokio::test]
async fn a_text_frame_reaches_the_datagram_socket_connected_to_its_source_and_no_other() {
    let (lsockemud, recorder) = recorded().await;
    let to_kz2x_1 = || sockaddr_ax25(KZ2X_1, 0, &[]);
    let n0call = lsockemud.datagram(SOCK_DGRAM, 0, to_kz2x_1()).await;
    assert_eq!(lsockemud.call(&n0call, connect(to_n0call())).await, done(&[]));
    let g4klx = lsockemud.datagram(SOCK_DGRAM, 0, to_kz2x_1()).await;
    assert_eq!(lsockemud.call(&g4klx, connect(sockaddr_ax25(G4KLX, 0, &[]))).await, done(&[]));
    let unconnected = lsockemud.datagram(SOCK_DGRAM, 0, to_kz2x_1()).await;
    recorder.hears(0, ui("N0CALL", "KZ2X-1", 0xf0, b"hello"));
    recorder.hears(0, ui("G4KLX", "KZ2X-1", 0xf0, b"greetings"));
    recorder.hears(0, ui("N0CALL", "KZ2X-1", 0xcc, b"xip"));
    assert_eq!(heard(&n0call, 1).await, [from_n0call(b"hello")]);
    let from_g4klx = sockaddr_ax25(G4KLX_HEARD, 1, &[G4KLX_REPEATED_LAST]);
    let expected = Heard { frame: b"greetings".to_vec(), address: from_g4klx };
    assert_eq!(heard(&g4klx, 1).await, [expected]);
    tokio::time::sleep(HELD_OFF).await;
    assert_eq!(waiting(&n0call), Vec::<Vec<u8>>::new());
    assert_eq!(waiting(&unconnected), Vec::<Vec<u8>>::new());
}

#[tokio::test]
async fn a_datagram_socket_reads_a_frame_from_a_neighbor_with_drop_first_datagram_octet_without_it()
{
    let dropping = Neighbor {
        address: id("N0CALL"),
        options: BTreeSet::from([Workaround::DropFirstDatagramOctet]),
    };
    let plain = Neighbor { address: id("G4KLX"), options: BTreeSet::new() };
    let (lsockemud, recorder) = recorded_with(vec![dropping, plain]).await;
    let to_kz2x_1 = || sockaddr_ax25(KZ2X_1, 0, &[]);
    let n0call = lsockemud.datagram(SOCK_DGRAM, 0, to_kz2x_1()).await;
    assert_eq!(lsockemud.call(&n0call, connect(to_n0call())).await, done(&[]));
    let g4klx = lsockemud.datagram(SOCK_DGRAM, 0, to_kz2x_1()).await;
    assert_eq!(lsockemud.call(&g4klx, connect(sockaddr_ax25(G4KLX, 0, &[]))).await, done(&[]));
    recorder.hears(0, ui("N0CALL", "KZ2X-1", 0xf0, b"xhello"));
    recorder.hears(0, ui("G4KLX", "KZ2X-1", 0xf0, b"xgreetings"));
    assert_eq!(heard(&n0call, 1).await, [from_n0call(b"hello")]);
    let from_g4klx = sockaddr_ax25(G4KLX_HEARD, 1, &[G4KLX_REPEATED_LAST]);
    let expected = Heard { frame: b"xgreetings".to_vec(), address: from_g4klx };
    assert_eq!(heard(&g4klx, 1).await, [expected]);
}

#[tokio::test]
async fn of_two_datagram_sockets_connected_to_the_source_the_one_bound_last_reads_the_frame() {
    let (lsockemud, recorder) = recorded().await;
    let mut sockets = Vec::new();
    for _ in 0..2 {
        let socket = lsockemud.datagram(SOCK_DGRAM, 0, sockaddr_ax25(KZ2X_1, 0, &[])).await;
        assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
        sockets.push(socket);
    }
    recorder.hears(0, ui("N0CALL", "KZ2X-1", 0xf0, b"hello"));
    assert_eq!(heard(&sockets[1], 1).await, [from_n0call(b"hello")]);
    tokio::time::sleep(HELD_OFF).await;
    assert_eq!(waiting(&sockets[0]), Vec::<Vec<u8>>::new());
}

#[tokio::test]
async fn a_text_frame_to_an_address_that_is_no_interfaces_reaches_no_datagram_socket() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.dgram_on_vhf().await;
    let raw = lsockemud.datagram(SOCK_RAW, 0xf0, sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1])).await;
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    recorder.hears(0, ui("N0CALL", "KZ2X-7", 0xf0, b"xhello"));
    assert_eq!(heard(&raw, 1).await, [from_n0call(b"\xf0xhello")]);
    tokio::time::sleep(HELD_OFF).await;
    assert_eq!(waiting(&socket), Vec::<Vec<u8>>::new());
}

#[tokio::test]
async fn a_raw_socket_never_read_drops_what_its_pair_will_not_take() {
    let (lsockemud, recorder) = recorded().await;
    let unread = lsockemud.datagram(SOCK_RAW, 0xf0, sockaddr_ax25(KZ2X_1, 0, &[])).await;
    let reader = lsockemud.datagram(SOCK_RAW, 0xf0, sockaddr_ax25(KZ2X_1, 0, &[])).await;
    let infos: Vec<Vec<u8>> = (0..1000).map(|n| format!("{n:04}").into_bytes()).collect();
    for batch in infos.chunks(100) {
        for info in batch {
            recorder.hears(0, ui("N0CALL", "KZ2X-1", 0xf0, info));
        }
        let frames: Vec<Vec<u8>> =
            heard(&reader, batch.len()).await.into_iter().map(|heard| heard.frame).collect();
        let expected: Vec<Vec<u8>> =
            batch.iter().map(|info| [&[0xf0][..], info].concat()).collect();
        assert_eq!(frames, expected);
    }
    let kept = waiting(&unread);
    assert!(!kept.is_empty() && kept.len() < 1000, "{} frames kept", kept.len());
    assert_eq!(kept[0], b"\xf00000");
    assert!(kept.windows(2).all(|pair| pair[0] < pair[1]));
}

#[tokio::test]
async fn closing_a_datagram_socket_releases_its_name() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.dgram_on_vhf().await;
    drop(socket);
    let closes = until(|| Some(recorder.closes()).filter(|closes| !closes.is_empty())).await;
    assert_eq!(closes, vec![close_request(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn sendto_the_peer_on_a_connected_sequenced_packet_socket_is_written_on_the_circuit() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    assert_eq!(lsockemud.call(&socket, send_to(b"hello\r")).await, written_out(6));
    assert_eq!(written(&recorder, 1).await, [&b"hello\r"[..]]);
    let elsewhere =
        Call::SendTo { flags: 0, address: sockaddr_ax25(G4KLX, 0, &[]), payload: b"x".to_vec() };
    assert_eq!(lsockemud.call(&socket, elsewhere).await, failed(libc::EISCONN));
}

#[tokio::test]
async fn a_ui_frame_from_a_digipeater_that_is_an_interface_is_heard_with_its_bits() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.datagram(SOCK_RAW, 0xf0, sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1])).await;
    let through_kz2x_1 = wire::Received {
        via: vec![Hop { id: id("KZ2X-1"), repeated: true }],
        ..ui("N0CALL", "KZ2X-7", 0xf0, b"hi")
    };
    recorder.hears(0, through_kz2x_1);
    let address = sockaddr_ax25(N0CALL_HEARD, 1, &[KZ2X_1_REPEATED_LAST]);
    assert_eq!(heard(&socket, 1).await, [Heard { frame: b"\xf0hi".to_vec(), address }]);
}
