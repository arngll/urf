// SPDX-License-Identifier: ISC

use bytes::Bytes;

use super::*;

fn every_pid() -> Vec<v1::ax25::Option> {
    vec![option(v1::ax25::option::Value::EveryPid(true))]
}

fn under(pid: u8, data: &'static [u8]) -> ax25::wire::Under {
    ax25::wire::Under { pid, data: Bytes::from_static(data) }
}

impl Lsockemud {
    async fn bound_with_pidincl(&self) -> OwnedFd {
        let socket = self.bound_on_vhf().await;
        assert_eq!(self.call(&socket, setsockopt(AX25_PIDINCL, 1)).await, done(&[]));
        socket
    }
}

async fn carries_every_pid_both_ways(recorder: &Recorder, socket: &OwnedFd) {
    send(socket, b"\xccip", None);
    send(socket, b"\xcfkept by packetd", None);
    send(socket, b"\xf0hi\r", None);
    assert_eq!(written(recorder, 1).await, [&b"hi\r"[..]]);
    assert_eq!(recorder.written_under(0), [under(0xCC, b"ip")]);
    recorder.send_under(0, under(0xCC, b"ip back"));
    recorder.send_under(0, under(0xF0, b"ok\r"));
    assert_eq!(read(socket, 2).await, [&b"\xccip back"[..], b"\xf0ok\r"]);
}

#[tokio::test]
async fn a_socket_with_ax25_pidincl_connects_by_a_circuit_of_every_pid() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.bound_with_pidincl().await;
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    assert_eq!(recorder.connects(), vec![connect_request(every_pid())]);
    carries_every_pid_both_ways(&recorder, &socket).await;
}

#[tokio::test]
async fn a_call_to_a_listener_with_ax25_pidincl_is_answered_with_every_pid() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.bound_with_pidincl().await;
    lsockemud.listen(&listener, 5).await;
    recorder.rings(0, caller());
    let accepted = accept(&listener).await.attached.unwrap();
    let expected = answer_request(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3], every_pid());
    assert_eq!(answers(&recorder, 1).await, vec![expected]);
    carries_every_pid_both_ways(&recorder, &accepted).await;
}

#[tokio::test]
async fn sendto_the_peer_under_another_pid_is_written_on_the_circuit_under_it() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.bound_with_pidincl().await;
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    let sent = Call::SendTo { flags: 0, address: to_n0call(), payload: b"\xccip".to_vec() };
    let reply = Reply::Done { result: 3, data: Vec::new() };
    assert_eq!(lsockemud.call(&socket, sent).await, reply);
    let written = until(|| Some(recorder.written_under(0)).filter(|sent| !sent.is_empty()));
    assert_eq!(written.await, [under(0xCC, b"ip")]);
}

#[tokio::test]
async fn a_long_packet_is_split_as_text_and_dropped_whole_under_another_pid() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.bound_with_pidincl().await;
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    send(&socket, &[&[0xCC][..], &[b'x'; 257]].concat(), None);
    send(&socket, &[&[0xF0][..], &[b'x'; 257]].concat(), None);
    assert_eq!(written(&recorder, 2).await, [&[b'x'; 256][..], b"x"]);
    assert_eq!(recorder.written_under(0), []);
}
