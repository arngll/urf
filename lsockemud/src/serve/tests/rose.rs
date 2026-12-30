// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::ax25::wire::NeighborLinked;
use urf::packet::calls;
use urf::packet::wire::{Bounded, Local};
use urf::rose::Address;
use urf::rose::codec::packet::Lci;
use urf::rose::wire::{
    CallState, CallStatus, Caller, Cause, Cleared, Established, Node, Party, Path, Progress,
    Requested, Route, Station, SwitchedCall, SwitchedSide, UserData,
};
use urf::station::wire::{Identity, Neighbor, NeighborOptions, NeighborStatus, Routes};

use super::*;
use crate::testing::addresses::{FAR, ROSE0};

const ROSE_FAMILY: [u8; 2] = [0x0b, 0x00];
const KZ2X_WRITTEN: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x60];
const PADDING: [u8; 2] = [0, 0];

const SOL_ROSE: i32 = 260;
const ROSE_DEFER: i32 = 1;
const ROSE_T1: i32 = 2;
const ROSE_T2: i32 = 3;
const ROSE_T3: i32 = 4;
const ROSE_IDLE: i32 = 5;
const ROSE_QBITINCL: i32 = 6;
const ROSE_HOLDBACK: i32 = 7;

const SIOCRSGCAUSE: u64 = 0x89e0;
const SIOCRSSCAUSE: u64 = 0x89e1;
const SIOCRSACCEPT: u64 = 0x89e3;
const SIOCRSSL2CALL: u64 = 0x89e2;
const SIOCRSGL2CALL: u64 = 0x89e5;
const SIOCRSGFACILITIES: u64 = 0x89e6;

impl Lsockemud {
    async fn rose(&self) -> OwnedFd {
        self.made(AF_ROSE, SOCK_SEQPACKET, 0).await.0
    }

    async fn listening_on_rose0_for_every_callsign(&self) -> OwnedFd {
        let socket = self.rose().await;
        assert_eq!(self.call(&socket, bind(rose_sockaddr(ROSE0, NULL, &[]))).await, done(&[]));
        self.listen(&socket, 5).await;
        socket
    }

    async fn bound_to_rose0(&self) -> OwnedFd {
        let socket = self.rose().await;
        assert_eq!(self.call(&socket, bind(rose_sockaddr(ROSE0, KZ2X_1, &[]))).await, done(&[]));
        socket
    }

    async fn listening_on_rose0(&self, backlog: i32) -> OwnedFd {
        let socket = self.bound_to_rose0().await;
        self.listen(&socket, backlog).await;
        socket
    }

    async fn until_rose_line_has(&self, column: usize, expected: &str) -> Vec<String> {
        let read = async {
            loop {
                let file = self.file(b"/proc/net/rose").await;
                let line = file.lines().nth(1).unwrap_or_default();
                let columns: Vec<_> = line.split_whitespace().map(str::to_owned).collect();
                if columns.get(column).is_some_and(|written| written == expected) {
                    return columns;
                }
            }
        };
        tokio::time::timeout(PATIENCE, read).await.unwrap()
    }
}

fn rose_sockaddr(address: [u8; 5], call: [u8; 7], digipeaters: &[[u8; 7]]) -> Vec<u8> {
    let count = (digipeaters.len() as u32).to_le_bytes();
    let mut octets = [&ROSE_FAMILY[..], &address, &call, &PADDING, &count].concat();
    octets.extend(digipeaters.iter().flatten());
    octets.resize(64, 0);
    octets
}

fn to_far() -> Vec<u8> {
    rose_sockaddr(FAR, G4KLX, &[N0CALL])
}

fn rose0_name() -> Vec<u8> {
    rose_sockaddr(ROSE0, KZ2X_1_WRITTEN, &[])
}

fn far_name() -> Vec<u8> {
    rose_sockaddr(FAR, G4KLX_WRITTEN, &[N0CALL_WRITTEN])
}

fn callers_name() -> Vec<u8> {
    rose_sockaddr(FAR, G4KLX_WRITTEN, &[N0CALL_WRITTEN, KZ2X_1_WRITTEN])
}

fn rose_option(name: i32, value: u32) -> Call {
    Call::SetSockOpt { level: SOL_ROSE, name, value: value.to_le_bytes().to_vec() }
}

fn rose_option_of(name: i32) -> Call {
    Call::GetSockOpt { level: SOL_ROSE, name, length: 4 }
}

fn acceptconn() -> Call {
    Call::GetSockOpt { level: SOL_SOCKET, name: SO_ACCEPTCONN, length: 4 }
}

fn x121(dnic: &str, number: &str) -> v1::rose::Address {
    v1::rose::Address { dnic: dnic.to_owned(), number: number.to_owned() }
}

fn ax25_address(callsign: &str, ssid: u32) -> v1::ax25::Address {
    v1::ax25::Address { callsign: callsign.to_owned(), ssid }
}

fn held(callsign: &str, ssid: u32) -> v1::BindRequest {
    let name = v1::rose::Name {
        address: Some(x121("3100", "123456")),
        ax25: Some(ax25_address(callsign, ssid)),
        identifiers: Vec::new(),
        calls_only: false,
    };
    let bind = v1::rose::Bind { name: Some(name), backlog: None, answer_time: None };
    v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Rose(bind)) }
}

fn held_address() -> v1::BindRequest {
    let name = v1::rose::Name {
        address: Some(x121("3100", "123456")),
        ax25: None,
        identifiers: Vec::new(),
        calls_only: false,
    };
    let bind = v1::rose::Bind { name: Some(name), backlog: None, answer_time: None };
    v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Rose(bind)) }
}

fn seconds(seconds: i64) -> prost_types::Duration {
    prost_types::Duration { seconds, nanos: 0 }
}

fn setting(value: v1::rose::option::Value) -> v1::rose::Option {
    v1::rose::Option { value: Some(value) }
}

fn far_called(options: Vec<v1::rose::Option>) -> v1::rose::ConnectRequest {
    let descriptor = Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1]);
    let dial = v1::rose::Dial {
        destination: Some(x121("3100", "765432")),
        called: Some(ax25_address("G4KLX", 0)),
        via: vec![ax25_address("N0CALL", 0)],
        options,
        user_data: Bytes::new(),
        calling_via: vec![],
    };
    v1::rose::ConnectRequest { endpoint: Some(v1::rose::Endpoint { descriptor }), dial: Some(dial) }
}

fn station(digits: &str, call: &str) -> Station {
    Station { address: digits.parse::<Address>().unwrap(), ax25: id(call) }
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
        remote: station("3100765432", "G4KLX").into(),
        local: station("3100123456", "KZ2X-1").into(),
        lci: 1,
        largest_packet: 32_639,
        through: through(),
    }
}

fn caller() -> Caller {
    Caller {
        remote: station("3100765432", "G4KLX").into(),
        local: station("3100123456", "KZ2X-1").into(),
        via: Path::new(vec![id("KZ2X-1"), id("N0CALL")]).unwrap(),
        called_via: Path::new(vec![id("G4KLX"), id("N0CALL")]).unwrap(),
        through: through(),
        lci: Lci::try_from(9).unwrap(),
        random_number: Some(0x01a5),
        user_data: UserData::default(),
    }
}

fn caller_of(called: &str) -> Caller {
    Caller { local: station("3100123456", called).into(), ..caller() }
}

