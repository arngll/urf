// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::ax25::wire::NeighborLinked;
use urf::netrom::routing::{Destination, Obsolescence, Quality, Word};
use urf::netrom::wire::{Caller, Established, NeighborSettings};
use urf::netrom::{self, Alias};
use urf::packet::calls;
use urf::station::wire::{Neighbor, NeighborOptions, NeighborStatus, Routes};

use super::*;
use crate::testing::addresses::{KZ2X_2, KZ2X_2_WRITTEN};
use crate::testing::sockaddr_netrom;

const SOL_NETROM: i32 = 259;
const NETROM_T1: i32 = 1;
const NETROM_T2: i32 = 2;
const NETROM_N2: i32 = 3;
const NETROM_T4: i32 = 6;
const NETROM_IDLE: i32 = 7;

const NR_HEADER: &str = "user_addr dest_node src_node  dev    my  your  st  vs  vr  va    t1     t2     t4      idle   n2  wnd Snd-Q Rcv-Q inode\n";

impl Lsockemud {
    async fn netrom(&self) -> OwnedFd {
        self.made(AF_NETROM, SOCK_SEQPACKET, 0).await.0
    }

    async fn bound_to_nr0(&self) -> OwnedFd {
        let socket = self.netrom().await;
        assert_eq!(self.call(&socket, bind(sockaddr_netrom(KZ2X_2, 0, &[]))).await, done(&[]));
        socket
    }

    async fn listening_on_nr0(&self, backlog: i32) -> OwnedFd {
        let socket = self.bound_to_nr0().await;
        self.listen(&socket, backlog).await;
        socket
    }
}

fn unconnected_after_a_call_on_nr0(socket: &OwnedFd) -> String {
    format!(
        "KZ2X-2    *         KZ2X-2    nr0  00/00 00/00  0   0   0   0   0/120  0/05   0/180   0/000  0/03   4     0     0 {}\n",
        inode(socket)
    )
}

fn to_node() -> Vec<u8> {
    sockaddr_netrom(N0CALL, 0, &[])
}

fn nr0_name() -> Vec<u8> {
    sockaddr_netrom(KZ2X_2_WRITTEN, 0, &[])[..16].to_vec()
}

fn netrom_option(name: i32, value: u32) -> Call {
    Call::SetSockOpt { level: SOL_NETROM, name, value: value.to_le_bytes().to_vec() }
}

fn netrom_option_of(name: i32) -> Call {
    Call::GetSockOpt { level: SOL_NETROM, name, length: 4 }
}

fn acceptconn() -> Call {
    Call::GetSockOpt { level: SOL_SOCKET, name: SO_ACCEPTCONN, length: 4 }
}

fn held(callsign: &str, ssid: u32, advertise: &[&str]) -> v1::BindRequest {
    let advertise = advertise.iter().map(|&alias| v1::netrom::Advertisement {
        alias: Some(v1::netrom::Alias { alias: alias.to_owned() }),
        quality: 255,
    });
    let name = v1::netrom::Name {
        station: Some(v1::ax25::Pattern { callsign: callsign.to_owned(), ssid: Some(ssid) }),
        advertise: advertise.collect(),
        families: Vec::new(),
    };
    let bind = v1::netrom::Bind { name: Some(name), backlog: None, answer_time: None };
    v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Netrom(bind)) }
}

fn no_address() -> v1::BindRequest {
    let bind = v1::netrom::Bind { name: Some(v1::netrom::Name::default()), ..Default::default() };
    v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Netrom(bind)) }
}

fn released(descriptor: &'static [u8]) -> v1::CloseRequest {
    let endpoint = v1::netrom::Endpoint { descriptor: Bytes::from_static(descriptor) };
    v1::CloseRequest { endpoint: Some(v1::close_request::Endpoint::Netrom(endpoint)) }
}

fn seconds(seconds: i64) -> prost_types::Duration {
    prost_types::Duration { seconds, nanos: 0 }
}

fn setting(value: v1::netrom::option::Value) -> v1::netrom::Option {
    v1::netrom::Option { value: Some(value) }
}

fn node_called(user: &str, options: Vec<v1::netrom::Option>) -> v1::netrom::ConnectRequest {
    let descriptor = Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1]);
    let dial = v1::netrom::Dial {
        destination: Some(v1::netrom::dial::Destination::Node(address("N0CALL"))),
        user: Some(id(user).into()),
        through: None,
        options,
    };
    v1::netrom::ConnectRequest {
        endpoint: Some(v1::netrom::Endpoint { descriptor }),
        dial: Some(dial),
    }
}

