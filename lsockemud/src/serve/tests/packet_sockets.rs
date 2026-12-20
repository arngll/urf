// SPDX-License-Identifier: ISC

use std::io::Read;

use bytes::Bytes;
use urf::types::ax25::Frame;
use urf::wire::monitor::{Event, Frame as Monitored, How, Observed, Seen};
use urf_protocol::ax25::{ControlField, Pid, Poll, PollFinal, UnnumberedKind};

use super::*;

const BEACON: [u8; 7] = [0x84, 0x8a, 0x82, 0x86, 0x9e, 0x9c, 0xe0];
const KZ2X_1_LAST: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x63];
const UI_TEXT: [u8; 2] = [0x03, 0xf0];
const SOCKADDR_AX0: [u8; 16] = [0x11, 0x00, b'a', b'x', b'0', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const SOCKADDR_AX1: [u8; 16] = [0x11, 0x00, b'a', b'x', b'1', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const SOCKADDR_PKT_AX0: [u8; 18] =
    [0x03, 0x00, b'a', b'x', b'0', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00, 0x02];
const SOCKADDR_PKT_AX1: [u8; 18] =
    [0x03, 0x00, b'a', b'x', b'1', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00, 0x02];
const SOCKADDR_LL_AX1_HOST: [u8; 20] = [
    0x11, 0x00, 0x00, 0x02, 0x03, 0x00, 0x58, 0x41, 0x03, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
];

#[derive(Debug, PartialEq, Eq)]
struct Heard {
    frame: Vec<u8>,
    address: Vec<u8>,
}

fn beacon(info: &[u8]) -> Frame {
    Frame {
        src: id("KZ2X-1"),
        dst: id("BEACON"),
        via: vec![],
        control: ControlField::U {
            kind: UnnumberedKind::Ui,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        },
        pid: Some(Pid::NoLayer3),
        info: Bytes::copy_from_slice(info),
    }
}

fn carried(info: &[u8]) -> Vec<u8> {
    [&[0x00][..], &BEACON, &KZ2X_1_LAST, &UI_TEXT, info].concat()
}

fn observed(port: &str, how: How, info: &[u8]) -> Event {
    let frame = Monitored::Ax25(Seen { frame: beacon(info), modulus_known: false });
    let port = port::Name::parse(port).unwrap();
    Event::Observed(Box::new(Observed { port, at: jiff::Timestamp::UNIX_EPOCH, how, frame }))
}

fn received_on(port: &str, info: &[u8]) -> Event {
    observed(port, How::Received(None), info)
}

fn sent_on(port: &str, info: &[u8]) -> Event {
    observed(port, How::Transmitted(None), info)
}

fn heard_from(message: Message) -> Heard {
    let mut address = Vec::new();
    let attached = message.attached.expect("an address beside the frame");
    std::fs::File::from(attached).read_to_end(&mut address).unwrap();
    Heard { frame: message.data.to_vec(), address }
}

async fn heard(socket: &OwnedFd, count: usize) -> Vec<Heard> {
    let socket = socket.try_clone().unwrap();
    tokio::task::spawn_blocking(move || {
        patient(&socket);
        (0..count).map(|_| heard_from(receive(&socket))).collect()
    })
    .await
    .unwrap()
}

fn waiting(socket: &OwnedFd) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let mut buffer = [0; 512];
    while let Ok(length) = rustix::net::recv(socket, &mut buffer, rustix::net::RecvFlags::DONTWAIT)
    {
        frames.push(buffer[..length.0].to_vec());
    }
    frames
}

async fn watching(recorder: &Recorder, count: usize) {
    until(|| (recorder.watching() == count).then_some(())).await;
}

impl Lsockemud {
    async fn packet(&self, protocol: i32) -> OwnedFd {
        self.made(AF_PACKET, SOCK_PACKET, protocol).await.0
    }
}

#[tokio::test]
async fn a_frame_received_on_an_interfaces_port_arrives_after_the_kiss_octet_with_its_sockaddr_pkt()
{
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.packet(ETH_P_AX25).await;
    watching(&recorder, 1).await;
    let watch = v1::MonitorRequest {
        heard: false,
        frames: true,
        ports: vec!["vhf".to_owned(), "hf".to_owned()],
        directions: vec![],
        ax25: None,
        arngll: None,
    };
    assert_eq!(recorder.watches(), vec![watch]);
    recorder.observes(received_on("vhf", b"hello"));
    let expected = Heard {
        frame: [&[0x00][..], &BEACON, &KZ2X_1_LAST, &[0x03, 0xf0], b"hello"].concat(),
        address: SOCKADDR_PKT_AX0.to_vec(),
    };
    assert_eq!(heard(&socket, 1).await, [expected]);
}

#[tokio::test]
async fn a_frame_sent_on_an_interfaces_port_arrives_only_under_eth_p_all() {
    let (lsockemud, recorder) = recorded().await;
    let ax25 = lsockemud.packet(ETH_P_AX25).await;
    let all = lsockemud.packet(ETH_P_ALL).await;
    watching(&recorder, 2).await;
    recorder.observes(sent_on("vhf", b"sent"));
    recorder.observes(received_on("vhf", b"heard"));
    let heard_frames =
        |heard: Vec<Heard>| heard.into_iter().map(|heard| heard.frame).collect::<Vec<_>>();
    assert_eq!(heard_frames(heard(&ax25, 1).await), [carried(b"heard")]);
    assert_eq!(heard_frames(heard(&all, 2).await), [carried(b"sent"), carried(b"heard")]);
}

#[tokio::test]
async fn a_frame_on_a_port_that_is_no_interface_arrives_nowhere() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.packet(ETH_P_ALL).await;
    watching(&recorder, 1).await;
    recorder.observes(received_on("uhf", b"elsewhere"));
    recorder.observes(received_on("vhf", b"here"));
    let expected = Heard { frame: carried(b"here"), address: SOCKADDR_PKT_AX0.to_vec() };
    assert_eq!(heard(&socket, 1).await, [expected]);
}