fn ringing(number: u8) -> v1::rose::Ringing {
    v1::rose::Ringing { descriptor: Bytes::from([b'r', 0, 0, 0, 0, 0, 0, 0, number].to_vec()) }
}

fn answered_with(number: u8, options: Vec<v1::rose::Option>) -> v1::AnswerRequest {
    let answer = v1::rose::Answer { ringing: Some(ringing(number)), options };
    v1::AnswerRequest { protocol: Some(v1::answer_request::Protocol::Rose(answer)) }
}

fn rejected(number: u8, clear: Option<v1::rose::Clear>) -> v1::RejectRequest {
    let call = Some(v1::rose::reject::Call::Ringing(ringing(number)));
    v1::RejectRequest {
        protocol: Some(v1::reject_request::Protocol::Rose(v1::rose::Reject { call, clear })),
    }
}

fn clear(cause: u32, diagnostic: u32) -> v1::rose::Clear {
    v1::rose::Clear { cause, diagnostic }
}

fn number_busy() -> Cleared {
    Cleared { cause: Cause { cause: 0x01, diagnostic: 0x30 }, local: false, failed_at: None }
}

fn associated() -> Vec<User> {
    vec![User { uid: getuid(), id: id("KZ2X-3") }]
}

async fn on_a_rose_circuit() -> (Lsockemud, Recorder, OwnedFd) {
    let (lsockemud, recorder) = recorded().await;
    let socket = connected_on_a_rose_circuit(&lsockemud, &recorder).await;
    (lsockemud, recorder, socket)
}

async fn on_a_rose_circuit_taking_no_writes() -> (Lsockemud, Recorder, OwnedFd) {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_writes();
    let socket = connected_on_a_rose_circuit(&lsockemud, &recorder).await;
    (lsockemud, recorder, socket)
}

async fn connected_on_a_rose_circuit(lsockemud: &Lsockemud, recorder: &Recorder) -> OwnedFd {
    recorder.rose_circuits_as(Some(circuit()));
    let socket = lsockemud.bound_to_rose0().await;
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, done(&[]));
    socket
}

async fn accepted_on_rose0(lsockemud: &Lsockemud, recorder: &Recorder, defer: u32) -> OwnedFd {
    recorder.rose_circuits_as(Some(circuit()));
    let listener = lsockemud.bound_to_rose0().await;
    assert_eq!(lsockemud.call(&listener, rose_option(ROSE_DEFER, defer)).await, done(&[]));
    lsockemud.listen(&listener, 5).await;
    recorder.rose_rings(0, caller());
    let Message { data, attached } = accept(&listener).await;
    assert_eq!(data, callers_name());
    attached.unwrap()
}

async fn qualified(recorder: &Recorder, count: usize) -> Vec<Bytes> {
    until(|| Some(recorder.qualified(0)).filter(|qualified| qualified.len() >= count)).await
}

#[tokio::test]
async fn an_unbound_rose_socket_is_named_by_its_family_alone_in_the_full_form_and_has_no_peer() {
    let lsockemud = lsockemud().await;
    let socket = lsockemud.rose().await;
    let unbound = [&ROSE_FAMILY[..], &[0; 62]].concat();
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&unbound));
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn a_rose_socket_of_another_type_is_esocktnosupport() {
    let lsockemud = lsockemud().await;
    for kind in [SOCK_DGRAM, SOCK_RAW] {
        assert_eq!(lsockemud.refuses(AF_ROSE, kind, 0).await, failed(libc::ESOCKTNOSUPPORT));
    }
}

#[tokio::test]
async fn a_bind_to_rose0_holds_its_address_and_the_callsign_at_packetd() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.bound_to_rose0().await;
    assert_eq!(recorder.binds(), vec![held("KZ2X", 1)]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&rose0_name()));
}

#[tokio::test]
async fn a_bind_to_an_address_no_rose_interface_has_is_eaddrnotavail_and_holds_nothing() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.rose().await;
    let reply = lsockemud.call(&socket, bind(rose_sockaddr(FAR, KZ2X_1, &[]))).await;
    assert_eq!(reply, failed(libc::EADDRNOTAVAIL));
    assert_eq!(recorder.binds(), Vec::new());
}

#[tokio::test]
async fn a_bind_whose_name_packetd_refuses_is_eaddrinuse_and_leaves_the_socket_unbound() {
    let (lsockemud, recorder) = recorded().await;
    recorder.refuse_binds_at(vec![id("KZ2X-1").into()]);
    let socket = lsockemud.rose().await;
    let reply = lsockemud.call(&socket, bind(rose_sockaddr(ROSE0, KZ2X_1, &[]))).await;
    assert_eq!(reply, failed(libc::EADDRINUSE));
    let unbound = [&ROSE_FAMILY[..], &[0; 62]].concat();
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&unbound));
}

#[tokio::test]
async fn a_blocking_connect_calls_the_address_and_callsign_by_the_digipeaters() {
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    assert_eq!(recorder.binds(), vec![held("KZ2X", 1)]);
    assert_eq!(recorder.rose_connects(), vec![far_called(Vec::new())]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&rose0_name()));
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, done(&far_name()));
}

#[tokio::test]
async fn a_connect_from_a_socket_bound_with_digipeaters_calls_by_them_too() {
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    let socket = lsockemud.rose().await;
    let through_two = rose_sockaddr(ROSE0, KZ2X_1, &[G4KLX, N0CALL]);
    assert_eq!(lsockemud.call(&socket, bind(through_two)).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, done(&[]));
    let mut asked = far_called(Vec::new());
    asked.dial.as_mut().unwrap().calling_via =
        vec![ax25_address("G4KLX", 0), ax25_address("N0CALL", 0)];
    assert_eq!(recorder.rose_connects(), vec![asked]);
}

#[tokio::test]
async fn a_connect_on_an_unbound_socket_binds_it_to_rose0_with_the_association() {
    let (lsockemud, recorder) = recorded_with_users(associated()).await;
    recorder.rose_circuits_as(Some(circuit()));
    let socket = lsockemud.rose().await;
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, done(&[]));
    assert_eq!(recorder.binds(), vec![held("KZ2X", 3)]);
    assert_eq!(recorder.rose_connects(), vec![far_called(Vec::new())]);
    let name = rose_sockaddr(ROSE0, KZ2X_3_WRITTEN, &[]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&name));
}

#[tokio::test]
async fn a_connect_whose_name_packetd_refused_leaves_the_socket_bound_and_holding_nothing() {
    let (lsockemud, recorder) = recorded_with_users(associated()).await;
    recorder.rose_circuits_as(Some(circuit()));
    recorder.refuse_binds_at(vec![id("KZ2X-3").into()]);
    let socket = lsockemud.rose().await;
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, failed(libc::EADDRINUSE));
    let name = rose_sockaddr(ROSE0, KZ2X_3_WRITTEN, &[]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&name));
    recorder.refuse_binds_at(Vec::new());
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, done(&[]));
    assert_eq!(recorder.binds(), vec![held("KZ2X", 3), held("KZ2X", 3)]);
    assert_eq!(recorder.closes(), Vec::new());
    assert_eq!(recorder.rose_connects(), vec![far_called(Vec::new())]);
}

#[tokio::test]
async fn a_connect_on_an_unbound_socket_without_an_association_is_einval() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.rose().await;
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, failed(libc::EINVAL));
    assert_eq!(recorder.rose_connects(), Vec::new());
}

