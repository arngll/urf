// SPDX-License-Identifier: ISC

use super::*;

const SIOCAX25CTLCON: u64 = 0x89e8;
const AX25_PACLEN_COMMAND: u32 = 10;
const AX25_KILL: u32 = 99;

fn ctl(source: [u8; 7], command: u32, argument: u64) -> Call {
    let addresses = [&KZ2X_1[..], &source, &N0CALL, &[0; 3]].concat();
    let mut octets =
        [&addresses[..], &command.to_le_bytes(), &[0; 4], &argument.to_le_bytes()].concat();
    octets.push(1);
    octets.extend(G4KLX);
    octets.resize(104, 0);
    Call::Ioctl { request: SIOCAX25CTLCON, argument: octets }
}

#[tokio::test]
async fn ax25_kill_from_another_socket_disconnects_the_circuit_and_its_socket_reads_end_of_file() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    let other = lsockemud.ax25().await;
    assert_eq!(lsockemud.call(&other, ctl(KZ2X_7, AX25_KILL, 0)).await, done(&[]));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(recorder.disconnects(0), 1);
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn ax25_kill_asked_on_the_circuits_own_socket_disconnects_it() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    assert_eq!(lsockemud.call(&socket, ctl(KZ2X_7, AX25_KILL, 0)).await, done(&[]));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(recorder.disconnects(0), 1);
}

#[tokio::test]
async fn siocax25ctlcon_on_a_datagram_socket_reaches_the_circuit_of_a_sequenced_packet_socket() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    let (datagram, _) = lsockemud.made(AF_AX25, SOCK_DGRAM, 0).await;
    let paclen = ctl(KZ2X_7, AX25_PACLEN_COMMAND, 128);
    assert_eq!(lsockemud.call(&datagram, paclen).await, done(&[]));
    let set = option(v1::ax25::option::Value::Paclen(128));
    until(|| Some(recorder.options(0)).filter(|options| options.contains(&set))).await;
    let read_back = Call::GetSockOpt { level: SOL_AX25, name: AX25_PACLEN, length: 4 };
    assert_eq!(lsockemud.call(&socket, read_back).await, done(&128_u32.to_le_bytes()));
}

#[tokio::test]
async fn siocax25ctlcon_naming_no_circuit_of_lsockemuds_is_enotconn() {
    let (lsockemud, recorder, _socket) = on_a_circuit().await;
    let other = lsockemud.ax25().await;
    let elsewhere = ctl(KZ2X_1, AX25_KILL, 0);
    assert_eq!(lsockemud.call(&other, elsewhere).await, failed(libc::ENOTCONN));
    assert_eq!(recorder.disconnects(0), 0);
}

#[tokio::test]
async fn a_value_out_of_the_kernels_bounds_is_einval_from_the_circuits_socket() {
    let (lsockemud, _recorder, _socket) = on_a_circuit().await;
    let other = lsockemud.ax25().await;
    let paclen = ctl(KZ2X_7, AX25_PACLEN_COMMAND, 15);
    assert_eq!(lsockemud.call(&other, paclen).await, failed(libc::EINVAL));
}

async fn closing() -> (Lsockemud, Recorder, String) {
    let (lsockemud, recorder, socket) = on_a_circuit_taking_no_writes().await;
    let cookie = sockopt::socket_cookie(&socket).unwrap();
    drop(socket);
    let line = |paclen| {
        format!(
            "{cookie:016x} ax0 KZ2X-7 N0CALL-0,G4KLX-0 2 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 {paclen} 0 0 0\n"
        )
    };
    lsockemud.until_file_reads(b"/proc/net/ax25", &line(256)).await;
    (lsockemud, recorder, line(128))
}

#[tokio::test]
async fn siocax25ctlcon_reaches_a_circuit_whose_socket_is_closed_and_sets_its_option() {
    let (lsockemud, _recorder, at_paclen_128) = closing().await;
    let other = lsockemud.ax25().await;
    let paclen = ctl(KZ2X_7, AX25_PACLEN_COMMAND, 128);
    assert_eq!(lsockemud.call(&other, paclen).await, done(&[]));
    assert_eq!(lsockemud.file(b"/proc/net/ax25").await, at_paclen_128);
}

#[tokio::test]
async fn ax25_kill_on_a_circuit_whose_socket_is_closed_takes_its_line_away_at_once() {
    let (lsockemud, recorder, _) = closing().await;
    let other = lsockemud.ax25().await;
    assert_eq!(lsockemud.call(&other, ctl(KZ2X_7, AX25_KILL, 0)).await, done(&[]));
    assert_eq!(lsockemud.file(b"/proc/net/ax25").await, "");
    let again = lsockemud.call(&other, ctl(KZ2X_7, AX25_KILL, 0)).await;
    assert_eq!(again, failed(libc::ENOTCONN));
    assert_eq!(recorder.disconnects(0), 0);
    recorder.take_writes();
    until(|| (recorder.disconnects(0) == 1).then_some(())).await;
}

async fn killed_while_packetd_holds_the_circuit() -> (Lsockemud, Recorder, OwnedFd) {
    let (lsockemud, recorder, socket) = on_a_circuit_taking_no_writes().await;
    let other = lsockemud.ax25().await;
    assert_eq!(lsockemud.call(&other, ctl(KZ2X_7, AX25_KILL, 0)).await, done(&[]));
    (lsockemud, recorder, socket)
}

#[tokio::test]
async fn after_ax25_kill_a_read_is_enetreset_once_while_packetd_still_holds_the_circuit() {
    let (lsockemud, recorder, socket) = killed_while_packetd_holds_the_circuit().await;
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENETRESET));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    assert_eq!(recorder.disconnects(0), 0);
}

#[tokio::test]
async fn after_ax25_kill_the_socket_answers_while_packetd_still_holds_the_circuit() {
    let (lsockemud, recorder, socket) = killed_while_packetd_holds_the_circuit().await;
    let line = format!(
        "{:016x} ax0 KZ2X-7 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 {}\n",
        sockopt::socket_cookie(&socket).unwrap(),
        inode(&socket),
    );
    assert_eq!(lsockemud.file(b"/proc/net/ax25").await, line);
    let other = lsockemud.ax25().await;
    let again = lsockemud.call(&other, ctl(KZ2X_7, AX25_KILL, 0)).await;
    assert_eq!(again, failed(libc::ENOTCONN));
    let name = done(&sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]));
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, name);
    assert_eq!(recorder.disconnects(0), 0);
}

#[tokio::test]
async fn packetd_ending_a_circuit_already_killed_shows_the_program_nothing_more() {
    let (lsockemud, recorder, socket) = killed_while_packetd_holds_the_circuit().await;
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&libc::ENETRESET.to_le_bytes()));
    recorder.send_on(0, bytes::Bytes::from_static(b"late"));
    recorder.ends(0, calls::Cause::Protocol(ax25::wire::Ended::TimedOut));
    assert!(!readable_within(&socket, HELD_OFF).await, "more to read");
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn a_socket_closed_after_ax25_kill_has_no_line_and_its_circuit_is_still_disconnected() {
    let (lsockemud, recorder, socket) = killed_while_packetd_holds_the_circuit().await;
    let live = lsockemud.table.live();
    let closing = Cookie::of(&socket).unwrap();
    drop(socket);
    lsockemud.until_file_reads(b"/proc/net/ax25", "").await;
    assert!(live.borrow().contains(&closing), "the circuit had already ended");
    recorder.take_writes();
    until(|| (recorder.disconnects(0) == 1).then_some(())).await;
    until(|| (!live.borrow().contains(&closing)).then_some(())).await;
}