fn through() -> NeighborLinked {
    let link = Link {
        port: "vhf".parse::<port::Name>().unwrap(),
        medium: Medium::Wire,
        bit_rate: 1200,
        largest_frame: 330,
    };
    NeighborLinked { neighbor: id("N0CALL"), link, local: id("KZ2X") }
}

fn circuit() -> Established {
    Established {
        remote: netrom::wire::Address { node: id("N0CALL"), user: id("N0CALL") },
        local: netrom::wire::Address { node: id("KZ2X"), user: id("KZ2X-2") },
        window: 4,
        largest_packet: 32_639,
        through: through(),
    }
}

fn caller() -> Caller {
    Caller {
        remote: netrom::wire::Address { node: id("N0CALL"), user: id("G4KLX") },
        local: id("KZ2X-2"),
        window: 4,
        through: through(),
    }
}

fn answered_with(ringing: &'static [u8], options: Vec<v1::netrom::Option>) -> v1::AnswerRequest {
    let ringing = Some(v1::netrom::Ringing { descriptor: Bytes::from_static(ringing) });
    let answer = v1::netrom::Answer { ringing, options };
    v1::AnswerRequest { protocol: Some(v1::answer_request::Protocol::Netrom(answer)) }
}

fn rejected_call(ringing: &'static [u8]) -> v1::RejectRequest {
    let ringing = v1::netrom::Ringing { descriptor: Bytes::from_static(ringing) };
    let reject = v1::netrom::Reject { call: Some(v1::netrom::reject::Call::Ringing(ringing)) };
    v1::RejectRequest { protocol: Some(v1::reject_request::Protocol::Netrom(reject)) }
}

fn timed_out() -> v1::netrom::connect_event::Event {
    let reason = v1::netrom::not_connected::Reason::TimedOut.into();
    let cause = v1::netrom::failed::Cause::Netrom(v1::netrom::NotConnected { reason });
    v1::netrom::connect_event::Event::Failed(v1::netrom::Failed { cause: Some(cause) })
}

fn associated() -> Vec<User> {
    vec![User { uid: getuid(), id: id("KZ2X-3") }]
}

async fn on_a_netrom_circuit() -> (Lsockemud, Recorder, OwnedFd) {
    let (lsockemud, recorder) = recorded().await;
    let socket = connected_on_a_netrom_circuit(&lsockemud, &recorder).await;
    (lsockemud, recorder, socket)
}

async fn on_a_netrom_circuit_taking_no_writes() -> (Lsockemud, Recorder, OwnedFd) {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_writes();
    let socket = connected_on_a_netrom_circuit(&lsockemud, &recorder).await;
    (lsockemud, recorder, socket)
}

async fn connected_on_a_netrom_circuit(lsockemud: &Lsockemud, recorder: &Recorder) -> OwnedFd {
    recorder.netrom_circuits_as(Some(circuit()));
    let socket = lsockemud.bound_to_nr0().await;
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, done(&[]));
    socket
}

async fn closes(recorder: &Recorder) -> Vec<v1::CloseRequest> {
    until(|| Some(recorder.closes()).filter(|closes| !closes.is_empty())).await
}

#[tokio::test]
async fn a_netrom_socket_of_a_protocol_other_than_0_or_of_another_type_is_esocktnosupport() {
    let lsockemud = lsockemud().await;
    for (kind, protocol) in [(SOCK_SEQPACKET, 1), (SOCK_RAW, 0), (SOCK_STREAM, 1)] {
        let refused = lsockemud.refuses(AF_NETROM, kind, protocol).await;
        assert_eq!(refused, failed(libc::ESOCKTNOSUPPORT), "{kind} {protocol}");
    }
}

#[tokio::test]
async fn an_unbound_netrom_socket_is_named_by_its_family_alone_and_has_no_peer() {
    let lsockemud = lsockemud().await;
    let socket = lsockemud.netrom().await;
    let unbound = [0x06, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&unbound));
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn a_bind_to_nr0_holds_nothing_at_packetd_and_names_the_socket_for_nr0s_address() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.bound_to_nr0().await;
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&nr0_name()));
    assert_eq!(recorder.binds(), Vec::new());
}

#[tokio::test]
async fn a_blocking_connect_calls_the_node_for_nr0s_address_and_holds_no_address() {
    let (lsockemud, recorder, socket) = on_a_netrom_circuit().await;
    assert_eq!(recorder.binds(), vec![no_address()]);
    assert_eq!(recorder.netrom_connects(), vec![node_called("KZ2X-2", Vec::new())]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&nr0_name()));
    let peer = sockaddr_netrom(KZ2X_2_WRITTEN, 1, &[N0CALL_WRITTEN]);
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, done(&peer));
}

