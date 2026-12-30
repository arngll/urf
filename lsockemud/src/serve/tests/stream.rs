// SPDX-License-Identifier: ISC

use super::*;

const SO_TYPE: i32 = 3;

impl Lsockemud {
    async fn stream_on_vhf(&self) -> OwnedFd {
        let (socket, _) = self.made(AF_AX25, SOCK_STREAM, 0).await;
        let bind = bind(sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1]));
        assert_eq!(self.call(&socket, bind).await, done(&[]));
        socket
    }
}

async fn on_a_stream() -> (Lsockemud, Recorder, OwnedFd) {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.stream_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    (lsockemud, recorder, socket)
}

fn stream_of_text() -> Vec<v1::ax25::Option> {
    vec![option(v1::ax25::option::Value::Pid(0xf0)), option(v1::ax25::option::Value::Stream(true))]
}

#[tokio::test]
async fn a_stream_socket_is_a_unix_stream_socket_and_its_so_type_is_sock_stream() {
    let lsockemud = lsockemud().await;
    let (socket, name) = lsockemud.made(AF_AX25, SOCK_STREAM, 0).await;
    assert_eq!(name, named(&socket, "ax25/stream"));
    assert_eq!(sockopt::socket_type(&socket).unwrap(), SocketType::STREAM);
    let so_type = Call::GetSockOpt { level: SOL_SOCKET, name: SO_TYPE, length: 4 };
    assert_eq!(lsockemud.call(&socket, so_type).await, done(&[1, 0, 0, 0]));
}

#[tokio::test]
async fn a_connect_on_a_stream_socket_asks_for_a_stream_circuit_with_the_paclen_set_before_it() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.stream_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, setsockopt(AX25_PACLEN, 128)).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    let options = [stream_of_text(), vec![option(v1::ax25::option::Value::Paclen(128))]].concat();
    assert_eq!(recorder.connects(), vec![connect_request(options)]);
}

#[tokio::test]
async fn a_stream_socket_that_listens_answers_with_a_stream_circuit_and_accepts_a_stream_socket() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.stream_on_vhf().await;
    lsockemud.listen(&listener, 5).await;
    recorder.rings(0, caller());
    let expected = answer_request(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3], stream_of_text());
    assert_eq!(answers(&recorder, 1).await, vec![expected]);
    let Message { data, attached } = accept(&listener).await;
    assert_eq!(data, sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]));
    let accepted = attached.unwrap();
    assert_eq!(name_of(&accepted), named(&accepted, "ax25/stream"));
    assert_eq!(sockopt::socket_type(&accepted).unwrap(), SocketType::STREAM);
    send(&accepted, b"welcome\r", None);
    assert_eq!(stream_written(&recorder, 8).await, b"welcome\r");
    recorder.send_on(0, bytes::Bytes::from_static(b"hello\r"));
    assert_eq!(octets(&accepted, 6).await, b"hello\r");
}

#[tokio::test]
async fn calls_waiting_on_a_stream_socket_are_counted_and_accepted_one_at_a_time() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.stream_on_vhf().await;
    lsockemud.listen(&listener, 1).await;
    for _ in 0..3 {
        recorder.rings(0, caller());
    }
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| !rejects.is_empty())).await;
    assert_eq!(rejects, vec![rejected_ringing(&[b'r', 0, 0, 0, 0, 0, 0, 0, 7])]);
    let named = sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]);
    for _ in 0..2 {
        let Message { data, attached } = accept(&listener).await;
        assert_eq!((data, attached.is_some()), (named.clone(), true));
    }
}

async fn call_received_with_room_for(listener: &OwnedFd, longest: usize) -> OwnedFd {
    let listener = listener.try_clone().unwrap();
    tokio::task::spawn_blocking(move || {
        set_receive_timeout(&listener);
        receive_up_to(&listener, longest).attached.into_iter().next().unwrap()
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn after_a_short_receive_on_a_listening_stream_the_call_given_back_is_accepted_whole() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.stream_on_vhf().await;
    lsockemud.listen(&listener, 5).await;
    recorder.rings(0, caller());
    let call = call_received_with_room_for(&listener, 5).await;
    let cookie = Cookie::of(&call).unwrap();
    assert_eq!(lsockemud.give_back(&listener, call).await, done(&[]));
    let Message { data, attached } = accept(&listener).await;
    assert_eq!(data, sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]));
    assert_eq!(Cookie::of(attached.unwrap()).unwrap(), cookie);
    assert_eq!(recorder.disconnects(0), 0);
}