#[tokio::test]
async fn a_refused_call_is_econnrefused_and_siocrsgcause_reads_its_cause_and_diagnostic() {
    let (lsockemud, recorder) = recorded().await;
    let cause = Cause { cause: 0x0d, diagnostic: 0x43 };
    recorder.rose_clears_with(Cleared { cause, local: false, failed_at: None });
    let socket = lsockemud.bound_to_rose0().await;
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCRSGCAUSE, &[])).await, done(&[0, 0]));
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, failed(libc::ECONNREFUSED));
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCRSGCAUSE, &[])).await, done(&[0x0d, 0x43]));
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&rose0_name()));
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn after_a_refused_call_siocrsgfacilities_names_the_node_it_failed_at() {
    let (lsockemud, recorder) = recorded().await;
    let cause = Cause { cause: 0x0d, diagnostic: 0x43 };
    let failed_at = Some(station("2043651002", "KZ2X-1"));
    recorder.rose_clears_with(Cleared { cause, local: false, failed_at });
    let socket = lsockemud.bound_to_rose0().await;
    let get = || ioctl(SIOCRSGFACILITIES, &[]);
    assert_eq!(lsockemud.call(&socket, get()).await, failed(libc::EINVAL));
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, failed(libc::ECONNREFUSED));
    let expected = [
        &ROSE0[..],
        &FAR,
        &KZ2X_1_WRITTEN,
        &G4KLX_WRITTEN,
        &[0, 1],
        &[0; 42],
        &N0CALL_WRITTEN,
        &[0; 35],
        &PADDING,
        &[0; 4],
        &[0x20, 0x43, 0x65, 0x10, 0x02],
        &KZ2X_1_WRITTEN,
    ]
    .concat();
    assert_eq!(lsockemud.call(&socket, get()).await, done(&expected));
}

#[tokio::test]
async fn siocrsgfacilities_on_an_accepted_socket_gives_the_facilities_of_the_callers_request() {
    let (lsockemud, recorder) = recorded().await;
    let accepted = accepted_on_rose0(&lsockemud, &recorder, 0).await;
    let expected = [
        &ROSE0[..],
        &FAR,
        &KZ2X_1_WRITTEN,
        &G4KLX_WRITTEN,
        &[2, 2],
        &G4KLX_WRITTEN,
        &N0CALL_WRITTEN,
        &[0; 28],
        &N0CALL_WRITTEN,
        &KZ2X_1_WRITTEN,
        &[0; 28],
        &PADDING,
        &[0xa5, 0x01, 0, 0],
        &[0; 12],
    ]
    .concat();
    let answer = lsockemud.call(&accepted, ioctl(SIOCRSGFACILITIES, &[])).await;
    assert_eq!(answer, done(&expected));
}

#[tokio::test]
async fn a_nonblocking_connect_is_fill_then_einprogress_and_writable_once_the_call_connects() {
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    recorder.hold_calls();
    let socket = lsockemud.bound_to_rose0().await;
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_far())).await, Reply::Fill);
    let count = fill(&socket);
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EINPROGRESS));
    until(|| (recorder.rose_connects().len() == 1).then_some(())).await;
    assert!(!writable_within(&socket, Duration::ZERO).await);
    recorder.connects_held(0);
    assert!(writable_within(&socket, PATIENCE).await);
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, done(&far_name()));
}

#[tokio::test]
async fn a_blocking_connect_given_up_on_whose_call_connects_is_0_to_the_next_connect() {
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    recorder.hold_calls();
    let socket = lsockemud.bound_to_rose0().await;
    lsockemud.give_up_on(&socket, connect(to_far())).await;
    until(|| (recorder.rose_connects().len() == 1).then_some(())).await;
    recorder.connects_held(0);
    let answered = lsockemud.connect_once_placed(&socket, to_far(), libc::EALREADY).await;
    assert_eq!(answered, done(&[]));
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, failed(libc::EISCONN));
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, done(&far_name()));
}

#[tokio::test]
async fn a_blocking_connect_given_up_on_whose_call_fails_leaves_so_error_and_econnrefused_once() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_to_rose0().await;
    lsockemud.give_up_on(&socket, connect(to_far())).await;
    until(|| (recorder.rose_connects().len() == 1).then_some(())).await;
    recorder.rose_clears_with(number_busy());
    recorder.connects_held(0);
    let answered = lsockemud.connect_once_placed(&socket, to_far(), libc::EALREADY).await;
    assert_eq!(answered, failed(libc::ECONNREFUSED));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[111, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_far())).await, Reply::Fill);
    until(|| (recorder.rose_connects().len() == 2).then_some(())).await;
}

#[tokio::test]
async fn an_interrupted_blocking_connect_whose_call_connected_meanwhile_is_0() {
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    recorder.hold_calls();
    let socket = lsockemud.bound_to_rose0().await;
    let connecting = lsockemud.asking(&socket, connect(to_far()));
    until(|| (recorder.rose_connects().len() == 1).then_some(())).await;
    recorder.connects_held(0);
    lsockemud.until_answered(&socket, connect(to_far()), &failed(libc::EISCONN)).await;
    connecting.interrupt();
    assert_eq!(connecting.replied().await, done(&[]));
    connecting.heard_nothing_more().await;
}

#[tokio::test]
async fn an_interrupted_blocking_connect_whose_call_failed_meanwhile_is_the_calls_errno_once() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_to_rose0().await;
    let connecting = lsockemud.asking(&socket, connect(to_far()));
    until(|| (recorder.rose_connects().len() == 1).then_some(())).await;
    recorder.rose_clears_with(number_busy());
    recorder.connects_held(0);
    let cleared = done(&[0x01, 0x30]);
    lsockemud.until_answered(&socket, ioctl(SIOCRSGCAUSE, &[]), &cleared).await;
    connecting.interrupt();
    assert_eq!(connecting.replied().await, failed(libc::ECONNREFUSED));
    connecting.heard_nothing_more().await;
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn an_interrupted_blocking_connect_still_placed_is_fill_then_ealready_to_filled_and_to_connect()
 {
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    recorder.hold_calls();
    let socket = lsockemud.bound_to_rose0().await;
    let connecting = lsockemud.asking(&socket, connect(to_far()));
    until(|| (recorder.rose_connects().len() == 1).then_some(())).await;
    connecting.interrupt();
    assert_eq!(connecting.replied().await, Reply::Fill);
    let count = fill(&socket);
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EALREADY));
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, failed(libc::EALREADY));
    assert!(!writable_within(&socket, Duration::ZERO).await);
    recorder.connects_held(0);
    assert!(writable_within(&socket, PATIENCE).await);
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, done(&[]));
}

#[tokio::test]
async fn a_connect_carries_the_rose_options_set_before_it_and_each_reads_back_as_set() {
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    let socket = lsockemud.bound_to_rose0().await;
    let options = [
        (ROSE_T1, 30),
        (ROSE_T2, 60),
        (ROSE_T3, 90),
        (ROSE_IDLE, 10),
        (ROSE_HOLDBACK, 9),
        (ROSE_DEFER, 1),
        (ROSE_QBITINCL, 1),
    ];
    for (name, value) in options {
        assert_eq!(lsockemud.call(&socket, rose_option(name, value)).await, done(&[]));
    }
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, done(&[]));
    let carried = vec![
        setting(v1::rose::option::Value::T1(seconds(30))),
        setting(v1::rose::option::Value::T2(seconds(60))),
        setting(v1::rose::option::Value::T3(seconds(90))),
        setting(v1::rose::option::Value::Idle(seconds(600))),
        setting(v1::rose::option::Value::HoldBack(seconds(9))),
    ];
    assert_eq!(recorder.rose_connects(), vec![far_called(carried)]);
    for (name, value) in options {
        let read = lsockemud.call(&socket, rose_option_of(name)).await;
        assert_eq!(read, done(&value.to_le_bytes()), "{name}");
    }
}