#[tokio::test]
async fn a_connect_on_an_unbound_socket_calls_the_node_for_the_associated_user_and_holds_no_address()
 {
    let (lsockemud, recorder) = recorded_with_users(associated()).await;
    recorder.netrom_circuits_as(Some(circuit()));
    let socket = lsockemud.netrom().await;
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, done(&[]));
    assert_eq!(recorder.binds(), vec![no_address()]);
    assert_eq!(recorder.netrom_connects(), vec![node_called("KZ2X-3", Vec::new())]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&nr0_name()));
    let peer = sockaddr_netrom(KZ2X_3_WRITTEN, 1, &[N0CALL_WRITTEN]);
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, done(&peer));
}

#[tokio::test]
async fn a_blocking_connect_the_far_end_refuses_is_econnrefused_and_leaves_the_socket_bound() {
    let (lsockemud, _recorder) = recorded().await;
    let socket = lsockemud.bound_to_nr0().await;
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, failed(libc::ECONNREFUSED));
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&nr0_name()));
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn a_blocking_connect_that_times_out_is_etimedout() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    recorder.hold_calls();
    let socket = lsockemud.bound_to_nr0().await;
    let connecting = lsockemud.asking_meanwhile(&socket, connect(to_node()));
    until(|| (recorder.netrom_connects().len() == 1).then_some(())).await;
    recorder.netrom_tells_held(0, timed_out());
    let answer = tokio::time::timeout(PATIENCE, connecting).await.unwrap().unwrap();
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ETIMEDOUT)));
}

#[tokio::test]
async fn a_blocking_connect_given_up_on_whose_call_connects_is_0_to_the_next_connect() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    recorder.hold_calls();
    let socket = lsockemud.bound_to_nr0().await;
    lsockemud.give_up_on(&socket, connect(to_node())).await;
    until(|| (recorder.netrom_connects().len() == 1).then_some(())).await;
    recorder.connects_held(0);
    let answered = lsockemud.connect_once_placed(&socket, to_node(), libc::EALREADY).await;
    assert_eq!(answered, done(&[]));
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, failed(libc::EISCONN));
}

#[tokio::test]
async fn a_blocking_connect_given_up_on_whose_call_times_out_leaves_so_error_and_econnrefused_once()
{
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    recorder.hold_calls();
    let socket = lsockemud.bound_to_nr0().await;
    lsockemud.give_up_on(&socket, connect(to_node())).await;
    until(|| (recorder.netrom_connects().len() == 1).then_some(())).await;
    recorder.netrom_tells_held(0, timed_out());
    let answered = lsockemud.connect_once_placed(&socket, to_node(), libc::EALREADY).await;
    assert_eq!(answered, failed(libc::ECONNREFUSED));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[110, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_node())).await, Reply::Fill);
    until(|| (recorder.netrom_connects().len() == 2).then_some(())).await;
}

#[tokio::test]
async fn a_blocking_connect_given_up_on_before_its_call_finds_no_route_leaves_the_errno_in_so_error()
 {
    let (lsockemud, recorder) = recorded().await;
    recorder.no_route_to(vec![id("N0CALL")]);
    let socket = lsockemud.bound_to_nr0().await;
    let handle = lsockemud.table.find(Cookie::of(&socket).unwrap()).await.unwrap();
    drop(handle.ask(connect(to_node()), getuid()).await);
    lsockemud.until_answered(&socket, so_error(), &done(&[101, 0, 0, 0])).await;
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, failed(libc::ECONNREFUSED));
    assert_eq!(recorder.netrom_connects(), vec![node_called("KZ2X-2", Vec::new())]);
}

#[tokio::test]
async fn an_interrupted_blocking_connect_whose_call_connected_meanwhile_is_0() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    recorder.hold_calls();
    let socket = lsockemud.bound_to_nr0().await;
    let connecting = lsockemud.asking(&socket, connect(to_node()));
    until(|| (recorder.netrom_connects().len() == 1).then_some(())).await;
    recorder.connects_held(0);
    lsockemud.until_answered(&socket, connect(to_node()), &failed(libc::EISCONN)).await;
    connecting.interrupt();
    assert_eq!(connecting.replied().await, done(&[]));
    connecting.heard_nothing_more().await;
}