#[tokio::test]
async fn a_socket_bound_to_ax1_gets_only_the_frames_heard_on_ax1() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.packet(ETH_P_AX25).await;
    watching(&recorder, 1).await;
    assert_eq!(lsockemud.call(&socket, bind(SOCKADDR_AX1.to_vec())).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&SOCKADDR_AX1));
    recorder.observes(received_on("vhf", b"vhf"));
    recorder.observes(received_on("hf", b"hf"));
    let expected = Heard { frame: carried(b"hf"), address: SOCKADDR_PKT_AX1.to_vec() };
    assert_eq!(heard(&socket, 1).await, [expected]);
}

#[tokio::test]
async fn a_raw_socket_gets_each_frame_with_a_sockaddr_ll_beside_it() {
    let (lsockemud, recorder) = recorded().await;
    let (socket, _) = lsockemud.made(AF_PACKET, SOCK_RAW, ETH_P_AX25).await;
    watching(&recorder, 1).await;
    recorder.observes(received_on("hf", b"raw"));
    let expected = Heard { frame: carried(b"raw"), address: SOCKADDR_LL_AX1_HOST.to_vec() };
    assert_eq!(heard(&socket, 1).await, [expected]);
}

#[tokio::test]
async fn two_sockets_each_get_every_frame() {
    let (lsockemud, recorder) = recorded().await;
    let first = lsockemud.packet(ETH_P_AX25).await;
    let second = lsockemud.packet(ETH_P_AX25).await;
    watching(&recorder, 2).await;
    for info in [&b"one"[..], b"two", b"three"] {
        recorder.observes(received_on("vhf", info));
    }
    let expected = || {
        [&b"one"[..], b"two", b"three"]
            .map(|info| Heard { frame: carried(info), address: SOCKADDR_PKT_AX0.to_vec() })
    };
    assert_eq!(heard(&first, 3).await, expected());
    assert_eq!(heard(&second, 3).await, expected());
}

#[tokio::test]
async fn a_socket_never_read_loses_frames_and_another_still_gets_every_one() {
    let (lsockemud, recorder) = recorded().await;
    let unread = lsockemud.packet(ETH_P_AX25).await;
    let reader = lsockemud.packet(ETH_P_AX25).await;
    watching(&recorder, 2).await;
    let infos: Vec<Vec<u8>> = (0..1000).map(|n| format!("{n:04}").into_bytes()).collect();
    for batch in infos.chunks(100) {
        for info in batch {
            recorder.observes(received_on("vhf", info));
        }
        let frames: Vec<Vec<u8>> =
            heard(&reader, batch.len()).await.into_iter().map(|heard| heard.frame).collect();
        let expected: Vec<Vec<u8>> = batch.iter().map(|info| carried(info)).collect();
        assert_eq!(frames, expected);
    }
    let kept = waiting(&unread);
    assert!(!kept.is_empty() && kept.len() < 1000, "{} frames kept", kept.len());
    let all: Vec<Vec<u8>> = infos.iter().map(|info| carried(info)).collect();
    assert_eq!(kept[0], all[0]);
    assert!(kept.iter().all(|frame| all.contains(frame)));
    assert!(kept.windows(2).all(|pair| pair[0] < pair[1]));
}

#[tokio::test]
async fn the_programs_close_ends_the_sockets_monitor() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.packet(ETH_P_AX25).await;
    watching(&recorder, 1).await;
    drop(socket);
    watching(&recorder, 0).await;
}

#[tokio::test]
async fn a_frame_sent_with_sendto_is_the_raw_frame_packetd_is_asked_to_send() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.packet(ETH_P_AX25).await;
    let payload = [&[0x00][..], &BEACON, &KZ2X_1_LAST, &[0x03, 0xf0], b"hi"].concat();
    let sent = Call::SendTo { flags: 0, address: SOCKADDR_AX0.to_vec(), payload };
    assert_eq!(lsockemud.call(&socket, sent).await, Reply::Done { result: 19, data: Vec::new() });
    let unnumbered =
        v1::ax25::Unnumbered { kind: v1::ax25::unnumbered::Kind::Ui.into(), poll_final: false };
    let frame = v1::ax25::Frame {
        destination: Some(v1::ax25::Address { callsign: "BEACON".to_owned(), ssid: 0 }),
        source: Some(v1::ax25::Address { callsign: "KZ2X".to_owned(), ssid: 1 }),
        via: vec![],
        command: true,
        control: Some(v1::ax25::FrameControl {
            kind: Some(v1::ax25::frame_control::Kind::U(unnumbered)),
        }),
        modulus: None,
        pid: Some(0xf0),
        info: Bytes::from_static(b"hi"),
    };
    let raw = v1::ax25::SendRaw { port: "vhf".to_owned(), frame: Some(frame), mode: None };
    let expected = v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Ax25Raw(raw)) };
    assert_eq!(recorder.sent(), vec![expected]);
}

#[tokio::test]
async fn a_frame_packetd_refuses_for_a_source_lsockemud_does_not_hold_is_eaddrnotavail() {
    let (lsockemud, recorder) = recorded().await;
    recorder.refuse_raw_frames();
    let socket = lsockemud.packet(ETH_P_AX25).await;
    let sent = Call::SendTo { flags: 0, address: SOCKADDR_AX0.to_vec(), payload: carried(b"hi") };
    assert_eq!(lsockemud.call(&socket, sent).await, failed(libc::EADDRNOTAVAIL));
}