#[tokio::test]
async fn a_circuit_option_set_on_a_connected_socket_is_set_on_its_circuit() {
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    assert_eq!(lsockemud.call(&socket, rose_option(ROSE_HOLDBACK, 4)).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, rose_option(ROSE_T2, 45)).await, done(&[]));
    let options =
        until(|| Some(recorder.rose_options(0)).filter(|options| options.len() == 2)).await;
    let changed = vec![
        setting(v1::rose::option::Value::HoldBack(seconds(4))),
        setting(v1::rose::option::Value::T2(seconds(45))),
    ];
    assert_eq!(options, changed);
}

#[tokio::test]
async fn without_rose_qbitincl_packets_cross_both_ways_and_qualified_data_reads_as_data() {
    let (_lsockemud, recorder, socket) = on_a_rose_circuit().await;
    send(&socket, b"\x01one\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"\x01one\r"[..]]);
    recorder.send_on(0, Bytes::from_static(b"hello\r"));
    recorder.qualified_on(0, Bytes::from_static(b"pad\r"));
    assert_eq!(read(&socket, 2).await, [&b"hello\r"[..], b"pad\r"]);
    assert_eq!(recorder.qualified(0), Vec::<Bytes>::new());
}

#[tokio::test]
async fn with_rose_qbitincl_the_first_octet_says_whether_a_packet_is_qualified_each_way() {
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    assert_eq!(lsockemud.call(&socket, rose_option(ROSE_QBITINCL, 1)).await, done(&[]));
    send(&socket, b"\x00one\r", None);
    send(&socket, b"\x01pad\r", None);
    send(&socket, b"\x00two\r", None);
    assert_eq!(written(&recorder, 2).await, [&b"one\r"[..], b"two\r"]);
    assert_eq!(qualified(&recorder, 1).await, [&b"pad\r"[..]]);
    recorder.send_on(0, Bytes::from_static(b"hello\r"));
    recorder.qualified_on(0, Bytes::from_static(b"set\r"));
    assert_eq!(read(&socket, 2).await, [&b"\x00hello\r"[..], b"\x01set\r"]);
}

#[tokio::test]
async fn a_rose_write_longer_than_the_circuits_largest_packet_arrives_split() {
    let (_lsockemud, recorder, socket) = on_a_rose_circuit().await;
    let long: Vec<u8> = (0..40_000u32).map(|n| (n % 251) as u8).collect();
    send(&socket, &long, None);
    assert_eq!(written(&recorder, 2).await, [&long[..32_639], &long[32_639..]]);
}

#[tokio::test]
async fn a_qualified_rose_write_longer_than_the_circuits_largest_packet_is_dropped() {
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    assert_eq!(lsockemud.call(&socket, rose_option(ROSE_QBITINCL, 1)).await, done(&[]));
    let long = [&[1][..], &[b'x'; 32_640]].concat();
    send(&socket, &long, None);
    send(&socket, b"\x01pad\r", None);
    assert_eq!(qualified(&recorder, 1).await, [&b"pad\r"[..]]);
    assert_eq!(recorder.written(0), Vec::<Bytes>::new());
}

#[tokio::test]
async fn a_reset_leaves_the_circuit_carrying_and_the_cause_as_it_was() {
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    recorder.rose_resets(0, Cause { cause: 0x07, diagnostic: 0x01 });
    recorder.send_on(0, Bytes::from_static(b"after\r"));
    assert_eq!(read(&socket, 1).await, [b"after\r"]);
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCRSGCAUSE, &[])).await, done(&[0, 0]));
}

#[tokio::test]
async fn an_interrupt_the_far_end_sends_is_not_read_and_the_circuit_carries_on() {
    let (_lsockemud, recorder, socket) = on_a_rose_circuit().await;
    recorder.interrupts_on(0, Bytes::from_static(b"\x07"));
    recorder.send_on(0, Bytes::from_static(b"after\r"));
    assert_eq!(read(&socket, 1).await, [b"after\r"]);
    assert_eq!(recorder.interrupts(0), Vec::<Bytes>::new());
}

#[tokio::test]
async fn the_far_end_clearing_gives_end_of_file() {
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    recorder.close(0);
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn an_empty_read_that_took_the_end_of_file_once_the_far_end_cleared_is_enotconn_and_another()
{
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    recorder.close(0);
    for _ in 0..3 {
        assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
        assert_eq!(lsockemud.empty_read(&socket, false, LATER).await, failed(libc::ENOTCONN));
        assert!(readable_within(&socket, Duration::ZERO).await);
    }
}

#[tokio::test]
async fn an_empty_read_that_only_peeked_once_the_far_end_cleared_is_enotconn_and_nothing_more() {
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    recorder.close(0);
    assert!(readable_within(&socket, PATIENCE).await);
    assert_eq!(lsockemud.empty_read(&socket, true, LATER).await, failed(libc::ENOTCONN));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert!(!readable_within(&socket, HELD_OFF).await);
}

#[tokio::test]
async fn an_empty_read_on_a_socket_holding_a_call_ringing_under_rose_defer_is_an_empty_packet() {
    let (lsockemud, recorder) = recorded().await;
    let accepted = accepted_on_rose0(&lsockemud, &recorder, 1).await;
    assert_eq!(lsockemud.empty_read(&accepted, false, LATER).await, done(&[]));
}

#[tokio::test]
async fn after_the_far_end_clears_siocrsgcause_reads_its_cause_until_the_program_closes_the_socket()
{
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    let mut live = lsockemud.table.live();
    let cleared =
        Cleared { cause: Cause { cause: 0x01, diagnostic: 0x30 }, local: false, failed_at: None };
    recorder.rose_ends(0, calls::Cause::Protocol(cleared));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCRSGCAUSE, &[])).await, done(&[0x01, 0x30]));
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, failed(libc::ENOTCONN));
    let sent = rustix::net::send(&socket, b"late\r", SendFlags::NOSIGNAL);
    assert_eq!(sent, Err(rustix::io::Errno::PIPE));
    let header = "dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n";
    let line = format!(
        "*          *         3100123456 KZ2X-1    rose0 000 00000  0  0  0  0   0 200 180 180   5   0/000     0     0 {}\n",
        inode(&socket)
    );
    assert_eq!(lsockemud.file(b"/proc/net/rose").await, [header, &line].concat());
    assert!(live.borrow_and_update().contains(&Cookie::of(&socket).unwrap()));
    forgotten(&mut live, socket).await;
    assert_eq!(lsockemud.file(b"/proc/net/rose").await, header);
}

#[tokio::test]
async fn a_circuit_lsockemud_s_packetd_ends_unanswered_is_so_error_etimedout_once() {
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    recorder.rose_ends(0, calls::Cause::Local(Local::Unanswered));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    let timed_out = libc::ETIMEDOUT.to_le_bytes();
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&timed_out));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCRSGCAUSE, &[])).await, done(&[0, 0]));
}