#[tokio::test]
async fn an_interrupted_blocking_connect_whose_call_failed_meanwhile_is_the_calls_errno_once() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_to_nr0().await;
    let connecting = lsockemud.asking(&socket, connect(to_node()));
    until(|| (recorder.netrom_connects().len() == 1).then_some(())).await;
    recorder.netrom_tells_held(0, timed_out());
    let unplaced = format!("{NR_HEADER}{}", unconnected_after_a_call_on_nr0(&socket));
    lsockemud.until_file_reads(b"/proc/net/nr", &unplaced).await;
    connecting.interrupt();
    assert_eq!(connecting.replied().await, failed(libc::ETIMEDOUT));
    connecting.heard_nothing_more().await;
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn an_interrupted_blocking_connect_still_placed_is_fill_then_ealready_to_filled_and_to_connect()
 {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    recorder.hold_calls();
    let socket = lsockemud.bound_to_nr0().await;
    let connecting = lsockemud.asking(&socket, connect(to_node()));
    until(|| (recorder.netrom_connects().len() == 1).then_some(())).await;
    connecting.interrupt();
    assert_eq!(connecting.replied().await, Reply::Fill);
    let count = fill(&socket);
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EALREADY));
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, failed(libc::EALREADY));
    assert!(!writable_within(&socket, Duration::ZERO).await);
    recorder.connects_held(0);
    assert!(writable_within(&socket, PATIENCE).await);
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, done(&[]));
}

#[tokio::test]
async fn a_blocking_connect_to_a_node_packetd_has_no_route_to_is_enetunreach() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    recorder.no_route_to(vec![id("N0CALL")]);
    let socket = lsockemud.bound_to_nr0().await;
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, failed(libc::ENETUNREACH));
    assert_eq!(recorder.netrom_connects(), vec![node_called("KZ2X-2", Vec::new())]);
}

#[tokio::test]
async fn a_connect_places_its_call_while_another_client_holds_nr0s_address() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    recorder.refuse_binds_at(vec![id("KZ2X-2").into()]);
    let socket = lsockemud.bound_to_nr0().await;
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, done(&[]));
    assert_eq!(recorder.binds(), vec![no_address()]);
    assert_eq!(recorder.netrom_connects(), vec![node_called("KZ2X-2", Vec::new())]);
}

#[tokio::test]
async fn a_connect_that_finds_no_route_leaves_the_socket_bound_and_a_later_one_connects() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    recorder.no_route_to(vec![id("N0CALL")]);
    let socket = lsockemud.bound_to_nr0().await;
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, failed(libc::ENETUNREACH));
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&nr0_name()));
    recorder.no_route_to(Vec::new());
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, done(&[]));
    assert_eq!(recorder.binds(), vec![no_address(), no_address()]);
}

#[tokio::test]
async fn a_nonblocking_connect_is_fill_then_einprogress_and_writable_once_the_call_connects() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    recorder.hold_calls();
    let socket = lsockemud.bound_to_nr0().await;
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_node())).await, Reply::Fill);
    let count = fill(&socket);
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EINPROGRESS));
    until(|| (recorder.netrom_connects().len() == 1).then_some(())).await;
    assert!(!writable_within(&socket, Duration::ZERO).await);
    recorder.connects_held(0);
    assert!(writable_within(&socket, PATIENCE).await);
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, done(&[]));
    let peer = sockaddr_netrom(KZ2X_2_WRITTEN, 1, &[N0CALL_WRITTEN]);
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, done(&peer));
}

#[tokio::test]
async fn a_nonblocking_connect_that_finds_no_route_reports_enetunreach_through_so_error() {
    let (lsockemud, recorder) = recorded().await;
    recorder.no_route_to(vec![id("N0CALL")]);
    let socket = lsockemud.bound_to_nr0().await;
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_node())).await, Reply::Fill);
    let count = fill(&socket);
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EINPROGRESS));
    assert!(writable_within(&socket, PATIENCE).await);
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[101, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    assert_eq!(recorder.netrom_connects(), vec![node_called("KZ2X-2", Vec::new())]);
}

#[tokio::test]
async fn a_connect_carries_the_netrom_options_set_before_it_and_each_reads_back_as_set() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    let socket = lsockemud.bound_to_nr0().await;
    let options =
        [(NETROM_T1, 30), (NETROM_T2, 3), (NETROM_N2, 5), (NETROM_T4, 60), (NETROM_IDLE, 10)];
    for (name, value) in options {
        assert_eq!(lsockemud.call(&socket, netrom_option(name, value)).await, done(&[]));
    }
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, done(&[]));
    let carried = vec![
        setting(v1::netrom::option::Value::T1(seconds(30))),
        setting(v1::netrom::option::Value::N2(5)),
        setting(v1::netrom::option::Value::Busy(seconds(60))),
        setting(v1::netrom::option::Value::Idle(seconds(600))),
    ];
    assert_eq!(recorder.netrom_connects(), vec![node_called("KZ2X-2", carried)]);
    for (name, value) in options {
        let read = lsockemud.call(&socket, netrom_option_of(name)).await;
        assert_eq!(read, done(&value.to_le_bytes()), "{name}");
    }
}

