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