#[tokio::test]
async fn a_circuit_lsockemud_s_packetd_ends_for_want_of_traffic_leaves_no_error() {
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    recorder.rose_ends(0, calls::Cause::Local(Local::Idle));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn a_read_waiting_when_the_rose_circuit_went_unanswered_is_etimedout_once() {
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    recorder.rose_ends(0, calls::Cause::Local(Local::Unanswered));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ETIMEDOUT));
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn the_programs_close_clears_the_circuit_with_cause_0_unless_siocrsscause_set_one() {
    let (lsockemud, recorder, socket) = on_a_rose_circuit().await;
    let mut live = lsockemud.table.live();
    send(&socket, b"last\r", None);
    forgotten(&mut live, socket).await;
    assert_eq!(recorder.written(0), [&b"last\r"[..]]);
    assert_eq!(recorder.rose_clears(0), vec![Some(clear(0, 0))]);
    let socket = lsockemud.bound_to_rose0().await;
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCRSSCAUSE, &[0x09, 0x30])).await, done(&[]));
    forgotten(&mut live, socket).await;
    assert_eq!(recorder.rose_clears(1), vec![Some(clear(0x09, 0x30))]);
}

#[tokio::test]
async fn listen_at_rose0_listens_at_its_name() {
    let (lsockemud, recorder) = recorded().await;
    let listener = lsockemud.listening_on_rose0(5).await;
    assert_eq!(recorder.binds(), vec![held("KZ2X", 1)]);
    assert_eq!(lsockemud.call(&listener, acceptconn()).await, done(&[1, 0, 0, 0]));
}

#[tokio::test]
async fn listen_on_a_socket_bound_with_the_null_callsign_holds_the_address_alone_at_packetd() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.rose().await;
    assert_eq!(lsockemud.call(&socket, bind(rose_sockaddr(ROSE0, NULL, &[]))).await, done(&[]));
    assert_eq!(recorder.binds(), Vec::new());
    lsockemud.listen(&socket, 5).await;
    assert_eq!(recorder.binds(), vec![held_address()]);
    assert_eq!(lsockemud.call(&socket, acceptconn()).await, done(&[1, 0, 0, 0]));
}

#[tokio::test]
async fn a_null_callsign_listener_answers_a_call_and_names_the_accepted_socket_by_the_callsign_called()
 {
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    let listener = lsockemud.listening_on_rose0_for_every_callsign().await;
    recorder.rose_rings(0, caller_of("KZ2X-7"));
    let Message { data, attached } = accept(&listener).await;
    assert_eq!(data, callers_name());
    let accepted = attached.unwrap();
    let called = rose_sockaddr(ROSE0, KZ2X_7_WRITTEN, &[G4KLX_WRITTEN, N0CALL_WRITTEN]);
    assert_eq!(lsockemud.call(&accepted, Call::GetSockName).await, done(&called));
    assert_eq!(lsockemud.call(&accepted, Call::GetPeerName).await, done(&callers_name()));
    assert_eq!(answers(&recorder, 1).await, vec![answered_with(3, Vec::new())]);
}

#[tokio::test]
async fn a_call_that_gives_no_callsigns_is_accepted_with_the_null_callsign_in_both_names() {
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    let listener = lsockemud.listening_on_rose0_for_every_callsign().await;
    let unnamed = |digits: &str| Party { address: digits.parse::<Address>().unwrap(), ax25: None };
    let call = Caller { remote: unnamed("3100765432"), local: unnamed("3100123456"), ..caller() };
    recorder.rose_rings(0, call);
    let Message { data, attached } = accept(&listener).await;
    let far = rose_sockaddr(FAR, NULL, &[N0CALL_WRITTEN, KZ2X_1_WRITTEN]);
    assert_eq!(data, far);
    let accepted = attached.unwrap();
    let near = rose_sockaddr(ROSE0, NULL, &[G4KLX_WRITTEN, N0CALL_WRITTEN]);
    assert_eq!(lsockemud.call(&accepted, Call::GetSockName).await, done(&near));
    assert_eq!(lsockemud.call(&accepted, Call::GetPeerName).await, done(&far));
}

#[tokio::test]
async fn two_null_callsign_listeners_at_one_address_share_its_name_and_the_last_bound_takes_a_call()
{
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    let first = lsockemud.listening_on_rose0_for_every_callsign().await;
    let second = lsockemud.listening_on_rose0_for_every_callsign().await;
    assert_eq!(recorder.binds(), vec![held_address()]);
    recorder.rose_rings(0, caller_of("KZ2X-7"));
    let Message { data, .. } = accept(&second).await;
    assert_eq!(data, callers_name());
    assert!(!readable_within(&first, HELD_OFF).await);
}

#[tokio::test]
async fn a_call_for_a_callsign_a_socket_holds_without_listening_reaches_the_null_listener() {
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    let placing = lsockemud.rose().await;
    let named = bind(rose_sockaddr(ROSE0, KZ2X_7, &[]));
    assert_eq!(lsockemud.call(&placing, named).await, done(&[]));
    let listener = lsockemud.listening_on_rose0_for_every_callsign().await;
    assert_eq!(recorder.binds(), vec![held("KZ2X", 7), held_address()]);
    recorder.rose_rings(0, caller_of("KZ2X-7"));
    let Message { data, attached } = accept(&listener).await;
    assert_eq!(data, callers_name());
    let accepted = attached.unwrap();
    let called = rose_sockaddr(ROSE0, KZ2X_7_WRITTEN, &[G4KLX_WRITTEN, N0CALL_WRITTEN]);
    assert_eq!(lsockemud.call(&accepted, Call::GetSockName).await, done(&called));
    assert_eq!(lsockemud.call(&accepted, Call::GetPeerName).await, done(&callers_name()));
    assert_eq!(answers(&recorder, 1).await, vec![answered_with(5, Vec::new())]);
    assert_eq!(recorder.rejects(), Vec::new());
    assert!(!readable_within(&placing, HELD_OFF).await);
}

#[tokio::test]
async fn a_call_for_a_callsign_a_socket_holds_with_no_null_listener_is_rejected() {
    let (lsockemud, recorder) = recorded().await;
    let placing = lsockemud.rose().await;
    let named = bind(rose_sockaddr(ROSE0, KZ2X_7, &[]));
    assert_eq!(lsockemud.call(&placing, named).await, done(&[]));
    recorder.rose_rings(0, caller_of("KZ2X-7"));
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| !rejects.is_empty())).await;
    assert_eq!(rejects, vec![rejected(3, None)]);
    assert_eq!(recorder.answers(), Vec::new());
}