#[tokio::test]
async fn an_option_set_on_a_connected_socket_is_set_on_its_circuit_but_netrom_t2() {
    let (lsockemud, recorder, socket) = on_a_netrom_circuit().await;
    assert_eq!(lsockemud.call(&socket, netrom_option(NETROM_T2, 4)).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, netrom_option(NETROM_N2, 12)).await, done(&[]));
    let options =
        until(|| Some(recorder.netrom_options(0)).filter(|options| !options.is_empty())).await;
    assert_eq!(options, vec![setting(v1::netrom::option::Value::N2(12))]);
}

#[tokio::test]
async fn packets_cross_a_netrom_circuit_both_ways_and_a_long_write_goes_to_packetd_whole() {
    let (_lsockemud, recorder, socket) = on_a_netrom_circuit().await;
    let long: Vec<u8> = (0..600u32).map(|n| (n % 251) as u8).collect();
    send(&socket, b"one\r", None);
    send(&socket, &long, None);
    assert_eq!(written(&recorder, 2).await, [&b"one\r"[..], &long[..]]);
    recorder.send_on(0, Bytes::from_static(b"hello\r"));
    recorder.send_on(0, Bytes::from_static(b"there\r"));
    assert_eq!(read(&socket, 2).await, [&b"hello\r"[..], b"there\r"]);
}

