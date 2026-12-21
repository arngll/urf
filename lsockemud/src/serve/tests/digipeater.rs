// SPDX-License-Identifier: ISC

use super::*;
use crate::testing::{bind_request, close_request, digipeater_bind_request};

const AX25_IAMDIGI: i32 = 12;
const KZ2X_2: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x04];

fn marked(octets: [u8; 7]) -> [u8; 7] {
    let mut marked = octets;
    marked[6] |= 0x80;
    marked
}

fn iamdigi() -> Call {
    Call::GetSockOpt { level: SOL_AX25, name: AX25_IAMDIGI, length: 4 }
}

fn through_kz2x_7() -> wire::Caller {
    wire::Caller {
        local: id("KZ2X-3"),
        behind: Digipeaters::new(vec![id("KZ2X-1")]).unwrap(),
        ..caller()
    }
}

fn path_back_through_kz2x_7() -> Vec<u8> {
    sockaddr_ax25(
        N0CALL_WRITTEN,
        3,
        &[marked(KZ2X_1_WRITTEN), marked(KZ2X_7_WRITTEN), G4KLX_WRITTEN],
    )
}

impl Lsockemud {
    async fn with_iamdigi(&self, socket: &OwnedFd) {
        assert_eq!(self.call(socket, setsockopt(AX25_IAMDIGI, 1)).await, done(&[]));
    }

    async fn listening_as_digipeater(&self) -> OwnedFd {
        let socket = self.bound_on_vhf().await;
        self.with_iamdigi(&socket).await;
        self.listen(&socket, 5).await;
        socket
    }
}

#[tokio::test]
async fn ax25_iamdigi_is_taken_on_any_socket_and_reads_back_as_set() {
    let (lsockemud, _recorder) = recorded().await;
    let socket = lsockemud.ax25().await;
    assert_eq!(lsockemud.call(&socket, iamdigi()).await, done(&[0, 0, 0, 0]));
    lsockemud.with_iamdigi(&socket).await;
    assert_eq!(lsockemud.call(&socket, iamdigi()).await, done(&[1, 0, 0, 0]));
    let datagram = lsockemud.made(AF_AX25, SOCK_DGRAM, 0).await.0;
    lsockemud.with_iamdigi(&datagram).await;
    assert_eq!(lsockemud.call(&datagram, iamdigi()).await, done(&[1, 0, 0, 0]));
}

#[tokio::test]
async fn a_listener_with_ax25_iamdigi_holds_its_address_as_a_digipeater_in_place_of_the_station() {
    let (lsockemud, recorder) = recorded().await;
    let _listener = lsockemud.listening_as_digipeater().await;
    let binds =
        vec![bind_request("KZ2X", 7, &["vhf"]), digipeater_bind_request("KZ2X", 7, &["vhf"])];
    assert_eq!(recorder.binds(), binds);
    let closes = until(|| Some(recorder.closes()).filter(|closes| !closes.is_empty())).await;
    assert_eq!(closes, vec![close_request(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn a_call_through_a_digipeater_listener_is_accepted_with_the_path_back_marked_up_to_it() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.listening_as_digipeater().await;
    recorder.rings(1, through_kz2x_7());
    let Message { data, attached } = accept(&listener).await;
    assert_eq!(data, path_back_through_kz2x_7());
    let accepted = attached.unwrap();
    let called = sockaddr_ax25(KZ2X_3_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(lsockemud.call(&accepted, Call::GetSockName).await, done(&called));
    let peer = path_back_through_kz2x_7();
    assert_eq!(lsockemud.call(&accepted, Call::GetPeerName).await, done(&peer));
    assert_eq!(lsockemud.call(&accepted, iamdigi()).await, done(&[1, 0, 0, 0]));
    assert_eq!(answers(&recorder, 1).await.len(), 1);
    send(&accepted, b"welcome\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"welcome\r"[..]]);
}

#[tokio::test]
async fn a_station_listener_and_a_digipeater_listener_at_one_address_each_take_their_own_calls() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let station = lsockemud.listening(5).await;
    let digipeater = lsockemud.listening_as_digipeater().await;
    let binds =
        vec![bind_request("KZ2X", 7, &["vhf"]), digipeater_bind_request("KZ2X", 7, &["vhf"])];
    assert_eq!(recorder.binds(), binds);
    recorder.rings(1, through_kz2x_7());
    assert_eq!(accept(&digipeater).await.data, path_back_through_kz2x_7());
    assert!(!readable_within(&station, HELD_OFF).await);
    recorder.rings(0, caller());
    let direct = sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]);
    assert_eq!(accept(&station).await.data, direct);
    assert!(!readable_within(&digipeater, HELD_OFF).await);
    assert_eq!(recorder.closes(), Vec::new());
}

#[tokio::test]
async fn a_connect_with_ax25_iamdigi_asks_packetd_for_the_call_through_the_last_digipeater_marked()
{
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.bound_on_vhf().await;
    lsockemud.with_iamdigi(&socket).await;
    let through = sockaddr_ax25(N0CALL, 3, &[marked(KZ2X_2), marked(KZ2X_1), G4KLX]);
    assert_eq!(lsockemud.call(&socket, connect(through.clone())).await, done(&[]));
    let binds =
        vec![bind_request("KZ2X", 7, &["vhf"]), digipeater_bind_request("KZ2X", 1, &["vhf"])];
    assert_eq!(recorder.binds(), binds);
    let dial = v1::ax25::Dial {
        destination: Some(address("N0CALL")),
        ssid: None,
        via: vec![address("G4KLX")],
        port: Some("vhf".to_owned()),
        mode: None,
        options: Vec::new(),
        source: Some(v1::ax25::Address { callsign: "KZ2X".to_owned(), ssid: 7 }),
        behind: vec![v1::ax25::Address { callsign: "KZ2X".to_owned(), ssid: 2 }],
    };
    let descriptor = bytes::Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 3]);
    let endpoint = Some(v1::ax25::Endpoint { descriptor });
    let placed = v1::ax25::ConnectRequest { endpoint, dial: Some(dial) };
    assert_eq!(recorder.connects(), vec![placed]);
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&name));
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, done(&through));
}