#[tokio::test]
async fn a_call_is_answered_with_the_listeners_options_and_accept_gives_the_caller() {
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    let listener = lsockemud.bound_to_rose0().await;
    assert_eq!(lsockemud.call(&listener, rose_option(ROSE_T1, 30)).await, done(&[]));
    lsockemud.listen(&listener, 5).await;
    recorder.rose_rings(0, caller());
    let options = vec![setting(v1::rose::option::Value::T1(seconds(30)))];
    assert_eq!(answers(&recorder, 1).await, vec![answered_with(3, options)]);
    let Message { data, attached } = accept(&listener).await;
    assert_eq!(data, callers_name());
    let accepted = attached.unwrap();
    assert_eq!(name_of(&accepted), named(&accepted, "rose/seqpacket"));
    let called = rose_sockaddr(ROSE0, KZ2X_1_WRITTEN, &[G4KLX_WRITTEN, N0CALL_WRITTEN]);
    assert_eq!(lsockemud.call(&accepted, Call::GetSockName).await, done(&called));
    assert_eq!(lsockemud.call(&accepted, Call::GetPeerName).await, done(&callers_name()));
    let t1 = lsockemud.call(&accepted, rose_option_of(ROSE_T1)).await;
    assert_eq!(t1, done(&[30, 0, 0, 0]));
    send(&accepted, b"welcome\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"welcome\r"[..]]);
}

#[tokio::test]
async fn with_rose_defer_accept_gives_the_call_ringing_and_siocrsaccept_answers_it() {
    let (lsockemud, recorder) = recorded().await;
    let accepted = accepted_on_rose0(&lsockemud, &recorder, 1).await;
    assert_eq!(recorder.answers(), Vec::new());
    assert_eq!(lsockemud.call(&accepted, Call::GetPeerName).await, done(&callers_name()));
    assert_eq!(lsockemud.call(&accepted, rose_option(ROSE_T3, 90)).await, done(&[]));
    send(&accepted, b"early\r", None);
    assert_eq!(recorder.answers(), Vec::new());
    assert_eq!(lsockemud.call(&accepted, ioctl(SIOCRSACCEPT, &[])).await, done(&[]));
    let options = vec![setting(v1::rose::option::Value::T3(seconds(90)))];
    assert_eq!(answers(&recorder, 1).await, vec![answered_with(3, options)]);
    assert_eq!(written(&recorder, 1).await, [&b"early\r"[..]]);
    recorder.send_on(0, Bytes::from_static(b"hello\r"));
    assert_eq!(read(&accepted, 1).await, [b"hello\r"]);
    assert_eq!(lsockemud.call(&accepted, ioctl(SIOCRSACCEPT, &[])).await, done(&[]));
    assert_eq!(recorder.answers().len(), 1);
}

#[tokio::test]
async fn a_deferred_socket_closed_unanswered_rejects_the_call_with_the_cause_siocrsscause_set() {
    let (lsockemud, recorder) = recorded().await;
    let accepted = accepted_on_rose0(&lsockemud, &recorder, 1).await;
    let set = lsockemud.call(&accepted, ioctl(SIOCRSSCAUSE, &[0x01, 0x02])).await;
    assert_eq!(set, done(&[]));
    let mut live = lsockemud.table.live();
    forgotten(&mut live, accepted).await;
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| !rejects.is_empty())).await;
    assert_eq!(rejects, vec![rejected(3, Some(clear(0x01, 0x02)))]);
    assert_eq!(recorder.answers(), Vec::new());
}

fn abandoned(number: u8, cleared: Cleared) -> v1::rose::listen_event::Event {
    v1::rose::listen_event::Event::Abandoned(v1::rose::Abandoned {
        ringing: Some(ringing(number)),
        cause: Some(v1::rose::abandoned::Cause::Rose(cleared.into())),
    })
}

#[tokio::test]
async fn a_deferred_call_the_caller_clears_ends_the_socket_with_the_cause_the_caller_gave() {
    let (lsockemud, recorder) = recorded().await;
    let accepted = accepted_on_rose0(&lsockemud, &recorder, 1).await;
    recorder.rose_tells(0, abandoned(3, number_busy()));
    assert_eq!(read(&accepted, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&accepted, false, WAITING).await, failed(libc::ENOTCONN));
    assert_eq!(lsockemud.call(&accepted, ioctl(SIOCRSACCEPT, &[])).await, done(&[]));
    assert_eq!(recorder.answers(), Vec::new());
    assert_eq!(lsockemud.call(&accepted, ioctl(SIOCRSGCAUSE, &[])).await, done(&[0x01, 0x30]));
    assert_eq!(lsockemud.call(&accepted, Call::GetPeerName).await, failed(libc::ENOTCONN));
    assert_eq!(lsockemud.call(&accepted, so_error()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn a_deferred_call_packetd_gives_up_on_is_so_error_etimedout_once() {
    let (lsockemud, recorder) = recorded().await;
    let accepted = accepted_on_rose0(&lsockemud, &recorder, 1).await;
    let unanswered = v1::rose::Unanswered { ringing: Some(ringing(3)) };
    recorder.rose_tells(0, v1::rose::listen_event::Event::Unanswered(unanswered));
    assert_eq!(read(&accepted, 1).await, [Vec::<u8>::new()]);
    let timed_out = libc::ETIMEDOUT.to_le_bytes();
    assert_eq!(lsockemud.call(&accepted, so_error()).await, done(&timed_out));
    assert_eq!(lsockemud.call(&accepted, so_error()).await, done(&[0, 0, 0, 0]));
    assert_eq!(lsockemud.call(&accepted, ioctl(SIOCRSGCAUSE, &[])).await, done(&[0, 0]));
}

#[tokio::test]
async fn a_deferred_call_cleared_while_siocrsaccept_answers_it_ends_as_a_cleared_circuit() {
    let (lsockemud, recorder) = recorded().await;
    let accepted = accepted_on_rose0(&lsockemud, &recorder, 1).await;
    recorder.rose_circuits_as(None);
    assert_eq!(lsockemud.call(&accepted, ioctl(SIOCRSACCEPT, &[])).await, done(&[]));
    assert_eq!(answers(&recorder, 1).await, vec![answered_with(3, Vec::new())]);
    let cleared =
        Cleared { cause: Cause { cause: 0x09, diagnostic: 0x00 }, local: false, failed_at: None };
    recorder.rose_tells(0, abandoned(3, cleared));
    assert_eq!(read(&accepted, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.call(&accepted, ioctl(SIOCRSGCAUSE, &[])).await, done(&[0x09, 0x00]));
    assert_eq!(lsockemud.call(&accepted, Call::GetPeerName).await, failed(libc::ENOTCONN));
    assert_eq!(lsockemud.call(&accepted, so_error()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn a_deferred_call_lost_with_packetd_is_so_error_enetdown_once() {
    let (lsockemud, recorder) = recorded().await;
    let accepted = accepted_on_rose0(&lsockemud, &recorder, 1).await;
    recorder.end_registration();
    assert_eq!(read(&accepted, 1).await, [Vec::<u8>::new()]);
    let down = libc::ENETDOWN.to_le_bytes();
    assert_eq!(lsockemud.call(&accepted, so_error()).await, done(&down));
    assert_eq!(lsockemud.call(&accepted, so_error()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn without_rose_defer_siocrsaccept_on_an_accepted_socket_does_nothing() {
    let (lsockemud, recorder) = recorded().await;
    let accepted = accepted_on_rose0(&lsockemud, &recorder, 0).await;
    assert_eq!(answers(&recorder, 1).await, vec![answered_with(3, Vec::new())]);
    assert_eq!(lsockemud.call(&accepted, ioctl(SIOCRSACCEPT, &[])).await, done(&[]));
    assert_eq!(recorder.answers().len(), 1);
}

#[tokio::test]
async fn with_a_backlog_of_1_and_two_calls_waiting_a_third_is_refused() {
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    let _listener = lsockemud.listening_on_rose0(1).await;
    for _ in 0..3 {
        recorder.rose_rings(0, caller());
    }
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| !rejects.is_empty())).await;
    assert_eq!(rejects, vec![rejected(7, None)]);
    assert_eq!(answers(&recorder, 2).await.len(), 2);
}

#[tokio::test]
async fn siocrsgl2call_gives_the_callsign_of_the_stations_rose_node_from_packetds_identity() {
    let (lsockemud, recorder) = recorded().await;
    let node = Node {
        ax25: id("KZ2X"),
        address: "3100123456".parse::<Address>().unwrap(),
        coverage: Vec::new(),
        far_ends: Default::default(),
    };
    let identity = Identity { rose: Some(node), ..Identity::default() };
    recorder.identity_as(identity.clone());
    let socket = lsockemud.rose().await;
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCRSGL2CALL, &[])).await, done(&KZ2X_WRITTEN));
    recorder.identity_as(Identity { rose: None, ..identity });
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCRSGL2CALL, &[])).await, done(&[0; 7]));
}

#[tokio::test]
async fn siocrssl2call_succeeds_for_the_callsign_of_the_stations_rose_node_and_is_eperm_for_another()
 {
    let (lsockemud, recorder) = recorded().await;
    let node = Node {
        ax25: id("KZ2X"),
        address: "3100123456".parse::<Address>().unwrap(),
        coverage: Vec::new(),
        far_ends: Default::default(),
    };
    recorder.identity_as(Identity { rose: Some(node), ..Identity::default() });
    let socket = lsockemud.rose().await;
    let kz2x = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x00];
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCRSSL2CALL, &kz2x)).await, done(&[]));
    let kz2x_9 = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x12];
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCRSSL2CALL, &kz2x_9)).await, failed(libc::EPERM));
}