#[tokio::test]
async fn the_far_end_disconnecting_gives_end_of_file() {
    let (lsockemud, recorder, socket) = on_a_netrom_circuit().await;
    recorder.close(0);
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn an_empty_read_on_a_connected_socket_is_an_empty_packet_and_once_it_has_ended_enotconn() {
    let (lsockemud, recorder, socket) = on_a_netrom_circuit().await;
    assert_eq!(lsockemud.empty_read(&socket, false, LATER).await, done(&[]));
    recorder.close(0);
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, LATER).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn the_programs_close_disconnects_the_circuit_whose_endpoint_was_closed_once_it_was_up() {
    let (lsockemud, recorder, socket) = on_a_netrom_circuit().await;
    let mut live = lsockemud.table.live();
    send(&socket, b"last\r", None);
    forgotten(&mut live, socket).await;
    assert_eq!(recorder.written(0), [&b"last\r"[..]]);
    assert_eq!(recorder.disconnects(0), 1);
    assert_eq!(closes(&recorder).await, vec![released(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn listen_holds_nr0s_address_advertising_its_alias() {
    let (lsockemud, recorder) = recorded().await;
    let listener = lsockemud.listening_on_nr0(5).await;
    assert_eq!(recorder.binds(), vec![held("KZ2X", 2, &["KZNODE"])]);
    assert_eq!(lsockemud.call(&listener, acceptconn()).await, done(&[1, 0, 0, 0]));
}

#[tokio::test]
async fn listen_whose_name_packetd_refuses_is_eaddrinuse_and_leaves_the_socket_not_listening() {
    let (lsockemud, recorder) = recorded().await;
    recorder.refuse_binds_at(vec![id("KZ2X-2").into()]);
    let socket = lsockemud.bound_to_nr0().await;
    let reply = lsockemud.call(&socket, Call::Listen { backlog: 5 }).await;
    assert_eq!(reply, failed(libc::EADDRINUSE));
    assert_eq!(lsockemud.call(&socket, acceptconn()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn a_socket_that_listens_unbound_holds_nothing_until_bound_and_then_listens_at_nr0() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    let socket = lsockemud.netrom().await;
    lsockemud.listen(&socket, 5).await;
    assert_eq!(recorder.binds(), Vec::new());
    assert_eq!(lsockemud.call(&socket, bind(sockaddr_netrom(KZ2X_2, 0, &[]))).await, done(&[]));
    assert_eq!(recorder.binds(), vec![held("KZ2X", 2, &["KZNODE"])]);
    recorder.netrom_rings(0, caller());
    assert!(accept(&socket).await.attached.is_some());
}

#[tokio::test]
async fn a_bind_after_listening_unbound_whose_name_packetd_refuses_is_eaddrinuse() {
    let (lsockemud, recorder) = recorded().await;
    recorder.refuse_binds_at(vec![id("KZ2X-2").into()]);
    let socket = lsockemud.netrom().await;
    lsockemud.listen(&socket, 5).await;
    let reply = lsockemud.call(&socket, bind(sockaddr_netrom(KZ2X_2, 0, &[]))).await;
    assert_eq!(reply, failed(libc::EADDRINUSE));
}

#[tokio::test]
async fn a_socket_refused_for_its_associated_user_that_then_listens_holds_nr0s_address_alone() {
    let (lsockemud, recorder) = recorded_with_users(associated()).await;
    let socket = lsockemud.bound_to_nr0().await;
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, failed(libc::ECONNREFUSED));
    lsockemud.listen(&socket, 5).await;
    let binds = vec![no_address(), held("KZ2X", 2, &["KZNODE"])];
    assert_eq!(recorder.binds(), binds);
    assert_eq!(recorder.closes(), vec![released(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn a_call_is_answered_with_the_listeners_options_and_accept_gives_the_callers_user_and_node()
{
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    let listener = lsockemud.bound_to_nr0().await;
    for (name, value) in [(NETROM_N2, 5), (NETROM_T2, 3)] {
        assert_eq!(lsockemud.call(&listener, netrom_option(name, value)).await, done(&[]));
    }
    lsockemud.listen(&listener, 5).await;
    recorder.netrom_rings(0, caller());
    let options = vec![setting(v1::netrom::option::Value::N2(5))];
    let expected = answered_with(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3], options);
    assert_eq!(answers(&recorder, 1).await, vec![expected]);
    let Message { data, attached } = accept(&listener).await;
    let caller = sockaddr_netrom(G4KLX_WRITTEN, 1, &[N0CALL_WRITTEN]);
    assert_eq!(data, caller);
    let accepted = attached.unwrap();
    assert_eq!(name_of(&accepted), named(&accepted, "netrom/seqpacket"));
    assert_eq!(lsockemud.call(&accepted, Call::GetSockName).await, done(&nr0_name()));
    assert_eq!(lsockemud.call(&accepted, Call::GetPeerName).await, done(&caller));
    let n2 = lsockemud.call(&accepted, netrom_option_of(NETROM_N2)).await;
    assert_eq!(n2, done(&[5, 0, 0, 0]));
}

#[tokio::test]
async fn an_accepted_netrom_socket_carries_packets_both_ways_and_its_close_disconnects() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    let listener = lsockemud.listening_on_nr0(5).await;
    recorder.netrom_rings(0, caller());
    let accepted = accept(&listener).await.attached.unwrap();
    send(&accepted, b"welcome\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"welcome\r"[..]]);
    recorder.send_on(0, Bytes::from_static(b"hello\r"));
    assert_eq!(read(&accepted, 1).await, [b"hello\r"]);
    let mut live = lsockemud.table.live();
    forgotten(&mut live, accepted).await;
    assert_eq!(recorder.disconnects(0), 1);
}

#[tokio::test]
async fn a_call_to_nr0_after_its_listener_closed_is_refused_while_an_accepted_socket_has_its_name()
{
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    let listener = lsockemud.listening_on_nr0(5).await;
    recorder.netrom_rings(0, caller());
    let accepted = accept(&listener).await.attached.unwrap();
    let mut live = lsockemud.table.live();
    forgotten(&mut live, listener).await;
    recorder.netrom_rings(0, caller());
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| !rejects.is_empty())).await;
    assert_eq!(rejects, vec![rejected_call(&[b'r', 0, 0, 0, 0, 0, 0, 0, 7])]);
    assert_eq!(recorder.closes(), Vec::new());
    forgotten(&mut live, accepted).await;
    assert_eq!(closes(&recorder).await, vec![released(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn with_a_backlog_of_1_and_two_calls_waiting_a_third_is_refused_until_one_is_accepted() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    let listener = lsockemud.listening_on_nr0(1).await;
    for _ in 0..3 {
        recorder.netrom_rings(0, caller());
    }
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| !rejects.is_empty())).await;
    assert_eq!(rejects, vec![rejected_call(&[b'r', 0, 0, 0, 0, 0, 0, 0, 7])]);
    let _first = accept(&listener).await;
    recorder.netrom_rings(0, caller());
    let answered = vec![
        answered_with(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3], Vec::new()),
        answered_with(&[b'r', 0, 0, 0, 0, 0, 0, 0, 5], Vec::new()),
        answered_with(&[b'r', 0, 0, 0, 0, 0, 0, 0, 13], Vec::new()),
    ];
    assert_eq!(answers(&recorder, 3).await, answered);
    assert_eq!(recorder.rejects().len(), 1);
}

fn routes() -> Routes {
    let route =
        |station, aliases: &[&str], neighbor, port: &str, quality, obsolescence| Destination {
            station: id(station),
            aliases: aliases.iter().map(|alias| Alias::new(alias).unwrap()).collect(),
            neighbor: id(neighbor),
            quality: Quality::new(quality).unwrap(),
            word: Word::Netrom { obsolescence: Obsolescence::count(obsolescence).unwrap() },
            port: port.parse::<port::Name>().unwrap(),
        };
    Routes {
        destinations: vec![
            route("KZ2Y", &["KZYNOD"], "KZ2Y", "vhf", 192, 5),
            route("G4KLX", &[], "N0CALL", "hf", 100, 3),
        ],
        ..Routes::default()
    }
}

fn neighbor_heard(address: &str, port: &str, quality: Option<u8>) -> NeighborStatus {
    NeighborStatus {
        neighbor: Neighbor {
            port: port.parse::<port::Name>().unwrap(),
            address: id(address),
            via: Digipeaters::DIRECT,
            mode: None,
            netrom: None,
            max_calls: None,
            options: NeighborOptions::default(),
        },
        configured: false,
        heard_in: None,
        last_heard: None,
        frames_sent: 0,
        frames_received: 0,
        bytes_sent: 0,
        bytes_received: 0,
        conditions: None,
        quality,
        rose: None,
        opening: None,
    }
}

fn neighbors_heard() -> Vec<NeighborStatus> {
    let mut locked = neighbor_heard("N0CALL", "hf", Some(150));
    locked.neighbor.netrom = Some(NeighborSettings { quality: Quality::new(150), inp3: None });
    vec![neighbor_heard("KZ2Y", "vhf", Some(192)), locked, neighbor_heard("W1AW", "vhf", None)]
}

#[tokio::test]
async fn proc_net_nr_nodes_and_nr_neigh_are_packetds_routes_and_netrom_neighbors_numbered_alike() {
    let (lsockemud, recorder) = recorded().await;
    recorder.routes_as(routes());
    recorder.neighbors_as(neighbors_heard());
    let nodes = concat!(
        "callsign  mnemonic w n qual obs neigh qual obs neigh qual obs neigh\n",
        "KZ2Y-0    KZYNOD   1 1  192   5 00001\n",
        "G4KLX-0   *        1 1  100   3 00002\n",
    );
    let neighbors = concat!(
        "addr  callsign  dev  qual lock count failed digipeaters\n",
        "00001 KZ2Y-0    ax0   192    0     1      0\n",
        "00002 N0CALL-0  ax1   150    1     1      0\n",
    );
    assert_eq!(lsockemud.file(b"/proc/net/nr_nodes").await, nodes);
    assert_eq!(lsockemud.file(b"/proc/net/nr_neigh").await, neighbors);
    assert_eq!(lsockemud.file(b"/proc/net/nr_nodes").await, nodes);
}

#[tokio::test]
async fn the_netrom_files_are_enetdown_while_packetd_is_out_of_reach() {
    let lsockemud = without_packetd().await;
    for path in [&b"/proc/net/nr_nodes"[..], b"/proc/net/nr_neigh"] {
        let answer = lsockemud.ask(Request::Open { path: path.to_vec() }, None).await;
        assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENETDOWN)), "{path:?}");
        assert!(answer.attached.is_none());
    }
}

#[tokio::test]
async fn proc_net_nr_has_its_header_and_a_line_for_each_bound_netrom_socket_newest_first() {
    let (lsockemud, recorder, connected) = on_a_netrom_circuit().await;
    let sequence = SequenceNumbers { send: 200, receive: 17, acknowledged: 198 };
    recorder.figures_as(Some(Figures { sequence, ..Figures::default() }));
    let listener = lsockemud.listening_on_nr0(5).await;
    let _unbound = lsockemud.netrom().await;
    let _ax25 = lsockemud.bound_on_vhf().await;
    let expected = [
        "user_addr dest_node src_node  dev    my  your  st  vs  vr  va    t1     t2     t4      idle   n2  wnd Snd-Q Rcv-Q inode\n",
        &format!(
            "*         *         KZ2X-2    nr0  00/00 00/00  0   0   0   0   0/120  0/05   0/180   0/000  0/03   4     0     0 {}\n",
            inode(&listener)
        ),
        &format!(
            "KZ2X-2    N0CALL-0  KZ2X-2    nr0  00/00 00/00  3 200  17 198   0/120  0/05   0/180   0/000  0/03   4     0     0 {}\n",
            inode(&connected)
        ),
    ]
    .concat();
    assert_eq!(lsockemud.file(b"/proc/net/nr").await, expected);
}

#[tokio::test]
async fn a_read_waiting_when_the_netrom_circuit_timed_out_is_etimedout_once_and_then_enotconn() {
    let (lsockemud, recorder, socket) = on_a_netrom_circuit().await;
    recorder.netrom_ends(0, calls::Cause::Protocol(netrom::wire::Ended::TimedOut));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ETIMEDOUT));
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn a_read_begun_after_the_netrom_circuit_timed_out_is_enotconn_and_so_error_etimedout_once() {
    let (lsockemud, recorder, socket) = on_a_netrom_circuit().await;
    recorder.netrom_ends(0, calls::Cause::Protocol(netrom::wire::Ended::TimedOut));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, LATER).await, failed(libc::ENOTCONN));
    let timed_out = libc::ETIMEDOUT.to_le_bytes();
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&timed_out));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn a_read_waiting_when_the_far_end_reset_the_netrom_circuit_is_econnreset_once() {
    let (lsockemud, recorder, socket) = on_a_netrom_circuit().await;
    recorder.netrom_ends(0, calls::Cause::Protocol(netrom::wire::Ended::Reset));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ECONNRESET));
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn a_netrom_socket_closed_on_a_circuit_is_in_state_2_with_inode_0_until_the_circuit_ends() {
    let (lsockemud, recorder, socket) = on_a_netrom_circuit_taking_no_writes().await;
    drop(socket);
    let line = "KZ2X-2    N0CALL-0  KZ2X-2    nr0  00/00 00/00  2   0   0   0   0/120  0/05   0/180   0/000  0/03   4     0     0 0\n";
    lsockemud.until_file_reads(b"/proc/net/nr", &[NR_HEADER, line].concat()).await;
    recorder.take_writes();
    lsockemud.until_file_reads(b"/proc/net/nr", NR_HEADER).await;
}