#[tokio::test]
async fn a_short_read_on_a_listening_stream_loses_one_call_and_leaves_the_next_whole() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.stream_on_vhf().await;
    lsockemud.listen(&listener, 5).await;
    recorder.rings(0, caller());
    recorder.rings(0, caller());
    answers(&recorder, 2).await;
    assert!(readable_within(&listener, PATIENCE).await);
    rustix::io::read(&listener, &mut [0; 5]).unwrap();
    disconnected(&recorder, 0).await;
    let Message { data, attached } = accept(&listener).await;
    assert_eq!(data, sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]));
    send(attached.unwrap(), b"welcome\r", None);
    let written = until(|| Some(recorder.written(1)).filter(|written| !written.is_empty())).await;
    assert_eq!(written.concat(), b"welcome\r");
}

#[tokio::test]
async fn a_write_longer_than_a_frame_on_a_stream_socket_arrives_whole_and_in_order() {
    let (_lsockemud, recorder, socket) = on_a_stream().await;
    let long: Vec<u8> = (0..=250).cycle().take(10_000).collect();
    send(&socket, &long, None);
    send(&socket, b"end\r", None);
    assert_eq!(stream_written(&recorder, 10_004).await, [&long[..], b"end\r"].concat());
}

#[tokio::test]
async fn a_read_on_a_stream_socket_takes_part_of_what_arrived_and_the_next_takes_the_rest() {
    let (_lsockemud, recorder, socket) = on_a_stream().await;
    recorder.send_on(0, bytes::Bytes::from_static(b"hello "));
    recorder.send_on(0, bytes::Bytes::from_static(b"there\r"));
    assert_eq!(octets(&socket, 3).await, b"hel");
    assert_eq!(octets(&socket, 9).await, b"lo there\r");
}

#[tokio::test]
async fn while_the_program_does_not_read_a_stream_socket_no_octet_is_lost() {
    let (lsockemud, recorder, socket) = on_a_stream().await;
    let sent: Vec<u8> = (0..=250).cycle().take(1_000_000).collect();
    for part in sent.chunks(1_000) {
        recorder.send_on(0, bytes::Bytes::copy_from_slice(part));
    }
    assert!(readable_within(&socket, PATIENCE).await);
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&name));
    assert!(octets(&socket, 1_000_000).await == sent, "the octets read are not those sent");
}

#[tokio::test]
async fn a_nonblocking_connect_on_a_stream_socket_writes_no_filler_to_the_circuit() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.stream_on_vhf().await;
    send(&socket, b"too early\r", None);
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_n0call())).await, Reply::Fill);
    let count = fill(&socket);
    assert!(!writable_within(&socket, Duration::ZERO).await);
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EINPROGRESS));
    assert!(writable_within(&socket, PATIENCE).await);
    send(&socket, b"first\r", None);
    assert_eq!(stream_written(&recorder, 6).await, b"first\r");
}

#[tokio::test]
async fn the_far_end_disconnecting_ends_a_stream_once_what_arrived_is_read() {
    let (lsockemud, recorder, socket) = on_a_stream().await;
    let mut live = lsockemud.table.live();
    let named = lsockemud.call(&socket, Call::GetSockName).await;
    recorder.send_on(0, bytes::Bytes::from_static(b"last\r"));
    recorder.close(0);
    assert_eq!(read(&socket, 3).await, [&b"last\r"[..], b"", b""]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, named);
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
    let sent = rustix::net::send(&socket, b"late\r", SendFlags::NOSIGNAL);
    assert_eq!(sent, Err(Errno::PIPE));
    forgotten(&mut live, socket).await;
    let closes = until(|| Some(recorder.closes()).filter(|closes| !closes.is_empty())).await;
    assert_eq!(closes, vec![close_request(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn a_stream_that_has_ended_is_kept_until_the_last_copy_of_its_descriptor_is_closed() {
    let (lsockemud, recorder, socket) = on_a_stream().await;
    let mut live = lsockemud.table.live();
    let copy = socket.try_clone().unwrap();
    recorder.close(0);
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    drop(socket);
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(lsockemud.call(&copy, Call::GetSockName).await, done(&name));
    forgotten(&mut live, copy).await;
}

#[tokio::test]
async fn a_read_waiting_on_a_stream_that_timed_out_is_etimedout_once_and_then_enotconn() {
    let (lsockemud, recorder, socket) = on_a_stream().await;
    recorder.ends(0, calls::Cause::Protocol(ax25::wire::Ended::TimedOut));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ETIMEDOUT));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn the_programs_close_of_a_stream_disconnects_its_circuit_after_what_it_wrote() {
    let (lsockemud, recorder, socket) = on_a_stream().await;
    let mut live = lsockemud.table.live();
    send(&socket, b"last\r", None);
    forgotten(&mut live, socket).await;
    assert_eq!(recorder.written(0).concat(), b"last\r");
    assert_eq!(recorder.disconnects(0), 1);
}