#[tokio::test]
async fn siocrsgl2call_with_packetd_refusing_its_configuration_is_the_errno_of_the_refusal() {
    let (directory, path) = service_path();
    let packetd = attached_to(Double::default()).await;
    let neighbors = Neighbors::default();
    let lsockemud = Lsockemud::start(directory, path, packetd, Vec::new(), neighbors).await;
    let socket = lsockemud.rose().await;
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCRSGL2CALL, &[])).await, failed(libc::EIO));
}

#[tokio::test]
async fn proc_net_rose_has_its_header_and_a_line_for_each_bound_rose_socket_newest_first() {
    let (lsockemud, _recorder, connected) = on_a_rose_circuit().await;
    let listener = lsockemud.listening_on_rose0(5).await;
    assert_eq!(lsockemud.call(&listener, rose_option(ROSE_T1, 30)).await, done(&[]));
    let _unbound = lsockemud.rose().await;
    let _ax25 = lsockemud.bound_on_vhf().await;
    let expected = [
        "dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n",
        &format!(
            "*          *         3100123456 KZ2X-1    rose0 000 00000  0  0  0  0   0  30 180 180   5   0/000     0     0 {}\n",
            inode(&listener)
        ),
        &format!(
            "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 000 00000  3  0  0  0   0 200 180 180   5   0/000     0     0 {}\n",
            inode(&connected)
        ),
    ]
    .concat();
    assert_eq!(lsockemud.file(b"/proc/net/rose").await, expected);
}

#[tokio::test]
async fn proc_net_rose_is_served_while_packetd_is_out_of_reach() {
    let lsockemud = without_packetd().await;
    let header = "dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n";
    assert_eq!(lsockemud.file(b"/proc/net/rose").await, header);
}

fn rose_route(prefix: &str, digits: u32, neighbor: &str, on: &str) -> Route {
    Route {
        prefix: prefix.parse::<Address>().unwrap(),
        digits: Bounded::new(digits).unwrap(),
        neighbor: id(neighbor),
        port: on.parse::<port::Name>().unwrap(),
    }
}

fn rose_routes() -> Routes {
    Routes {
        rose: vec![
            rose_route("3100765432", 10, "KZ2Y", "vhf"),
            rose_route("3100765432", 10, "N0CALL", "vhf"),
            rose_route("3100000000", 4, "N0CALL", "hf"),
        ],
        ..Routes::default()
    }
}

fn rose_neighbor_heard(address: &str, port: &str, via: &[&str]) -> NeighborStatus {
    NeighborStatus {
        neighbor: Neighbor {
            port: port.parse::<port::Name>().unwrap(),
            address: id(address),
            via: Digipeaters::new(via.iter().map(|hop| id(hop)).collect()).unwrap(),
            mode: None,
            netrom: None,
            max_calls: None,
            options: NeighborOptions::default(),
        },
        configured: true,
        heard_in: None,
        last_heard: None,
        frames_sent: 0,
        frames_received: 0,
        bytes_sent: 0,
        bytes_received: 0,
        conditions: None,
        quality: None,
        rose: None,
        opening: None,
    }
}

#[tokio::test]
async fn proc_net_rose_nodes_and_rose_neigh_are_packetds_rose_routes_and_their_neighbors_numbered_alike()
 {
    let (lsockemud, recorder) = recorded().await;
    recorder.routes_as(rose_routes());
    recorder.neighbors_as(vec![
        rose_neighbor_heard("N0CALL", "hf", &["RELAY"]),
        rose_neighbor_heard("KZ2Y", "vhf", &[]),
        rose_neighbor_heard("W1AW", "vhf", &[]),
    ]);
    let nodes = concat!(
        "address    mask n neigh neigh neigh\n",
        "3100765432 0010 2 00001 00002\n",
        "3100000000 0004 1 00003\n",
    );
    let neighbors = concat!(
        "addr  callsign  dev  count use mode restart  t0  tf digipeaters\n",
        "00001 KZ2Y-0    ax0      1   0  DTE      no   0   0\n",
        "00002 N0CALL-0  ax0      1   0  DTE      no   0   0\n",
        "00003 N0CALL-0  ax1      1   0  DTE      no   0   0 RELAY-0\n",
    );
    assert_eq!(lsockemud.file(b"/proc/net/rose_neigh").await, neighbors);
    assert_eq!(lsockemud.file(b"/proc/net/rose_nodes").await, nodes);
    assert_eq!(lsockemud.file(b"/proc/net/rose_neigh").await, neighbors);
}

#[tokio::test]
async fn proc_net_rose_names_the_neighbor_a_circuit_runs_through_by_its_number_in_rose_neigh() {
    let (lsockemud, recorder, connected) = on_a_rose_circuit().await;
    let sequence = SequenceNumbers { send: 5, receive: 3, acknowledged: 2 };
    recorder.figures_as(Some(Figures { unsent: 2, sequence, ..Figures::default() }));
    recorder.call_as(Some(CallStatus {
        state: CallState::AwaitingResetConfirmation,
        timer_left: Some(Duration::from_secs(170)),
        idle_left: None,
    }));
    recorder.routes_as(rose_routes());
    let expected = [
        "dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n",
        &format!(
            "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 001 00002  4  5  3  2 170 200 180 180   5   0/000     2     0 {}\n",
            inode(&connected)
        ),
    ]
    .concat();
    assert_eq!(lsockemud.file(b"/proc/net/rose").await, expected);
}

#[tokio::test]
async fn proc_net_rose_names_the_neighbor_a_call_ringing_under_rose_defer_came_through() {
    let (lsockemud, recorder) = recorded().await;
    recorder.routes_as(rose_routes());
    let accepted = accepted_on_rose0(&lsockemud, &recorder, 1).await;
    let file = lsockemud.file(b"/proc/net/rose").await;
    let expected = format!(
        "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 009 00002  5  0  0  0   0 200 180 180   5   0/000     0     0 {}",
        inode(&accepted)
    );
    assert_eq!(file.lines().nth(1), Some(expected.as_str()));
}