#[tokio::test]
async fn a_connect_with_ax25_iamdigi_and_no_digipeater_marked_is_an_ordinary_call() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.bound_on_vhf().await;
    lsockemud.with_iamdigi(&socket).await;
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    assert_eq!(recorder.binds(), vec![bind_request("KZ2X", 7, &["vhf"])]);
    let text = vec![option(v1::ax25::option::Value::Pid(0xf0))];
    assert_eq!(recorder.connects(), vec![connect_request(text)]);
}

#[tokio::test]
async fn getpeername_after_a_connect_without_ax25_iamdigi_gives_the_marks_packetd_is_not_given() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.bound_on_vhf().await;
    let through = sockaddr_ax25(N0CALL, 1, &[marked(G4KLX)]);
    assert_eq!(lsockemud.call(&socket, connect(through.clone())).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, done(&through));
    let text = vec![option(v1::ax25::option::Value::Pid(0xf0))];
    assert_eq!(recorder.connects(), vec![connect_request(text)]);
}

#[tokio::test]
async fn ax25_iamdigi_set_on_a_listening_socket_gives_it_the_calls_through_its_address() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.listening(5).await;
    recorder.rings(0, caller());
    assert_eq!(answers(&recorder, 1).await.len(), 1);
    lsockemud.with_iamdigi(&listener).await;
    assert_eq!(lsockemud.call(&listener, iamdigi()).await, done(&[1, 0, 0, 0]));
    let binds =
        vec![bind_request("KZ2X", 7, &["vhf"]), digipeater_bind_request("KZ2X", 7, &["vhf"])];
    assert_eq!(recorder.binds(), binds);
    recorder.rings(1, through_kz2x_7());
    let before = accept(&listener).await;
    assert_eq!(before.data, sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]));
    let accepted = before.attached.unwrap();
    assert_eq!(lsockemud.call(&accepted, iamdigi()).await, done(&[0, 0, 0, 0]));
    assert_eq!(accept(&listener).await.data, path_back_through_kz2x_7());
}

#[tokio::test]
async fn ax25_iamdigi_cleared_on_a_listening_socket_gives_it_the_calls_to_its_address() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.listening_as_digipeater().await;
    assert_eq!(lsockemud.call(&listener, setsockopt(AX25_IAMDIGI, 0)).await, done(&[]));
    assert_eq!(lsockemud.call(&listener, iamdigi()).await, done(&[0, 0, 0, 0]));
    let binds = vec![
        bind_request("KZ2X", 7, &["vhf"]),
        digipeater_bind_request("KZ2X", 7, &["vhf"]),
        bind_request("KZ2X", 7, &["vhf"]),
    ];
    assert_eq!(recorder.binds(), binds);
    recorder.rings(2, caller());
    let direct = sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]);
    assert_eq!(accept(&listener).await.data, direct);
}

#[tokio::test]
async fn ax25_iamdigi_whose_name_packetd_refuses_fails_and_the_socket_listens_as_before() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.listening(5).await;
    recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
    let refused = lsockemud.call(&listener, setsockopt(AX25_IAMDIGI, 1)).await;
    assert_eq!(refused, failed(libc::EADDRINUSE));
    assert_eq!(lsockemud.call(&listener, iamdigi()).await, done(&[0, 0, 0, 0]));
    recorder.rings(0, caller());
    let direct = sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]);
    assert_eq!(accept(&listener).await.data, direct);
}

#[tokio::test]
async fn listen_after_a_connect_through_a_digipeater_failed_hears_the_calls_to_the_sockets_address()
{
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.bound_on_vhf().await;
    lsockemud.with_iamdigi(&socket).await;
    recorder.hold_calls();
    let through = sockaddr_ax25(N0CALL, 1, &[marked(KZ2X_1)]);
    let connecting = lsockemud.asking_meanwhile(&socket, connect(through));
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    recorder.tells_held(0, timed_out());
    let answer = tokio::time::timeout(PATIENCE, connecting).await.unwrap().unwrap();
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ETIMEDOUT)));
    assert_eq!(lsockemud.call(&socket, setsockopt(AX25_IAMDIGI, 0)).await, done(&[]));
    recorder.circuits_as(Some(established()));
    lsockemud.listen(&socket, 5).await;
    let binds = vec![
        bind_request("KZ2X", 7, &["vhf"]),
        digipeater_bind_request("KZ2X", 1, &["vhf"]),
        bind_request("KZ2X", 7, &["vhf"]),
    ];
    assert_eq!(recorder.binds(), binds);
    recorder.rings(2, caller());
    let direct = sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]);
    assert_eq!(accept(&socket).await.data, direct);
}