#[tokio::test]
async fn a_netrom_socket_closed_while_its_call_is_placed_has_no_line_in_proc_net_nr() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_to_nr0().await;
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_node())).await, Reply::Fill);
    until(|| (recorder.netrom_connects().len() == 1).then_some(())).await;
    let live = lsockemud.table.live();
    let closing = Cookie::of(&socket).unwrap();
    drop(socket);
    lsockemud.until_file_reads(b"/proc/net/nr", NR_HEADER).await;
    assert!(live.borrow().contains(&closing), "the call had already ended");
}

#[tokio::test]
async fn a_netrom_stream_socket_connects_with_a_stream_circuit_and_carries_octets() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    let (socket, _) = lsockemud.made(AF_NETROM, SOCK_STREAM, 0).await;
    let bind = bind(sockaddr_netrom(KZ2X_2, 0, &[]));
    assert_eq!(lsockemud.call(&socket, bind).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, connect(to_node())).await, done(&[]));
    let options = vec![setting(v1::netrom::option::Value::Stream(true))];
    assert_eq!(recorder.netrom_connects(), vec![node_called("KZ2X-2", options)]);
    let long: Vec<u8> = (0..=250).cycle().take(600).collect();
    send(&socket, &long, None);
    assert_eq!(stream_written(&recorder, 600).await, long);
    recorder.send_on(0, Bytes::from_static(b"hello\r"));
    assert_eq!(octets(&socket, 2).await, b"he");
    assert_eq!(octets(&socket, 4).await, b"llo\r");
    let mut live = lsockemud.table.live();
    recorder.close(0);
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
    forgotten(&mut live, socket).await;
}