#[tokio::test]
async fn proc_net_rose_names_the_neighbor_and_channel_a_call_is_placed_on_and_counts_down_t1() {
    let (lsockemud, recorder) = recorded().await;
    recorder.routes_as(rose_routes());
    recorder.hold_calls();
    let socket = lsockemud.bound_to_rose0().await;
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_far())).await, Reply::Fill);
    until(|| (recorder.rose_connects().len() == 1).then_some(())).await;
    let lci = Lci::try_from(0x1a).unwrap();
    let requested = Requested { through: through(), lci, random_number: None };
    let requested = v1::rose::Progress::from(Progress::Requested(requested));
    recorder.rose_tells_held(0, v1::rose::connect_event::Event::Progress(requested));
    let placed = lsockemud.until_rose_line_has(5, "01A").await;
    let [neighbor, state, timer, t1] = [6, 7, 11, 12].map(|column| placed[column].as_str());
    assert_eq!([neighbor, state, t1], ["00002", "1", "200"]);
    assert!((190..200).contains(&timer.parse::<u32>().unwrap()), "{placed:?}");

    drop(socket);
    let closed = lsockemud.until_rose_line_has(7, "2").await;
    assert_eq!(closed[5..12], ["01A", "00002", "2", "0", "0", "0", "0"]);
}

#[tokio::test]
async fn proc_net_rose_routes_is_the_calls_packetd_switches_with_the_numbers_rose_neigh_gives() {
    let (lsockemud, recorder) = recorded().await;
    recorder.routes_as(rose_routes());
    let side = |neighbor: &str, lci: u16, address: &str, callsign: &str| SwitchedSide {
        neighbor: id(neighbor),
        port: "vhf".parse::<port::Name>().unwrap(),
        lci: Lci::try_from(lci).unwrap(),
        station: Party { address: address.parse::<Address>().unwrap(), ax25: Some(id(callsign)) },
    };
    recorder.switched_as(vec![SwitchedCall {
        calling: Some(side("N0CALL", 7, "2080123456", "N7LEM")),
        called: Some(side("KZ2Y", 1, "3100765432", "G4KLX")),
        since: "2026-12-22T12:00:00Z".parse().unwrap(),
    }]);
    let expected = concat!(
        "lci  address     callsign   neigh  <-> lci  address     callsign   neigh\n",
        "007  2080123456  N7LEM-0    00002      001  3100765432  G4KLX-0    00001\n",
    );
    assert_eq!(lsockemud.file(b"/proc/net/rose_routes").await, expected);
}

#[tokio::test]
async fn rose_nodes_rose_neigh_and_rose_routes_are_enetdown_while_packetd_is_out_of_reach() {
    let lsockemud = without_packetd().await;
    for path in [&b"/proc/net/rose_nodes"[..], b"/proc/net/rose_neigh", b"/proc/net/rose_routes"] {
        let answer = lsockemud.ask(Request::Open { path: path.to_vec() }, None).await;
        assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENETDOWN)), "{path:?}");
        assert!(answer.attached.is_none());
    }
}

#[tokio::test]
async fn a_rose_socket_closed_on_a_circuit_is_in_state_2_with_inode_0_until_the_circuit_ends() {
    let (lsockemud, recorder, socket) = on_a_rose_circuit_taking_no_writes().await;
    drop(socket);
    let header = "dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n";
    let line = "3100765432 G4KLX-0   3100123456 KZ2X-1    ???   000 00000  2  0  0  0   0 200 180 180   5   0/000     0     0 0\n";
    lsockemud.until_file_reads(b"/proc/net/rose", &[header, line].concat()).await;
    recorder.take_writes();
    lsockemud.until_file_reads(b"/proc/net/rose", header).await;
}

#[tokio::test]
async fn a_rose_socket_closed_while_its_call_is_placed_is_in_state_2_until_packetd_gives_it_up() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_to_rose0().await;
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_far())).await, Reply::Fill);
    until(|| (recorder.rose_connects().len() == 1).then_some(())).await;
    drop(socket);
    let header = "dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n";
    let line = "3100765432 G4KLX-0   3100123456 KZ2X-1    ???   000 00000  2  0  0  0   0 200 180 180   5   0/000     0     0 0\n";
    lsockemud.until_file_reads(b"/proc/net/rose", &[header, line].concat()).await;
    recorder.connects_held(0);
    lsockemud.until_file_reads(b"/proc/net/rose", header).await;
}

#[tokio::test]
async fn a_rose_stream_socket_connects_with_a_stream_circuit_and_carries_octets() {
    let (lsockemud, recorder) = recorded().await;
    recorder.rose_circuits_as(Some(circuit()));
    let (socket, _) = lsockemud.made(AF_ROSE, SOCK_STREAM, 0).await;
    let bind = bind(rose_sockaddr(ROSE0, KZ2X_1, &[]));
    assert_eq!(lsockemud.call(&socket, bind).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, connect(to_far())).await, done(&[]));
    let options = vec![setting(v1::rose::option::Value::Stream(true))];
    assert_eq!(recorder.rose_connects(), vec![far_called(options)]);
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

async fn accepted_on_a_rose_stream(
    lsockemud: &Lsockemud,
    recorder: &Recorder,
    defer: u32,
) -> OwnedFd {
    recorder.rose_circuits_as(Some(circuit()));
    let (listener, _) = lsockemud.made(AF_ROSE, SOCK_STREAM, 0).await;
    let bind = bind(rose_sockaddr(ROSE0, KZ2X_1, &[]));
    assert_eq!(lsockemud.call(&listener, bind).await, done(&[]));
    assert_eq!(lsockemud.call(&listener, rose_option(ROSE_DEFER, defer)).await, done(&[]));
    lsockemud.listen(&listener, 5).await;
    recorder.rose_rings(0, caller());
    let Message { data, attached } = accept(&listener).await;
    assert_eq!(data, callers_name());
    attached.unwrap()
}

#[tokio::test]
async fn a_rose_stream_socket_that_listens_accepts_a_stream_socket() {
    let (lsockemud, recorder) = recorded().await;
    let accepted = accepted_on_a_rose_stream(&lsockemud, &recorder, 0).await;
    let options = vec![setting(v1::rose::option::Value::Stream(true))];
    assert_eq!(answers(&recorder, 1).await, vec![answered_with(3, options)]);
    assert_eq!(name_of(&accepted), named(&accepted, "rose/stream"));
    assert_eq!(sockopt::socket_type(&accepted).unwrap(), SocketType::STREAM);
    send(&accepted, b"welcome\r", None);
    assert_eq!(stream_written(&recorder, 8).await, b"welcome\r");
}

#[tokio::test]
async fn a_call_a_rose_stream_socket_defers_is_answered_as_a_stream_by_siocrsaccept() {
    let (lsockemud, recorder) = recorded().await;
    let accepted = accepted_on_a_rose_stream(&lsockemud, &recorder, 1).await;
    assert_eq!(recorder.answers(), Vec::new());
    assert_eq!(lsockemud.call(&accepted, ioctl(SIOCRSACCEPT, &[])).await, done(&[]));
    let options = vec![setting(v1::rose::option::Value::Stream(true))];
    assert_eq!(answers(&recorder, 1).await, vec![answered_with(3, options)]);
}