#[tokio::test]
async fn a_netrom_stream_socket_that_listens_accepts_a_stream_socket() {
    let (lsockemud, recorder) = recorded().await;
    recorder.netrom_circuits_as(Some(circuit()));
    let (listener, _) = lsockemud.made(AF_NETROM, SOCK_STREAM, 0).await;
    let bind = bind(sockaddr_netrom(KZ2X_2, 0, &[]));
    assert_eq!(lsockemud.call(&listener, bind).await, done(&[]));
    lsockemud.listen(&listener, 5).await;
    recorder.netrom_rings(0, caller());
    let options = vec![setting(v1::netrom::option::Value::Stream(true))];
    let expected = answered_with(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3], options);
    assert_eq!(answers(&recorder, 1).await, vec![expected]);
    let Message { data, attached } = accept(&listener).await;
    assert_eq!(data, sockaddr_netrom(G4KLX_WRITTEN, 1, &[N0CALL_WRITTEN]));
    let accepted = attached.unwrap();
    assert_eq!(name_of(&accepted), named(&accepted, "netrom/stream"));
    assert_eq!(sockopt::socket_type(&accepted).unwrap(), SocketType::STREAM);
    send(&accepted, b"welcome\r", None);
    assert_eq!(stream_written(&recorder, 8).await, b"welcome\r");
}
