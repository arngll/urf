// SPDX-License-Identifier: ISC

use std::collections::HashSet;
use std::io::Read;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use packet_api::v1;
use rax25_testkit::socket::{
    self, Message, PATIENCE, name_of, receive, receive_up_to, send, send_attaching,
    set_receive_timeout,
};
use rax25_wire::{Call, Family, Interrupted, Kind, Monotonic, Name, Reply, Request, monotonic};
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, sockopt};
use rustix::net::{RecvFlags, SendFlags};
use rustix::process::{Uid, getuid};
use tempfile::TempDir;
use urf::ax25;
use urf::ax25::wire::Path as Digipeaters;
use urf::packet::calls::{self, Figures, SequenceNumbers};
use urf::packet::double::{Double, Recorder, serve_at};
use urf::packet::link::{Link, Medium, Offers, Port};
use urf::port;
use urf::station::testing::id;

use super::*;
use crate::associations;
use crate::config::{Neighbors, User};
use crate::names;
use crate::pair::Charge;
use crate::socket::Host;
use crate::testing::addresses::{
    G4KLX, G4KLX_WRITTEN, KZ2X_1, KZ2X_1_WRITTEN, KZ2X_3_WRITTEN, KZ2X_7, KZ2X_7_WRITTEN, N0CALL,
    N0CALL_WRITTEN, NULL,
};
use crate::testing::calls::{bind, connect, connect_nonblocking, ioctl};
use crate::testing::{
    bind_request, close_request, identity, interfaces, pipe, sockaddr_ax25, to_n0call, until,
};

const WAITING: Monotonic = Monotonic { nanoseconds: 0 };
const LATER: Monotonic = Monotonic { nanoseconds: u64::MAX };
const HELD_OFF: Duration = Duration::from_millis(200);
const CEILING: usize = 100_000;

const AF_INET: i32 = 2;
const AF_AX25: i32 = 3;
const AF_NETROM: i32 = 6;
const AF_ROSE: i32 = 11;
const AF_PACKET: i32 = 17;

const SOCK_STREAM: i32 = 1;
const SOCK_DGRAM: i32 = 2;
const SOCK_RAW: i32 = 3;
const SOCK_SEQPACKET: i32 = 5;
const SOCK_PACKET: i32 = 10;

const ETH_P_AX25: i32 = 0x0200;
const ETH_P_ALL: i32 = 0x0300;

const SIOCGIFNAME: u64 = 0x8910;
const SIOCGIFCONF: u64 = 0x8912;
const SIOCGIFFLAGS: u64 = 0x8913;
const SIOCGIFMTU: u64 = 0x8921;
const SIOCGIFHWADDR: u64 = 0x8927;
const SIOCGIFINDEX: u64 = 0x8933;
const SIOCSIFFLAGS: u64 = 0x8914;
const SIOCSIFADDR: u64 = 0x8916;
const SIOCSIFMTU: u64 = 0x8922;
const SIOCSIFHWADDR: u64 = 0x8924;

const KZ2X: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x00];

const SOL_SOCKET: i32 = 1;
const SO_ERROR: i32 = 4;
const SO_ACCEPTCONN: i32 = 30;
const SOL_AX25: i32 = 257;
const AX25_WINDOW: i32 = 1;
const AX25_T1: i32 = 2;
const AX25_N2: i32 = 3;
const AX25_EXTSEQ: i32 = 7;
const AX25_PIDINCL: i32 = 8;
const AX25_PACLEN: i32 = 10;

struct Packetd {
    attached: watch::Receiver<Option<packet::Handle>>,
    control: Option<packet::Control>,
}

impl From<watch::Receiver<Option<packet::Handle>>> for Packetd {
    fn from(attached: watch::Receiver<Option<packet::Handle>>) -> Self {
        Self { attached, control: None }
    }
}

struct Lsockemud {
    _directory: TempDir,
    path: PathBuf,
    table: Table,
}

fn unix(kind: SocketType) -> OwnedFd {
    rustix::net::socket_with(AddressFamily::UNIX, kind, SocketFlags::CLOEXEC, None).unwrap()
}

fn service_path() -> (TempDir, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("lsockemud.sock");
    (directory, path)
}

async fn attached() -> watch::Receiver<Option<packet::Handle>> {
    let (double, recorder) = Double::recording();
    recorder.identity_as(identity());
    attached_to(double).await
}

async fn attached_to(double: Double) -> watch::Receiver<Option<packet::Handle>> {
    let packetd = attach(&serve_at(double).await);
    let mut attaching = packetd.clone();
    tokio::time::timeout(PATIENCE, attaching.wait_for(Option::is_some)).await.unwrap().unwrap();
    packetd
}

async fn lsockemud() -> Lsockemud {
    let (directory, path) = service_path();
    Lsockemud::start(directory, path, attached().await, Vec::new(), Neighbors::default()).await
}

async fn recorded_with_users(users: Vec<User>) -> (Lsockemud, Recorder) {
    let (double, recorder) = Double::recording();
    recorder.identity_as(identity());
    let (directory, path) = service_path();
    (
        Lsockemud::start(directory, path, attached_to(double).await, users, Neighbors::default())
            .await,
        recorder,
    )
}

async fn recorded() -> (Lsockemud, Recorder) {
    recorded_with_users(Vec::new()).await
}

async fn recorded_with_neighbors(neighbors: Neighbors) -> (Lsockemud, Recorder) {
    let (double, recorder) = Double::recording();
    recorder.identity_as(identity());
    let (directory, path) = service_path();
    let packetd = attached_to(double).await;
    (Lsockemud::start(directory, path, packetd, Vec::new(), neighbors).await, recorder)
}

async fn without_packetd() -> Lsockemud {
    let (directory, path) = service_path();
    let nowhere = urf::dial::Address::Unix(directory.path().join("packetd.sock"));
    Lsockemud::start(directory, path, attach(&nowhere), Vec::new(), Neighbors::default()).await
}

async fn exchange(path: &Path, message: Vec<u8>, attached: Option<OwnedFd>) -> Message {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let connection = connected(&path);
        set_receive_timeout(&connection);
        send(&connection, &message, attached.as_ref().map(AsFd::as_fd));
        receive(&connection)
    })
    .await
    .unwrap()
}

impl Lsockemud {
    async fn start(
        directory: TempDir,
        path: PathBuf,
        packetd: impl Into<Packetd>,
        users: Vec<User>,
        neighbors: Neighbors,
    ) -> Self {
        let table = started(&path, packetd, users, neighbors).unwrap();
        Self { _directory: directory, path, table }
    }

    async fn set_mtu(&self, name: &[u8], mtu: i32) {
        let set = self.interface(SIOCSIFMTU, &ifreq(name, &mtu.to_ne_bytes())).await;
        assert_eq!(Reply::read(&set.data), Ok(done(&[])));
    }

    async fn call(&self, socket: &OwnedFd, call: Call) -> Reply {
        let answer = self.ask(Request::Call(call), Some(socket.try_clone().unwrap())).await;
        Reply::read(&answer.data).unwrap()
    }

    async fn empty_read(&self, socket: &OwnedFd, peeked: bool, entered: Monotonic) -> Reply {
        let request = Request::EmptyRead { peeked, entered };
        let answer = self.ask(request, Some(socket.try_clone().unwrap())).await;
        Reply::read(&answer.data).unwrap()
    }

    async fn ax25(&self) -> OwnedFd {
        self.made(AF_AX25, SOCK_SEQPACKET, 0).await.0
    }

    async fn bound_on_vhf(&self) -> OwnedFd {
        let socket = self.ax25().await;
        let reply = self.call(&socket, bind(sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1]))).await;
        assert_eq!(reply, done(&[]));
        socket
    }

    fn connecting(&self, socket: &OwnedFd) -> tokio::task::JoinHandle<Message> {
        self.asking_meanwhile(socket, connect(to_n0call()))
    }

    fn asking_meanwhile(&self, socket: &OwnedFd, call: Call) -> tokio::task::JoinHandle<Message> {
        let request = Request::Call(call).write();
        let (path, attached) = (self.path.clone(), socket.try_clone().unwrap());
        tokio::spawn(async move { exchange(&path, request, Some(attached)).await })
    }

    async fn ask(&self, request: Request, attached: Option<OwnedFd>) -> Message {
        exchange(&self.path, request.write(), attached).await
    }

    fn asking(&self, socket: &OwnedFd, call: Call) -> Asking {
        let connection = connected(&self.path);
        set_receive_timeout(&connection);
        send(&connection, &Request::Call(call).write(), Some(socket.as_fd()));
        Asking { connection }
    }

    async fn give_up_on(&self, socket: &OwnedFd, call: Call) {
        let Asking { connection: gave_up } = self.asking(socket, call);
        rustix::net::shutdown(&gave_up, rustix::net::Shutdown::Write).unwrap();
        let closed = tokio::task::spawn_blocking(move || receive(&gave_up)).await.unwrap();
        assert_eq!(closed.data, b"");
    }

    async fn until_answered(&self, socket: &OwnedFd, call: Call, expected: &Reply) {
        let answered = async { while self.call(socket, call.clone()).await != *expected {} };
        tokio::time::timeout(PATIENCE, answered).await.unwrap();
    }

    async fn until_file_reads(&self, path: &[u8], expected: &str) {
        let read = async { while self.file(path).await != expected {} };
        tokio::time::timeout(PATIENCE, read).await.unwrap();
    }

    async fn connect_once_placed(&self, socket: &OwnedFd, address: Vec<u8>, placing: i32) -> Reply {
        let answered = async {
            loop {
                let answered = self.call(socket, connect(address.clone())).await;
                if answered != failed(placing) {
                    return answered;
                }
            }
        };
        tokio::time::timeout(PATIENCE, answered).await.unwrap()
    }

    async fn interface(&self, request: u64, argument: &[u8]) -> Message {
        self.ask(Request::Interface { request, argument: argument.to_vec() }, None).await
    }

    async fn socket(&self, domain: i32, kind: i32, protocol: i32) -> Message {
        self.ask(Request::Socket { domain, kind, protocol }, None).await
    }

    async fn refuses(&self, domain: i32, kind: i32, protocol: i32) -> Reply {
        let answer = self.socket(domain, kind, protocol).await;
        assert!(answer.attached.is_none(), "a refusal with a descriptor");
        Reply::read(&answer.data).unwrap()
    }

    async fn made(&self, domain: i32, kind: i32, protocol: i32) -> (OwnedFd, String) {
        let answer = self.socket(domain, kind, protocol).await;
        assert_eq!(Reply::read(&answer.data), Ok(Reply::Done { result: 0, data: Vec::new() }));
        let socket = answer.attached.unwrap();
        let name = name_of(&socket);
        (socket, name)
    }
}

struct Asking {
    connection: OwnedFd,
}

impl Asking {
    fn interrupt(&self) {
        send(&self.connection, &Interrupted.write(), None);
    }

    async fn replied(&self) -> Reply {
        let connection = self.connection.try_clone().unwrap();
        let message = tokio::task::spawn_blocking(move || receive(&connection)).await.unwrap();
        Reply::read(&message.data).unwrap()
    }

    async fn heard_nothing_more(&self) {
        assert!(!readable_within(&self.connection, HELD_OFF).await, "a second reply");
    }
}

fn started(
    path: &Path,
    packetd: impl Into<Packetd>,
    users: Vec<User>,
    neighbors: Neighbors,
) -> io::Result<Table> {
    let (interfaces, current) = watch::channel(Arc::new(interfaces()));
    let packetd = packetd.into();
    let attached = packetd.attached.clone();
    let host = host(current, packetd, users, neighbors);
    start(path, host, interfaces, attached)
}

fn host(
    interfaces: watch::Receiver<Arc<Interfaces>>,
    packetd: Packetd,
    users: Vec<User>,
    neighbors: Neighbors,
) -> Host {
    let Packetd { attached: packetd, control } = packetd;
    Host {
        interfaces,
        associations: associations::Handle::new(users),
        neighbors: Arc::new(neighbors),
        ax25: names::Handle::start(packetd.clone()),
        netrom: names::Handle::start(packetd.clone()),
        rose: names::Handle::start(packetd.clone()),
        packetd,
        control,
        charge: Charge::measure().unwrap(),
        clock: monotonic,
    }
}

fn failed(errno: i32) -> Reply {
    Reply::Failed { errno }
}

fn done(data: &[u8]) -> Reply {
    Reply::Done { result: 0, data: data.to_vec() }
}

fn setsockopt(name: i32, value: u32) -> Call {
    Call::SetSockOpt { level: SOL_AX25, name, value: value.to_le_bytes().to_vec() }
}

fn so_error() -> Call {
    Call::GetSockOpt { level: SOL_SOCKET, name: SO_ERROR, length: 4 }
}

fn option(value: v1::ax25::option::Value) -> v1::ax25::Option {
    v1::ax25::Option { value: Some(value) }
}

fn address(callsign: &str) -> v1::ax25::Address {
    v1::ax25::Address { callsign: callsign.to_owned(), ssid: 0 }
}

fn connect_request(options: Vec<v1::ax25::Option>) -> v1::ax25::ConnectRequest {
    let descriptor = bytes::Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1]);
    let dial = v1::ax25::Dial {
        destination: Some(address("N0CALL")),
        ssid: None,
        via: vec![address("G4KLX")],
        port: Some("vhf".to_owned()),
        mode: None,
        options,
        source: None,
        behind: vec![],
    };
    v1::ax25::ConnectRequest { endpoint: Some(v1::ax25::Endpoint { descriptor }), dial: Some(dial) }
}

fn established() -> ax25::wire::Established {
    ax25::wire::Established {
        remote: id("N0CALL"),
        local: id("KZ2X-7"),
        via: Digipeaters::new(vec![id("G4KLX")]).unwrap(),
        effective: ax25::wire::Effective {
            version: Some(ax25::wire::Version::V2_0),
            modulus: None,
            window: 4,
            n1: 256,
            paclen: 256,
            pid: 0xf0,
            compression: false,
        },
        largest_packet: 256,
        link: Link {
            port: "vhf".parse::<port::Name>().unwrap(),
            medium: Medium::Wire,
            bit_rate: 1200,
            largest_frame: 330,
        },
    }
}

fn failed_by(cause: v1::ax25::failed::Cause) -> v1::ax25::connect_event::Event {
    v1::ax25::connect_event::Event::Failed(v1::ax25::Failed { cause: Some(cause) })
}

fn timed_out() -> v1::ax25::connect_event::Event {
    let reason = v1::ax25::not_connected::Reason::TimedOut.into();
    failed_by(v1::ax25::failed::Cause::Ax25(v1::ax25::NotConnected { reason }))
}

fn no_route() -> v1::ax25::connect_event::Event {
    let reason = v1::local::Reason::NoRoute.into();
    failed_by(v1::ax25::failed::Cause::Local(v1::Local { reason }))
}

fn fill(socket: &OwnedFd) -> u32 {
    let mut count = 0;
    loop {
        match rustix::net::send(socket, b"f", SendFlags::DONTWAIT) {
            Ok(_) => count += 1,
            Err(Errno::AGAIN) => return count,
            Err(errno) => panic!("filling the socket: {errno}"),
        }
    }
}

async fn writable_within(socket: &OwnedFd, wait: Duration) -> bool {
    ready_within(socket, PollFlags::OUT, wait).await
}

async fn readable_within(socket: &OwnedFd, wait: Duration) -> bool {
    ready_within(socket, PollFlags::IN, wait).await
}

async fn ready_within(socket: &OwnedFd, flags: PollFlags, wait: Duration) -> bool {
    let socket = socket.try_clone().unwrap();
    tokio::task::spawn_blocking(move || {
        let mut ready = [PollFd::new(&socket, flags)];
        let wait = Timespec::try_from(wait).unwrap();
        rustix::event::poll(&mut ready, Some(&wait)).unwrap();
        ready[0].revents().contains(flags)
    })
    .await
    .unwrap()
}

async fn on_a_circuit() -> (Lsockemud, Recorder, OwnedFd) {
    let (lsockemud, recorder) = recorded().await;
    let socket = connected_on_a_circuit(&lsockemud, &recorder).await;
    (lsockemud, recorder, socket)
}

async fn on_a_circuit_taking_no_writes() -> (Lsockemud, Recorder, OwnedFd) {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_writes();
    let socket = connected_on_a_circuit(&lsockemud, &recorder).await;
    (lsockemud, recorder, socket)
}

async fn connected_on_a_circuit(lsockemud: &Lsockemud, recorder: &Recorder) -> OwnedFd {
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.bound_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    socket
}

#[derive(Debug, PartialEq, Eq)]
struct Heard {
    frame: Vec<u8>,
    address: Vec<u8>,
}

fn heard_from(message: Message) -> Heard {
    let mut address = Vec::new();
    let attached = message.attached.expect("an address beside the frame");
    std::fs::File::from(attached).read_to_end(&mut address).unwrap();
    Heard { frame: message.data, address }
}

async fn heard(socket: &OwnedFd, count: usize) -> Vec<Heard> {
    let socket = socket.try_clone().unwrap();
    tokio::task::spawn_blocking(move || {
        set_receive_timeout(&socket);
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

async fn read(socket: &OwnedFd, count: usize) -> Vec<Vec<u8>> {
    let socket = socket.try_clone().unwrap();
    tokio::task::spawn_blocking(move || {
        set_receive_timeout(&socket);
        (0..count).map(|_| receive(&socket).data).collect()
    })
    .await
    .unwrap()
}

async fn written(recorder: &Recorder, count: usize) -> Vec<bytes::Bytes> {
    until(|| Some(recorder.written(0)).filter(|written| written.len() >= count)).await
}

async fn octets(socket: &OwnedFd, count: usize) -> Vec<u8> {
    let socket = socket.try_clone().unwrap();
    tokio::task::spawn_blocking(move || {
        set_receive_timeout(&socket);
        let mut octets = vec![0; count];
        let received = rustix::net::recv(&socket, &mut octets, RecvFlags::WAITALL).unwrap();
        octets.truncate(received.0);
        octets
    })
    .await
    .unwrap()
}

async fn stream_written(recorder: &Recorder, count: usize) -> Vec<u8> {
    until(|| Some(recorder.written(0).concat()).filter(|written| written.len() >= count)).await
}

async fn forgotten(live: &mut watch::Receiver<HashSet<Cookie>>, socket: OwnedFd) {
    let cookie = Cookie::of(&socket).unwrap();
    drop(socket);
    let gone = live.wait_for(|live| !live.contains(&cookie));
    tokio::time::timeout(PATIENCE, gone).await.unwrap().unwrap();
}

fn answered(answer: &Message) -> Vec<u8> {
    match Reply::read(&answer.data) {
        Ok(Reply::Done { result: 0, data }) => data,
        other => panic!("not done: {other:?}"),
    }
}

fn ifreq(name: &[u8], union: &[u8]) -> [u8; 40] {
    let mut bytes = [0; 40];
    bytes[..name.len()].copy_from_slice(name);
    bytes[16..16 + union.len()].copy_from_slice(union);
    bytes
}

fn named(socket: &OwnedFd, family_and_type: &str) -> String {
    let cookie = sockopt::socket_cookie(socket).unwrap();
    format!("rax25/{family_and_type}/{cookie:x}")
}

fn connected(path: &Path) -> OwnedFd {
    let connection = unix(SocketType::SEQPACKET);
    rustix::net::connect(&connection, &SocketAddrUnix::new(path).unwrap()).unwrap();
    connection
}

fn accepted(listener: &AsyncFd<OwnedFd>) -> End {
    let accepted = rustix::net::accept_with(listener.get_ref(), SocketFlags::CLOEXEC).unwrap();
    End::new(accepted).unwrap()
}

#[tokio::test]
async fn a_socket_request_returns_a_descriptor_named_for_its_family_type_and_cookie() {
    let lsockemud = lsockemud().await;
    let (first, first_name) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    let (second, second_name) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    assert_eq!(first_name, named(&first, "ax25/seqpacket"));
    assert_eq!(second_name, named(&second, "ax25/seqpacket"));
    assert_ne!(first_name, second_name);
    assert_eq!(sockopt::socket_type(&first).unwrap(), SocketType::SEQPACKET);
}

#[tokio::test]
async fn each_family_and_type_of_ours_is_named_for_itself() {
    let lsockemud = lsockemud().await;
    let wanted = [
        (AF_AX25, SOCK_DGRAM, 0, "ax25/dgram"),
        (AF_AX25, SOCK_RAW, 0, "ax25/raw"),
        (AF_AX25, SOCK_STREAM, 0, "ax25/stream"),
        (AF_NETROM, SOCK_SEQPACKET, 0, "netrom/seqpacket"),
        (AF_NETROM, SOCK_STREAM, 0, "netrom/stream"),
        (AF_ROSE, SOCK_SEQPACKET, 0, "rose/seqpacket"),
        (AF_ROSE, SOCK_STREAM, 0, "rose/stream"),
        (AF_PACKET, SOCK_PACKET, ETH_P_AX25, "packet/packet"),
        (AF_PACKET, SOCK_RAW, ETH_P_AX25, "packet/raw"),
        (AF_PACKET, SOCK_DGRAM, ETH_P_AX25, "packet/dgram"),
        (AF_PACKET, SOCK_PACKET, ETH_P_ALL, "packet/packet"),
    ];
    let mut held = Vec::new();
    for (domain, kind, protocol, expected) in wanted {
        let (socket, name) = lsockemud.made(domain, kind, protocol).await;
        assert_eq!(name, named(&socket, expected));
        held.push(socket);
    }
}

#[tokio::test]
async fn a_type_with_a_flag_other_than_nonblock_and_cloexec_is_einval() {
    let lsockemud = lsockemud().await;
    let refused = lsockemud.refuses(AF_AX25, SOCK_SEQPACKET | 0x4000_0000, 0).await;
    assert_eq!(refused, failed(libc::EINVAL));
}

#[tokio::test]
async fn a_type_beyond_the_kernels_types_is_einval() {
    let lsockemud = lsockemud().await;
    assert_eq!(lsockemud.refuses(AF_AX25, 11, 0).await, failed(libc::EINVAL));
}

#[tokio::test]
async fn an_ax25_protocol_outside_an_octet_is_einval() {
    let lsockemud = lsockemud().await;
    assert_eq!(lsockemud.refuses(AF_AX25, SOCK_SEQPACKET, 256).await, failed(libc::EINVAL));
}

#[tokio::test]
async fn an_ax25_type_the_family_lacks_is_esocktnosupport() {
    let lsockemud = lsockemud().await;
    assert_eq!(lsockemud.refuses(AF_AX25, SOCK_PACKET, 0).await, failed(libc::ESOCKTNOSUPPORT));
}

#[tokio::test]
async fn an_ax25_seqpacket_socket_for_a_protocol_the_kernel_carried_itself_is_esocktnosupport() {
    let lsockemud = lsockemud().await;
    assert_eq!(
        lsockemud.refuses(AF_AX25, SOCK_SEQPACKET, 0xcf).await,
        failed(libc::ESOCKTNOSUPPORT)
    );
}

#[tokio::test]
async fn a_netrom_socket_other_than_seqpacket_of_protocol_0_is_esocktnosupport() {
    let lsockemud = lsockemud().await;
    assert_eq!(lsockemud.refuses(AF_NETROM, SOCK_DGRAM, 0).await, failed(libc::ESOCKTNOSUPPORT));
}

#[tokio::test]
async fn a_rose_socket_other_than_seqpacket_of_protocol_0_is_esocktnosupport() {
    let lsockemud = lsockemud().await;
    assert_eq!(lsockemud.refuses(AF_ROSE, SOCK_SEQPACKET, 1).await, failed(libc::ESOCKTNOSUPPORT));
}

#[tokio::test]
async fn a_packet_socket_not_for_ax25_frames_is_eprotonosupport() {
    let lsockemud = lsockemud().await;
    assert_eq!(
        lsockemud.refuses(AF_PACKET, SOCK_RAW, ETH_P_ALL).await,
        failed(libc::EPROTONOSUPPORT)
    );
}

#[tokio::test]
async fn a_family_not_ours_is_eafnosupport() {
    let lsockemud = lsockemud().await;
    assert_eq!(lsockemud.refuses(AF_INET, SOCK_STREAM, 0).await, failed(libc::EAFNOSUPPORT));
}

#[tokio::test]
async fn a_request_of_another_version_is_eproto() {
    let lsockemud = lsockemud().await;
    let answer =
        exchange(&lsockemud.path, vec![2, 1, 3, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0], None).await;
    assert_eq!(answer.data, &[1, 2, 71, 0, 0, 0][..]);
    assert!(answer.attached.is_none());
}

#[tokio::test]
async fn with_packetd_out_of_reach_a_socket_request_is_enetdown() {
    let lsockemud = without_packetd().await;
    assert_eq!(lsockemud.refuses(AF_AX25, SOCK_SEQPACKET, 0).await, failed(libc::ENETDOWN));
}

#[tokio::test]
async fn a_request_about_a_socket_with_none_attached_is_enotsock() {
    let lsockemud = lsockemud().await;
    let answer = lsockemud.ask(Request::Call(Call::GetSockName), None).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENOTSOCK)));
}

#[tokio::test]
async fn a_request_about_a_descriptor_that_is_no_socket_is_enotsock() {
    let lsockemud = lsockemud().await;
    let (read_end, _write_end) = pipe();
    let answer = lsockemud.ask(Request::Call(Call::GetSockName), Some(read_end)).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENOTSOCK)));
}

#[tokio::test]
async fn a_request_about_a_unix_socket_of_another_is_enotconn() {
    let lsockemud = lsockemud().await;
    let answer =
        lsockemud.ask(Request::Call(Call::GetSockName), Some(unix(SocketType::SEQPACKET))).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENOTCONN)));
}

#[tokio::test]
async fn a_request_about_a_socket_named_as_ours_but_unknown_is_enotconn() {
    let lsockemud = lsockemud().await;
    let impostor = unix(SocketType::SEQPACKET);
    let unknown = Name { family: Family::Ax25, kind: Kind::Seqpacket, cookie: 0x77 };
    let address = SocketAddrUnix::new_abstract_name(unknown.to_string().as_bytes()).unwrap();
    rustix::net::bind(&impostor, &address).unwrap();
    let answer =
        lsockemud.ask(Request::Call(Call::Bind { address: Vec::new() }), Some(impostor)).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENOTCONN)));
}

#[tokio::test]
async fn a_request_about_a_socket_named_for_the_cookie_of_one_of_ours_is_enotconn() {
    let lsockemud = lsockemud().await;
    let (ours, _) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    let forged = named(&ours, "netrom/seqpacket");
    let impostor = unix(SocketType::SEQPACKET);
    let address = SocketAddrUnix::new_abstract_name(forged.as_bytes()).unwrap();
    rustix::net::bind(&impostor, &address).unwrap();
    let answer = lsockemud.ask(Request::Call(Call::GetSockName), Some(impostor)).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENOTCONN)));
}

#[tokio::test]
async fn an_open_request_for_a_file_lsockemud_does_not_serve_is_enoent() {
    let lsockemud = lsockemud().await;
    for path in [&b"/proc/net/rose_node"[..], b"/proc/net/dev2", b"/etc/passwd", b""] {
        let answer = lsockemud.ask(Request::Open { path: path.to_vec() }, None).await;
        assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENOENT)), "{path:?}");
        assert!(answer.attached.is_none());
    }
}

#[tokio::test]
async fn proc_net_dev_is_the_kernels_with_a_line_for_each_interface_after_it() {
    let lsockemud = lsockemud().await;
    let answer = lsockemud.ask(Request::Open { path: b"/proc/net/dev".to_vec() }, None).await;
    assert_eq!(Reply::read(&answer.data), Ok(Reply::Done { result: 0, data: Vec::new() }));
    let mut text = String::new();
    std::fs::File::from(answer.attached.unwrap()).read_to_string(&mut text).unwrap();
    let ours = concat!(
        "   ax0:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n",
        "   nr0:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n",
        " rose0:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n",
        "   ax1:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n",
    );
    let header = concat!(
        "Inter-|   Receive                                                |  Transmit\n",
        " face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n",
    );
    let kernels = std::fs::read_to_string("/proc/net/dev").unwrap();
    let kernels_names: Vec<&str> =
        kernels.lines().skip(2).map(|line| line.split(':').next().unwrap()).collect();
    let served = text.strip_prefix(header).unwrap().strip_suffix(ours).unwrap();
    let served_names: Vec<&str> =
        served.lines().map(|line| line.split(':').next().unwrap()).collect();
    assert_eq!(served_names, kernels_names);
}

#[tokio::test]
async fn an_interface_request_naming_no_interface_of_ours_is_enodev() {
    let lsockemud = lsockemud().await;
    let request = Request::Interface { request: 0x8927, argument: vec![0; 40] };
    let answer = lsockemud.ask(request, None).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENODEV)));
}

#[tokio::test]
async fn siocgifhwaddr_gives_each_interfaces_type_and_address() {
    let lsockemud = lsockemud().await;
    let ax0 = lsockemud.interface(SIOCGIFHWADDR, &ifreq(b"ax0", &[])).await;
    let ax0_address = [0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x02];
    assert_eq!(answered(&ax0), ifreq(b"ax0", &ax0_address));
    let nr0 = lsockemud.interface(SIOCGIFHWADDR, &ifreq(b"nr0", &[])).await;
    let nr0_address = [0x00, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x04];
    assert_eq!(answered(&nr0), ifreq(b"nr0", &nr0_address));
    let rose0 = lsockemud.interface(SIOCGIFHWADDR, &ifreq(b"rose0", &[])).await;
    let rose0_address = [0x0e, 0x01, 0x31, 0x00, 0x12, 0x34, 0x56];
    assert_eq!(answered(&rose0), ifreq(b"rose0", &rose0_address));
}

#[tokio::test]
async fn siocgifflags_adds_up_and_running_to_each_interfaces_own_flags_while_it_is_up() {
    let lsockemud = lsockemud().await;
    let cases = [
        (&b"ax0"[..], [0x43, 0x10]),
        (b"nr0", [0xc1, 0x00]),
        (b"rose0", [0xc1, 0x00]),
        (b"ax1", [0x02, 0x10]),
    ];
    for (name, flags) in cases {
        let answer = lsockemud.interface(SIOCGIFFLAGS, &ifreq(name, &[])).await;
        assert_eq!(answered(&answer), ifreq(name, &flags), "{name:?}");
    }
}

#[tokio::test]
async fn siocgifflags_gives_an_ax25_interface_whose_port_packetd_does_not_list_its_own_flags() {
    let (double, recorder) = Double::recording();
    let hf = Port {
        name: "hf".parse::<port::Name>().unwrap(),
        offers: Offers::Wire,
        bit_rate: 1200,
        largest_frame: 330,
        largest_arngll_packet: std::num::NonZeroU16::new(330).unwrap(),
        paclen: std::num::NonZeroU16::new(256).unwrap(),
        arngll_protocol: None,
        loss: None,
        occupancy: None,
        effective_packet_size: None,
    };
    recorder.ports_as(vec![hf]);
    let (directory, path) = service_path();
    let lsockemud = Lsockemud::start(
        directory,
        path,
        attached_to(double).await,
        Vec::new(),
        Neighbors::default(),
    )
    .await;
    let ax0 = lsockemud.interface(SIOCGIFFLAGS, &ifreq(b"ax0", &[])).await;
    assert_eq!(answered(&ax0), ifreq(b"ax0", &[0x02, 0x10]));
    let ax1 = lsockemud.interface(SIOCGIFFLAGS, &ifreq(b"ax1", &[])).await;
    assert_eq!(answered(&ax1), ifreq(b"ax1", &[0x43, 0x10]));
}

#[tokio::test]
async fn with_packetd_out_of_reach_siocgifflags_gives_each_interfaces_own_flags() {
    let lsockemud = without_packetd().await;
    let cases = [
        (&b"ax0"[..], [0x02, 0x10]),
        (b"nr0", [0x80, 0x00]),
        (b"rose0", [0x80, 0x00]),
        (b"ax1", [0x02, 0x10]),
    ];
    for (name, flags) in cases {
        let answer = lsockemud.interface(SIOCGIFFLAGS, &ifreq(name, &[])).await;
        assert_eq!(answered(&answer), ifreq(name, &flags), "{name:?}");
    }
}

#[tokio::test]
async fn with_packetd_out_of_reach_siocgifhwaddr_still_answers() {
    let lsockemud = without_packetd().await;
    let rose0 = lsockemud.interface(SIOCGIFHWADDR, &ifreq(b"rose0", &[])).await;
    let rose0_address = [0x0e, 0x01, 0x31, 0x00, 0x12, 0x34, 0x56];
    assert_eq!(answered(&rose0), ifreq(b"rose0", &rose0_address));
}

#[tokio::test]
async fn siocgifindex_gives_an_interfaces_place_counted_from_0x41580000() {
    let lsockemud = lsockemud().await;
    let ax1 = lsockemud.interface(SIOCGIFINDEX, &ifreq(b"ax1", &[])).await;
    assert_eq!(answered(&ax1), ifreq(b"ax1", &[0x03, 0x00, 0x58, 0x41]));
    let ax0 = lsockemud.interface(SIOCGIFINDEX, &ifreq(b"ax0", &[])).await;
    assert_eq!(answered(&ax0), ifreq(b"ax0", &[0x00, 0x00, 0x58, 0x41]));
}

#[tokio::test]
async fn siocgifname_gives_the_name_of_the_interface_at_an_index() {
    let lsockemud = lsockemud().await;
    let index = [0x02, 0x00, 0x58, 0x41];
    let answer = lsockemud.interface(SIOCGIFNAME, &ifreq(b"", &index)).await;
    assert_eq!(answered(&answer), ifreq(b"rose0", &index));
}

#[tokio::test]
async fn siocgifmtu_gives_each_familys_mtu() {
    let lsockemud = lsockemud().await;
    let cases = [(&b"ax0"[..], [0x00, 0x01]), (b"nr0", [0xec, 0x00]), (b"rose0", [0xf9, 0x00])];
    for (name, mtu) in cases {
        let answer = lsockemud.interface(SIOCGIFMTU, &ifreq(name, &[])).await;
        assert_eq!(answered(&answer), ifreq(name, &mtu), "{name:?}");
    }
}

#[tokio::test]
async fn siocsifhwaddr_restating_an_interfaces_type_and_address_succeeds_and_changes_nothing() {
    let lsockemud = lsockemud().await;
    let cases = [
        (&b"ax0"[..], &[0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x02][..]),
        (b"nr0", &[0x00, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x04]),
        (b"rose0", &[0x0e, 0x01, 0x31, 0x00, 0x12, 0x34, 0x56]),
    ];
    for (name, address) in cases {
        let answer = lsockemud.interface(SIOCSIFHWADDR, &ifreq(name, address)).await;
        assert_eq!(Reply::read(&answer.data), Ok(done(&[])), "{name:?}");
    }
    let rose0 = lsockemud.interface(SIOCGIFHWADDR, &ifreq(b"rose0", &[])).await;
    assert_eq!(answered(&rose0), ifreq(b"rose0", &[0x0e, 0x01, 0x31, 0x00, 0x12, 0x34, 0x56]));
}

#[tokio::test]
async fn siocsifhwaddr_naming_another_address_or_type_than_the_interfaces_is_eperm() {
    let lsockemud = lsockemud().await;
    let cases = [
        (&b"ax0"[..], &[0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x12][..]),
        (b"ax0", &[0x00, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x02]),
        (b"rose0", &[0x0e, 0x01, 0x31, 0x00, 0x76, 0x54, 0x32]),
        (b"rose0", &[0x01, 0x00, 0xb4, 0x2e, 0x99, 0xfe, 0x07, 0x98]),
    ];
    for (name, address) in cases {
        let answer = lsockemud.interface(SIOCSIFHWADDR, &ifreq(name, address)).await;
        assert_eq!(Reply::read(&answer.data), Ok(failed(libc::EPERM)), "{name:?} {address:x?}");
    }
}

#[tokio::test]
async fn siocsifflags_restating_the_flags_siocgifflags_gives_succeeds_and_any_others_are_eperm() {
    let lsockemud = lsockemud().await;
    let up = lsockemud.interface(SIOCSIFFLAGS, &ifreq(b"rose0", &[0xc1, 0x00])).await;
    assert_eq!(Reply::read(&up.data), Ok(done(&[])));
    let ax0 = lsockemud.interface(SIOCSIFFLAGS, &ifreq(b"ax0", &[0x43, 0x10])).await;
    assert_eq!(Reply::read(&ax0.data), Ok(done(&[])));
    let down = lsockemud.interface(SIOCSIFFLAGS, &ifreq(b"rose0", &[0x80, 0x00])).await;
    assert_eq!(Reply::read(&down.data), Ok(failed(libc::EPERM)));
    let promiscuous = lsockemud.interface(SIOCSIFFLAGS, &ifreq(b"ax0", &[0x43, 0x11])).await;
    assert_eq!(Reply::read(&promiscuous.data), Ok(failed(libc::EPERM)));
    let after = lsockemud.interface(SIOCGIFFLAGS, &ifreq(b"rose0", &[])).await;
    assert_eq!(answered(&after), ifreq(b"rose0", &[0xc1, 0x00]));
}

#[tokio::test]
async fn siocsifmtu_sets_the_mtu_siocgifmtu_gives_on_each_kind_of_interface() {
    let lsockemud = lsockemud().await;
    let cases = [(&b"ax0"[..], 512i32), (b"nr0", 0), (b"rose0", 128)];
    for (name, mtu) in cases {
        let set = lsockemud.interface(SIOCSIFMTU, &ifreq(name, &mtu.to_ne_bytes())).await;
        assert_eq!(Reply::read(&set.data), Ok(done(&[])), "{name:?}");
        let answer = lsockemud.interface(SIOCGIFMTU, &ifreq(name, &[])).await;
        assert_eq!(answered(&answer), ifreq(name, &mtu.to_ne_bytes()), "{name:?}");
    }
    let rose0 = lsockemud.interface(SIOCSIFMTU, &ifreq(b"rose0", &251i32.to_ne_bytes())).await;
    assert_eq!(Reply::read(&rose0.data), Ok(done(&[])));
    let answer = lsockemud.interface(SIOCGIFMTU, &ifreq(b"rose0", &[])).await;
    assert_eq!(answered(&answer), ifreq(b"rose0", &[0xfb, 0x00, 0x00, 0x00]));
}

#[tokio::test]
async fn siocsifmtu_of_a_negative_mtu_is_einval_and_changes_nothing() {
    let lsockemud = lsockemud().await;
    let set = lsockemud.interface(SIOCSIFMTU, &ifreq(b"rose0", &(-1i32).to_ne_bytes())).await;
    assert_eq!(Reply::read(&set.data), Ok(failed(libc::EINVAL)));
    let answer = lsockemud.interface(SIOCGIFMTU, &ifreq(b"rose0", &[])).await;
    assert_eq!(answered(&answer), ifreq(b"rose0", &[0xf9, 0x00]));
}

#[tokio::test]
async fn siocsifaddr_is_eperm() {
    let lsockemud = lsockemud().await;
    let inet = [0x02, 0x00, 0x00, 0x00, 44, 128, 0, 1];
    let address = lsockemud.interface(SIOCSIFADDR, &ifreq(b"rose0", &inet)).await;
    assert_eq!(Reply::read(&address.data), Ok(failed(libc::EPERM)));
}

#[tokio::test]
async fn a_change_to_an_interface_not_ours_is_enodev() {
    let lsockemud = lsockemud().await;
    for request in [SIOCSIFADDR, SIOCSIFHWADDR, SIOCSIFMTU, SIOCSIFFLAGS] {
        let answer = lsockemud.interface(request, &ifreq(b"ax9", &[])).await;
        assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENODEV)), "{request:#x}");
    }
}

#[tokio::test]
async fn an_interface_request_for_a_name_or_index_not_ours_is_enodev() {
    let lsockemud = lsockemud().await;
    for request in [SIOCGIFHWADDR, SIOCGIFFLAGS, SIOCGIFINDEX, SIOCGIFMTU] {
        let answer = lsockemud.interface(request, &ifreq(b"ax9", &[])).await;
        assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENODEV)), "{request:#x}");
    }
    let answer = lsockemud.interface(SIOCGIFNAME, &ifreq(b"", &[0x07, 0, 0, 0])).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENODEV)));
}

#[tokio::test]
async fn siocgifconf_gives_every_interface_in_the_configurations_order_with_the_address_0_0_0_0() {
    let lsockemud = lsockemud().await;
    let answer = lsockemud.interface(SIOCGIFCONF, &[]).await;
    let listed = [
        ifreq(b"ax0", &[2, 0, 0, 0, 0, 0, 0, 0]),
        ifreq(b"nr0", &[2, 0, 0, 0, 0, 0, 0, 0]),
        ifreq(b"rose0", &[2, 0, 0, 0, 0, 0, 0, 0]),
        ifreq(b"ax1", &[2, 0, 0, 0, 0, 0, 0, 0]),
    ]
    .concat();
    assert_eq!(Reply::read(&answer.data), Ok(done(&listed)));
    assert!(answer.attached.is_none());
}

#[tokio::test]
async fn siocgifconf_lists_the_interfaces_while_packetd_is_out_of_reach() {
    let lsockemud = without_packetd().await;
    let answer = lsockemud.interface(SIOCGIFCONF, &[]).await;
    let Ok(Reply::Done { result: 0, data }) = Reply::read(&answer.data) else {
        panic!("no list: {:?}", answer.data);
    };
    assert_eq!(data.len(), 4 * 40);
}

#[tokio::test]
async fn an_interface_request_lsockemud_does_not_answer_is_enotty() {
    let lsockemud = lsockemud().await;
    let answer = lsockemud.interface(0x8915, &ifreq(b"ax0", &[])).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENOTTY)));
}

#[tokio::test]
async fn an_interface_request_whose_argument_is_not_an_ifreq_is_einval() {
    let lsockemud = lsockemud().await;
    let answer = lsockemud.interface(SIOCGIFHWADDR, b"ax0").await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::EINVAL)));
}

#[tokio::test]
async fn a_socket_leaves_the_table_when_the_program_has_closed_every_copy_of_it() {
    let lsockemud = lsockemud().await;
    let mut live = lsockemud.table.live();
    let (socket, _) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    assert_eq!(live.borrow_and_update().len(), 1);
    let copy = socket.try_clone().unwrap();
    drop(socket);
    let unbound = sockaddr_ax25([0; 7], 1, &[NULL]);
    assert_eq!(lsockemud.call(&copy, Call::GetSockName).await, done(&unbound));
    drop(copy);
    let gone = live.wait_for(HashSet::is_empty);
    tokio::time::timeout(PATIENCE, gone).await.unwrap().unwrap();
}

#[tokio::test]
async fn lsockemud_takes_the_place_of_a_socket_file_nothing_accepts_on() {
    let (directory, path) = service_path();
    let left = unix(SocketType::SEQPACKET);
    rustix::net::bind(&left, &SocketAddrUnix::new(&path).unwrap()).unwrap();
    drop(left);
    let lsockemud =
        Lsockemud::start(directory, path, attached().await, Vec::new(), Neighbors::default()).await;
    let (socket, name) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    assert_eq!(name, named(&socket, "ax25/seqpacket"));
}

#[tokio::test]
async fn lsockemud_leaves_a_socket_another_accepts_on_alone() {
    let lsockemud = lsockemud().await;
    let nowhere = watch::channel(None).1;
    let again = started(&lsockemud.path, nowhere, Vec::new(), Neighbors::default()).err().unwrap();
    assert_eq!(again.kind(), io::ErrorKind::AddrInUse);
    assert_eq!(
        again.to_string(),
        format!("another process is already accepting connections on {}", lsockemud.path.display())
    );
    let (socket, name) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    assert_eq!(name, named(&socket, "ax25/seqpacket"));
}

#[tokio::test]
async fn lsockemud_leaves_a_file_that_is_not_a_socket_alone() {
    let (_directory, path) = service_path();
    std::fs::write(&path, "kept").unwrap();
    let nowhere = watch::channel(None).1;
    assert!(started(&path, nowhere, Vec::new(), Neighbors::default()).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept");
}

#[tokio::test]
async fn a_request_sent_before_lsockemud_accepts_the_connection_is_a_message() {
    let (_directory, path) = service_path();
    let listener = listen(&path).unwrap();
    let connection = connected(&path);
    send(&connection, &Request::Call(Call::GetSockName).write(), None);
    let mut end = accepted(&listener);
    let Received::Message(message) = end.incoming.receive().await.unwrap() else {
        panic!("a request was read as the connection closing");
    };
    assert_eq!(message.data, &[1, 6][..]);
}

#[tokio::test]
async fn a_connection_closed_before_lsockemud_accepts_it_and_without_a_request_is_closed() {
    let (_directory, path) = service_path();
    let listener = listen(&path).unwrap();
    drop(connected(&path));
    let mut end = accepted(&listener);
    assert!(matches!(end.incoming.receive().await.unwrap(), Received::Closed));
}

#[tokio::test]
async fn with_packetd_gone_a_socket_request_is_enetdown() {
    let elsewhere = tokio::runtime::Runtime::new().unwrap();
    let address = elsewhere.spawn(serve_at(Double::default())).await.unwrap();
    let (directory, path) = service_path();
    let packetd = attach(&address);
    let mut attaching = packetd.clone();
    tokio::time::timeout(PATIENCE, attaching.wait_for(Option::is_some)).await.unwrap().unwrap();
    let lsockemud =
        Lsockemud::start(directory, path, packetd, Vec::new(), Neighbors::default()).await;
    lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    tokio::task::spawn_blocking(move || drop(elsewhere)).await.unwrap();
    assert_eq!(lsockemud.refuses(AF_AX25, SOCK_SEQPACKET, 0).await, failed(libc::ENETDOWN));
}

#[tokio::test]
async fn a_bind_holds_its_name_at_packetd_on_the_port_it_names() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.ax25().await;
    let reply = lsockemud.call(&socket, bind(sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1]))).await;
    assert_eq!(reply, done(&[]));
    assert_eq!(recorder.binds(), vec![bind_request("KZ2X", 7, &["vhf"])]);
}

#[tokio::test]
async fn a_bind_with_the_null_address_holds_its_name_at_packetd_on_every_port() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.ax25().await;
    let reply = lsockemud.call(&socket, bind(sockaddr_ax25(KZ2X_7, 1, &[NULL]))).await;
    assert_eq!(reply, done(&[]));
    assert_eq!(recorder.binds(), vec![bind_request("KZ2X", 7, &[])]);
}

#[tokio::test]
async fn getsockname_after_a_bind_is_the_address_and_its_ports_address() {
    let (lsockemud, _recorder) = recorded().await;
    let socket = lsockemud.ax25().await;
    lsockemud.call(&socket, bind(sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1]))).await;
    let expected = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&expected));
}

#[tokio::test]
async fn a_second_socket_bound_to_the_same_name_binds_nothing_at_packetd() {
    let (lsockemud, recorder) = recorded().await;
    let first = lsockemud.ax25().await;
    let second = lsockemud.ax25().await;
    let address = sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1]);
    assert_eq!(lsockemud.call(&first, bind(address.clone())).await, done(&[]));
    assert_eq!(lsockemud.call(&second, bind(address)).await, done(&[]));
    assert_eq!(recorder.binds(), vec![bind_request("KZ2X", 7, &["vhf"])]);
}

#[tokio::test]
async fn the_name_is_closed_at_packetd_when_the_last_socket_bound_to_it_is_closed() {
    let (lsockemud, recorder) = recorded().await;
    let mut live = lsockemud.table.live();
    let first = lsockemud.ax25().await;
    let second = lsockemud.ax25().await;
    let address = sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1]);
    lsockemud.call(&first, bind(address.clone())).await;
    lsockemud.call(&second, bind(address)).await;
    forgotten(&mut live, first).await;
    let other = lsockemud.ax25().await;
    lsockemud.call(&other, bind(sockaddr_ax25(KZ2X_1, 0, &[]))).await;
    assert_eq!(recorder.binds().len(), 2);
    assert_eq!(recorder.closes(), Vec::new());
    drop(second);
    let closes = until(|| Some(recorder.closes()).filter(|closes| !closes.is_empty())).await;
    assert_eq!(closes, vec![close_request(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn a_name_released_by_its_only_socket_is_closed_at_packetd_before_it_is_bound_again() {
    let (lsockemud, recorder) = recorded().await;
    let mut live = lsockemud.table.live();
    let mut socket = lsockemud.bound_on_vhf().await;
    for released in 1..=50 {
        let next = lsockemud.ax25().await;
        forgotten(&mut live, socket).await;
        let reply = lsockemud.call(&next, bind(sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1]))).await;
        assert_eq!(reply, done(&[]));
        assert_eq!((recorder.binds().len(), recorder.closes().len()), (released + 1, released));
        socket = next;
    }
}

#[tokio::test]
async fn a_name_packetd_refuses_is_eaddrinuse_and_leaves_the_socket_unbound() {
    let (lsockemud, recorder) = recorded().await;
    recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
    let socket = lsockemud.ax25().await;
    let reply = lsockemud.call(&socket, bind(sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1]))).await;
    assert_eq!(reply, failed(libc::EADDRINUSE));
    let unbound = sockaddr_ax25([0; 7], 1, &[NULL]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&unbound));
}

#[tokio::test]
async fn a_bind_holds_the_address_associated_with_the_user_who_asked() {
    let users = vec![
        User { uid: getuid(), id: id("KZ2X-3") },
        User { uid: Uid::from_raw(getuid().as_raw() + 1), id: id("KZ2X-4") },
    ];
    let (lsockemud, recorder) = recorded_with_users(users).await;
    let socket = lsockemud.ax25().await;
    assert_eq!(lsockemud.call(&socket, bind(sockaddr_ax25(KZ2X, 1, &[KZ2X_1]))).await, done(&[]));
    assert_eq!(recorder.binds(), vec![bind_request("KZ2X", 3, &["vhf"])]);
    let expected = sockaddr_ax25(KZ2X_3_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&expected));
}

#[tokio::test]
async fn a_blocking_connect_places_the_call_with_the_options_set_before_it() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.bound_on_vhf().await;
    for (name, value) in [(AX25_PACLEN, 128), (AX25_N2, 12), (AX25_WINDOW, 4)] {
        assert_eq!(lsockemud.call(&socket, setsockopt(name, value)).await, done(&[]));
    }
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    let options = vec![
        option(v1::ax25::option::Value::Pid(0xf0)),
        option(v1::ax25::option::Value::Window(4)),
        option(v1::ax25::option::Value::N2(12)),
        option(v1::ax25::option::Value::Paclen(128)),
    ];
    assert_eq!(recorder.connects(), vec![connect_request(options)]);
}

#[tokio::test]
async fn a_blocking_connect_is_answered_at_the_outcome_and_the_socket_answers_meanwhile() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    let connecting = lsockemud.connecting(&socket);
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&name));
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, failed(libc::EINPROGRESS));
    recorder.connects_held(0);
    let answer = tokio::time::timeout(PATIENCE, connecting).await.unwrap().unwrap();
    assert_eq!(Reply::read(&answer.data), Ok(done(&[])));
    let peer = to_n0call();
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, done(&peer));
}

#[tokio::test]
async fn a_blocking_connect_the_far_end_refuses_is_econnrefused_and_leaves_the_socket_bound() {
    let (lsockemud, _recorder) = recorded().await;
    let socket = lsockemud.bound_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, failed(libc::ECONNREFUSED));
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&name));
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn a_blocking_connect_that_fails_is_the_errno_of_its_cause() {
    for (event, errno) in [(timed_out(), libc::ETIMEDOUT), (no_route(), libc::EHOSTUNREACH)] {
        let (lsockemud, recorder) = recorded().await;
        recorder.hold_calls();
        let socket = lsockemud.bound_on_vhf().await;
        let connecting = lsockemud.connecting(&socket);
        until(|| (recorder.connects().len() == 1).then_some(())).await;
        recorder.tells_held(0, event);
        let answer = tokio::time::timeout(PATIENCE, connecting).await.unwrap().unwrap();
        assert_eq!(Reply::read(&answer.data), Ok(failed(errno)));
    }
}

#[tokio::test]
async fn a_blocking_connect_given_up_on_whose_call_connects_is_0_to_the_next_connect_and_carries_data()
 {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    lsockemud.give_up_on(&socket, connect(to_n0call())).await;
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    recorder.connects_held(0);
    let answered = lsockemud.connect_once_placed(&socket, to_n0call(), libc::EINPROGRESS).await;
    assert_eq!(answered, done(&[]));
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, failed(libc::EISCONN));
    send(&socket, b"first\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"first\r"[..]]);
}

#[tokio::test]
async fn a_blocking_connect_given_up_on_whose_call_fails_leaves_so_error_and_econnrefused_once() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    lsockemud.give_up_on(&socket, connect(to_n0call())).await;
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    recorder.tells_held(0, timed_out());
    let answered = lsockemud.connect_once_placed(&socket, to_n0call(), libc::EINPROGRESS).await;
    assert_eq!(answered, failed(libc::ECONNREFUSED));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[110, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_n0call())).await, Reply::Fill);
    until(|| (recorder.connects().len() == 2).then_some(())).await;
}

#[tokio::test]
async fn a_second_interruption_of_one_connect_has_no_reply() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    let connecting = lsockemud.asking(&socket, connect(to_n0call()));
    connecting.interrupt();
    connecting.interrupt();
    assert_eq!(connecting.replied().await, Reply::Fill);
    connecting.heard_nothing_more().await;
}

#[tokio::test]
async fn an_interrupted_blocking_connect_still_placed_is_fill_then_einprogress_and_writable_once_connected()
 {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    let connecting = lsockemud.asking(&socket, connect(to_n0call()));
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    connecting.interrupt();
    assert_eq!(connecting.replied().await, Reply::Fill);
    let count = fill(&socket);
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EINPROGRESS));
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, failed(libc::EINPROGRESS));
    assert!(!writable_within(&socket, Duration::ZERO).await);
    recorder.connects_held(0);
    assert!(writable_within(&socket, PATIENCE).await);
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    send(&socket, b"first\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"first\r"[..]]);
}

#[tokio::test]
async fn an_interrupted_blocking_connect_still_placed_that_then_fails_leaves_so_error_and_econnrefused()
 {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    let connecting = lsockemud.asking(&socket, connect(to_n0call()));
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    connecting.interrupt();
    assert_eq!(connecting.replied().await, Reply::Fill);
    let count = fill(&socket);
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EINPROGRESS));
    recorder.tells_held(0, timed_out());
    assert!(writable_within(&socket, PATIENCE).await);
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[110, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, failed(libc::ECONNREFUSED));
}

#[tokio::test]
async fn an_interrupted_blocking_connect_whose_call_connected_meanwhile_is_0_and_fills_nothing() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    let connecting = lsockemud.asking(&socket, connect(to_n0call()));
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    recorder.connects_held(0);
    let peer = done(&to_n0call());
    lsockemud.until_answered(&socket, Call::GetPeerName, &peer).await;
    connecting.interrupt();
    assert_eq!(connecting.replied().await, done(&[]));
    connecting.heard_nothing_more().await;
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, failed(libc::EISCONN));
    send(&socket, b"first\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"first\r"[..]]);
}

#[tokio::test]
async fn an_interrupted_blocking_connect_whose_call_failed_meanwhile_is_the_calls_errno_once() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    let connecting = lsockemud.asking(&socket, connect(to_n0call()));
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    recorder.tells_held(0, timed_out());
    lsockemud.until_answered(&socket, ioctl(SIOCAX25GETINFO, &[]), &done(&BOUND_INFO)).await;
    connecting.interrupt();
    assert_eq!(connecting.replied().await, failed(libc::ETIMEDOUT));
    connecting.heard_nothing_more().await;
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    assert!(writable_within(&socket, Duration::ZERO).await);
}

#[tokio::test]
async fn an_interruption_sent_right_behind_its_connect_is_answered_after_the_call_is_placed() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    for placed in 1..=50 {
        let socket = lsockemud.bound_on_vhf().await;
        let connecting = lsockemud.asking(&socket, connect(to_n0call()));
        connecting.interrupt();
        assert_eq!(connecting.replied().await, Reply::Fill);
        until(|| (recorder.connects().len() == placed).then_some(())).await;
    }
}

#[tokio::test]
async fn an_interrupted_connect_answered_at_once_has_that_one_reply() {
    let (lsockemud, _recorder) = recorded().await;
    let (datagram, _) = lsockemud.made(AF_AX25, SOCK_DGRAM, 0).await;
    let bound = lsockemud.call(&datagram, bind(sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1]))).await;
    assert_eq!(bound, done(&[]));
    let connecting = lsockemud.asking(&datagram, connect(to_n0call()));
    connecting.interrupt();
    assert_eq!(connecting.replied().await, done(&[]));
    connecting.heard_nothing_more().await;
    let unbound = lsockemud.ax25().await;
    let connecting = lsockemud.asking(&unbound, connect(to_n0call()));
    connecting.interrupt();
    assert_eq!(connecting.replied().await, failed(libc::EINVAL));
    connecting.heard_nothing_more().await;
}

#[tokio::test]
async fn interrupting_a_second_threads_connect_leaves_the_first_waiting_for_the_call() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    let first = lsockemud.asking(&socket, connect(to_n0call()));
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    let second = lsockemud.asking(&socket, connect(to_n0call()));
    second.interrupt();
    assert_eq!(second.replied().await, failed(libc::EINPROGRESS));
    first.heard_nothing_more().await;
    recorder.connects_held(0);
    assert_eq!(first.replied().await, done(&[]));
}

#[tokio::test]
async fn an_interruption_with_no_request_before_it_is_eproto() {
    let (lsockemud, _recorder) = recorded().await;
    let answer = exchange(&lsockemud.path, Interrupted.write(), None).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::EPROTO)));
}

#[tokio::test]
async fn a_nonblocking_connect_is_fill_then_einprogress_and_writable_once_the_call_connects() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_n0call())).await, Reply::Fill);
    let count = fill(&socket);
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EINPROGRESS));
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    assert!(!writable_within(&socket, Duration::ZERO).await);
    recorder.connects_held(0);
    assert!(writable_within(&socket, PATIENCE).await);
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    let peer = to_n0call();
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, done(&peer));
}

#[tokio::test]
async fn a_nonblocking_connect_that_fails_is_writable_and_so_error_gives_the_errno_once() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_n0call())).await, Reply::Fill);
    let count = fill(&socket);
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EINPROGRESS));
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    assert!(!writable_within(&socket, Duration::ZERO).await);
    recorder.tells_held(0, timed_out());
    assert!(writable_within(&socket, PATIENCE).await);
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[110, 0, 0, 0]));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn a_nonblocking_connect_whose_call_connects_at_once_writes_no_filler_to_the_circuit() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.bound_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_n0call())).await, Reply::Fill);
    let count = fill(&socket);
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    assert_eq!(recorder.written(0), Vec::<bytes::Bytes>::new());
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EINPROGRESS));
    assert!(writable_within(&socket, PATIENCE).await);
    send(&socket, b"first\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"first\r"[..]]);
}

#[tokio::test]
async fn a_nonblocking_connect_whose_call_fails_at_once_is_writable_after_filled() {
    let (lsockemud, recorder) = recorded().await;
    let socket = lsockemud.bound_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_n0call())).await, Reply::Fill);
    let count = fill(&socket);
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EINPROGRESS));
    assert!(writable_within(&socket, PATIENCE).await);
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[111, 0, 0, 0]));
}

#[tokio::test]
async fn what_the_program_wrote_before_a_blocking_connect_is_discarded() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let socket = lsockemud.bound_on_vhf().await;
    send(&socket, b"early\r", None);
    send(&socket, b"too early\r", None);
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    assert_eq!(recorder.written(0), Vec::<bytes::Bytes>::new());
    send(&socket, b"first\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"first\r"[..]]);
}

#[tokio::test]
async fn what_the_program_wrote_before_a_nonblocking_connect_is_discarded_before_the_filler() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    send(&socket, b"early\r", None);
    send(&socket, b"too early\r", None);
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_n0call())).await, Reply::Fill);
    let count = fill(&socket);
    let filled = Call::Filled { count };
    assert_eq!(lsockemud.call(&socket, filled).await, failed(libc::EINPROGRESS));
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    recorder.connects_held(0);
    assert!(writable_within(&socket, PATIENCE).await);
    assert_eq!(recorder.written(0), Vec::<bytes::Bytes>::new());
    send(&socket, b"first\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"first\r"[..]]);
}

#[tokio::test]
async fn what_the_program_writes_is_written_to_the_circuit_a_packet_each() {
    let (_lsockemud, recorder, socket) = on_a_circuit().await;
    send(&socket, b"one\r", None);
    send(&socket, b"two\r", None);
    assert_eq!(written(&recorder, 2).await, [&b"one\r"[..], b"two\r"]);
}

#[tokio::test]
async fn what_the_circuit_receives_is_read_by_the_program_a_packet_each() {
    let (_lsockemud, recorder, socket) = on_a_circuit().await;
    recorder.send_on(0, bytes::Bytes::from_static(b"hello\r"));
    recorder.send_on(0, bytes::Bytes::from_static(b"there\r"));
    assert_eq!(read(&socket, 2).await, [&b"hello\r"[..], b"there\r"]);
}

#[tokio::test]
async fn a_write_longer_than_the_circuits_largest_packet_arrives_split() {
    let (_lsockemud, recorder, socket) = on_a_circuit().await;
    let long: Vec<u8> = (0..600u32).map(|n| (n % 251) as u8).collect();
    send(&socket, &long, None);
    assert_eq!(written(&recorder, 3).await, [&long[..256], &long[256..512], &long[512..]]);
}

#[tokio::test]
async fn with_ax25_pidincl_the_first_octet_of_each_packet_is_the_pid() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    assert_eq!(lsockemud.call(&socket, setsockopt(AX25_PIDINCL, 1)).await, done(&[]));
    send(&socket, b"\xf0hi\r", None);
    send(&socket, b"\xccdropped", None);
    send(&socket, b"\xf0kept\r", None);
    assert_eq!(written(&recorder, 2).await, [&b"hi\r"[..], b"kept\r"]);
    recorder.send_on(0, bytes::Bytes::from_static(b"ok\r"));
    assert_eq!(read(&socket, 1).await, [b"\xf0ok\r"]);
}

#[tokio::test]
async fn an_option_set_on_a_connected_socket_is_set_on_its_circuit() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    assert_eq!(lsockemud.call(&socket, setsockopt(AX25_N2, 12)).await, done(&[]));
    let options = until(|| Some(recorder.options(0)).filter(|options| !options.is_empty())).await;
    assert_eq!(options, vec![option(v1::ax25::option::Value::N2(12))]);
}

#[tokio::test]
async fn while_the_program_does_not_read_the_socket_answers_and_no_packet_is_lost() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    let packets: Vec<Vec<u8>> =
        (0..2000).map(|n| format!("{n:04} {}\r", "x".repeat(100)).into_bytes()).collect();
    for packet in &packets {
        recorder.send_on(0, bytes::Bytes::from(packet.clone()));
    }
    assert_eq!(read(&socket, 1).await, packets[..1]);
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&name));
    assert_eq!(read(&socket, 1999).await, packets[1..]);
}

async fn written_until_held_off(socket: &OwnedFd) -> Vec<bytes::Bytes> {
    let mut sent = Vec::new();
    while sent.len() < CEILING {
        let packet = format!("{:06} {}\r", sent.len(), "x".repeat(192));
        match rustix::net::send(socket, packet.as_bytes(), SendFlags::DONTWAIT) {
            Ok(_) => sent.push(bytes::Bytes::from(packet)),
            Err(Errno::AGAIN) if !writable_within(socket, HELD_OFF).await => return sent,
            Err(Errno::AGAIN) => {}
            Err(errno) => panic!("writing to the socket: {errno}"),
        }
    }
    sent
}

#[tokio::test]
async fn a_circuit_that_takes_no_packets_holds_the_program_off_and_loses_nothing() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    recorder.hold_writes();
    let sent = written_until_held_off(&socket).await;
    assert!(sent.len() < CEILING, "the program was never held off");
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, done(&name));
    recorder.take_writes();
    assert_eq!(written(&recorder, sent.len()).await, sent);
    assert!(writable_within(&socket, PATIENCE).await);
}

fn rejected(descriptor: &'static [u8]) -> v1::RejectRequest {
    let dialed = v1::ax25::Dialed { descriptor: bytes::Bytes::from_static(descriptor) };
    let reject = v1::ax25::Reject { call: Some(v1::ax25::reject::Call::Dialed(dialed)) };
    v1::RejectRequest { protocol: Some(v1::reject_request::Protocol::Ax25(reject)) }
}

#[tokio::test]
async fn the_programs_close_disconnects_the_circuit_after_what_it_wrote_and_releases_the_name() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    let mut live = lsockemud.table.live();
    send(&socket, b"last\r", None);
    forgotten(&mut live, socket).await;
    assert_eq!(recorder.written(0), [&b"last\r"[..]]);
    assert_eq!(recorder.disconnects(0), 1);
    let closes = until(|| Some(recorder.closes()).filter(|closes| !closes.is_empty())).await;
    assert_eq!(closes, vec![close_request(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn the_programs_close_abandons_a_call_still_being_placed() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_n0call())).await, Reply::Fill);
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    drop(socket);
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| !rejects.is_empty())).await;
    assert_eq!(rejects, vec![rejected(&[b'd', 0, 0, 0, 0, 0, 0, 0, 3])]);
}

#[tokio::test]
async fn the_programs_close_during_a_blocking_connect_abandons_the_call() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    let gave_up = connected(&lsockemud.path);
    send(&gave_up, &Request::Call(connect(to_n0call())).write(), Some(socket.as_fd()));
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    drop(socket);
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| !rejects.is_empty())).await;
    assert_eq!(rejects, vec![rejected(&[b'd', 0, 0, 0, 0, 0, 0, 0, 3])]);
    drop(gave_up);
}

#[tokio::test]
async fn the_far_end_disconnecting_gives_end_of_file_and_leaves_the_socket_until_the_program_closes_it()
 {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    let mut live = lsockemud.table.live();
    let named = lsockemud.call(&socket, Call::GetSockName).await;
    recorder.close(0);
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.call(&socket, Call::GetSockName).await, named);
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, failed(libc::ENOTCONN));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
    let sent = rustix::net::send(&socket, b"late\r", SendFlags::NOSIGNAL);
    assert_eq!(sent, Err(rustix::io::Errno::PIPE));
    assert!(live.borrow_and_update().contains(&Cookie::of(&socket).unwrap()));
    forgotten(&mut live, socket).await;
    let closes = until(|| Some(recorder.closes()).filter(|closes| !closes.is_empty())).await;
    assert_eq!(closes, vec![close_request(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

#[tokio::test]
async fn after_an_orderly_disconnect_an_empty_read_is_enotconn_whenever_it_began_and_ends_again() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    recorder.close(0);
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
    assert!(readable_within(&socket, Duration::ZERO).await);
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, LATER).await, failed(libc::ENOTCONN));
    assert!(readable_within(&socket, Duration::ZERO).await);
}

#[tokio::test]
async fn a_read_waiting_when_the_circuit_timed_out_is_etimedout_once_and_then_enotconn() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    recorder.ends(0, calls::Cause::Protocol(ax25::wire::Ended::TimedOut));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ETIMEDOUT));
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn a_read_begun_after_the_circuit_timed_out_is_enotconn_and_so_error_etimedout_once() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    recorder.ends(0, calls::Cause::Protocol(ax25::wire::Ended::TimedOut));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, LATER).await, failed(libc::ENOTCONN));
    let timed_out = libc::ETIMEDOUT.to_le_bytes();
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&timed_out));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn a_read_waiting_when_the_far_end_reset_the_circuit_is_econnreset_once() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    recorder.ends(0, calls::Cause::Protocol(ax25::wire::Ended::Reset));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ECONNRESET));
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn a_read_waiting_when_the_far_end_sent_dm_with_all_acknowledged_is_econnreset_once() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    recorder.ends(0, calls::Cause::Protocol(ax25::wire::Ended::DmAllAcknowledged));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ECONNRESET));
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn a_read_waiting_when_the_far_end_disconnected_is_enotconn_and_leaves_no_error() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    recorder.ends(0, calls::Cause::Protocol(ax25::wire::Ended::Disconnected));
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, WAITING).await, failed(libc::ENOTCONN));
    assert_eq!(lsockemud.call(&socket, so_error()).await, done(&[0, 0, 0, 0]));
}

#[tokio::test]
async fn an_empty_read_on_a_connected_socket_is_an_empty_packet() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    recorder.send_on(0, bytes::Bytes::new());
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, LATER).await, done(&[]));
    assert_eq!(lsockemud.empty_read(&socket, true, LATER).await, done(&[]));
}

#[tokio::test]
async fn an_empty_read_once_the_far_end_has_disconnected_is_enotconn() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    recorder.close(0);
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.empty_read(&socket, false, LATER).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn an_empty_read_on_a_socket_that_is_not_connected_is_enotconn() {
    let (lsockemud, _recorder) = recorded().await;
    let unbound = lsockemud.ax25().await;
    assert_eq!(lsockemud.empty_read(&unbound, false, LATER).await, failed(libc::ENOTCONN));
    let bound = lsockemud.bound_on_vhf().await;
    assert_eq!(lsockemud.empty_read(&bound, false, LATER).await, failed(libc::ENOTCONN));
    let listener = lsockemud.listening(5).await;
    assert_eq!(lsockemud.empty_read(&listener, false, LATER).await, failed(libc::ENOTCONN));
}

#[tokio::test]
async fn an_empty_read_on_a_socket_made_for_a_call_that_arrived_is_an_empty_packet() {
    let (lsockemud, _recorder, _listener, accepted) = on_an_answered_call().await;
    assert_eq!(lsockemud.empty_read(&accepted, false, LATER).await, done(&[]));
}

#[tokio::test]
async fn an_empty_read_on_a_datagram_or_packet_socket_is_an_empty_datagram() {
    let (lsockemud, _recorder) = recorded().await;
    let (datagram, _) = lsockemud.made(AF_AX25, SOCK_DGRAM, 0).await;
    assert_eq!(lsockemud.empty_read(&datagram, false, LATER).await, done(&[]));
    let (packet, _) = lsockemud.made(AF_PACKET, SOCK_PACKET, ETH_P_AX25).await;
    assert_eq!(lsockemud.empty_read(&packet, false, LATER).await, done(&[]));
}

#[tokio::test]
async fn an_empty_read_with_no_socket_attached_is_enotsock() {
    let (lsockemud, _recorder) = recorded().await;
    let answer = lsockemud.ask(Request::EmptyRead { peeked: false, entered: LATER }, None).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENOTSOCK)));
}

#[tokio::test]
async fn packetd_ending_the_registration_ends_the_circuits_socket() {
    let (lsockemud, recorder, socket) = on_a_circuit().await;
    recorder.end_registration();
    assert_eq!(read(&socket, 1).await, [Vec::<u8>::new()]);
    assert_eq!(lsockemud.call(&socket, Call::GetPeerName).await, failed(libc::ENOTCONN));
}

fn caller() -> ax25::wire::Caller {
    ax25::wire::Caller {
        remote: id("N0CALL"),
        local: id("KZ2X-7"),
        via: Digipeaters::new(vec![id("G4KLX")]).unwrap(),
        link: Link {
            port: "vhf".parse::<port::Name>().unwrap(),
            medium: Medium::Wire,
            bit_rate: 1200,
            largest_frame: 330,
        },
        version: Some(ax25::wire::Version::V2_0),
        rides_link: false,
        pid: ax25::wire::ClientPid::TEXT,
        behind: Digipeaters::DIRECT,
    }
}

fn answer_request(ringing: &'static [u8], options: Vec<v1::ax25::Option>) -> v1::AnswerRequest {
    let ringing = Some(v1::ax25::Ringing { descriptor: bytes::Bytes::from_static(ringing) });
    let answer = v1::ax25::Answer { ringing, options };
    v1::AnswerRequest { protocol: Some(v1::answer_request::Protocol::Ax25(answer)) }
}

fn answered_as_text(ringing: &'static [u8]) -> v1::AnswerRequest {
    answer_request(ringing, vec![option(v1::ax25::option::Value::Pid(0xf0))])
}

fn rejected_ringing(descriptor: &'static [u8]) -> v1::RejectRequest {
    let ringing = v1::ax25::Ringing { descriptor: bytes::Bytes::from_static(descriptor) };
    let reject = v1::ax25::Reject { call: Some(v1::ax25::reject::Call::Ringing(ringing)) };
    v1::RejectRequest { protocol: Some(v1::reject_request::Protocol::Ax25(reject)) }
}

async fn accept(listener: &OwnedFd) -> Message {
    let listener = listener.try_clone().unwrap();
    tokio::task::spawn_blocking(move || {
        set_receive_timeout(&listener);
        socket::accept(&listener)
    })
    .await
    .unwrap()
}

async fn answers(recorder: &Recorder, count: usize) -> Vec<v1::AnswerRequest> {
    until(|| Some(recorder.answers()).filter(|answers| answers.len() >= count)).await
}

async fn disconnected(recorder: &Recorder, circuit: usize) {
    until(|| (recorder.disconnects(circuit) == 1).then_some(())).await;
}

impl Lsockemud {
    async fn listen(&self, socket: &OwnedFd, backlog: i32) {
        assert_eq!(self.call(socket, Call::Listen { backlog }).await, done(&[]));
    }

    async fn listening(&self, backlog: i32) -> OwnedFd {
        let socket = self.bound_on_vhf().await;
        self.listen(&socket, backlog).await;
        socket
    }

    async fn file(&self, path: &[u8]) -> String {
        let answer = self.ask(Request::Open { path: path.to_vec() }, None).await;
        assert_eq!(Reply::read(&answer.data), Ok(Reply::Done { result: 0, data: Vec::new() }));
        let mut text = String::new();
        std::fs::File::from(answer.attached.unwrap()).read_to_string(&mut text).unwrap();
        text
    }
}

async fn on_an_answered_call() -> (Lsockemud, Recorder, OwnedFd, OwnedFd) {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.listening(5).await;
    recorder.rings(0, caller());
    let accepted = accept(&listener).await.attached.unwrap();
    (lsockemud, recorder, listener, accepted)
}

#[tokio::test]
async fn a_listening_socket_reads_so_acceptconn_as_1() {
    let (lsockemud, _recorder) = recorded().await;
    let listener = lsockemud.listening(5).await;
    let acceptconn = Call::GetSockOpt { level: SOL_SOCKET, name: SO_ACCEPTCONN, length: 4 };
    assert_eq!(lsockemud.call(&listener, acceptconn).await, done(&[1, 0, 0, 0]));
}

#[tokio::test]
async fn a_call_that_rings_a_listening_socket_is_answered_and_its_socket_waits_to_be_accepted() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.listening(5).await;
    recorder.rings(0, caller());
    assert_eq!(
        answers(&recorder, 1).await,
        vec![answered_as_text(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3])]
    );
    assert!(readable_within(&listener, PATIENCE).await);
    let Message { data, attached } = accept(&listener).await;
    assert_eq!(data, sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]));
    let accepted = attached.unwrap();
    assert_eq!(name_of(&accepted), named(&accepted, "ax25/seqpacket"));
    assert_ne!(Cookie::of(&accepted), Cookie::of(&listener));
    assert_eq!(recorder.rejects(), Vec::new());
}

#[tokio::test]
async fn an_accepted_socket_is_named_for_the_address_called_and_its_peer_is_the_caller() {
    let (lsockemud, _recorder, _listener, accepted) = on_an_answered_call().await;
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(lsockemud.call(&accepted, Call::GetSockName).await, done(&name));
    let peer = sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]);
    assert_eq!(lsockemud.call(&accepted, Call::GetPeerName).await, done(&peer));
}

#[tokio::test]
async fn an_accepted_socket_carries_packets_both_ways_and_its_close_disconnects_its_circuit() {
    let (lsockemud, recorder, _listener, accepted) = on_an_answered_call().await;
    send(&accepted, b"welcome\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"welcome\r"[..]]);
    recorder.send_on(0, bytes::Bytes::from_static(b"hello\r"));
    assert_eq!(read(&accepted, 1).await, [b"hello\r"]);
    let mut live = lsockemud.table.live();
    forgotten(&mut live, accepted).await;
    assert_eq!(recorder.disconnects(0), 1);
}

#[tokio::test]
async fn a_call_is_answered_with_the_options_set_on_the_listener_but_the_window_and_the_version() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.bound_on_vhf().await;
    for (name, value) in [(AX25_EXTSEQ, 1), (AX25_WINDOW, 32), (AX25_N2, 12), (AX25_PACLEN, 128)] {
        assert_eq!(lsockemud.call(&listener, setsockopt(name, value)).await, done(&[]));
    }
    lsockemud.listen(&listener, 5).await;
    recorder.rings(0, caller());
    let options = vec![
        option(v1::ax25::option::Value::Pid(0xf0)),
        option(v1::ax25::option::Value::N2(12)),
        option(v1::ax25::option::Value::Paclen(128)),
    ];
    let expected = answer_request(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3], options);
    assert_eq!(answers(&recorder, 1).await, vec![expected]);
}

#[tokio::test]
async fn with_a_backlog_of_1_and_two_calls_waiting_a_third_is_refused_until_one_is_accepted() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.listening(1).await;
    for _ in 0..3 {
        recorder.rings(0, caller());
    }
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| !rejects.is_empty())).await;
    assert_eq!(rejects, vec![rejected_ringing(&[b'r', 0, 0, 0, 0, 0, 0, 0, 7])]);
    let _first = accept(&listener).await;
    recorder.rings(0, caller());
    let answered = vec![
        answered_as_text(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3]),
        answered_as_text(&[b'r', 0, 0, 0, 0, 0, 0, 0, 5]),
        answered_as_text(&[b'r', 0, 0, 0, 0, 0, 0, 0, 13]),
    ];
    assert_eq!(answers(&recorder, 3).await, answered);
    assert_eq!(recorder.rejects().len(), 1);
}

#[tokio::test]
async fn a_call_to_a_bound_socket_that_does_not_listen_is_rejected() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let _bound = lsockemud.bound_on_vhf().await;
    recorder.rings(0, caller());
    let rejects = until(|| Some(recorder.rejects()).filter(|rejects| !rejects.is_empty())).await;
    assert_eq!(rejects, vec![rejected_ringing(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3])]);
    assert_eq!(recorder.answers(), Vec::new());
}

#[tokio::test]
async fn of_two_sockets_listening_at_one_name_the_one_bound_last_takes_the_call() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let bound_first = lsockemud.bound_on_vhf().await;
    let bound_last = lsockemud.bound_on_vhf().await;
    lsockemud.listen(&bound_last, 5).await;
    lsockemud.listen(&bound_first, 5).await;
    recorder.rings(0, caller());
    assert!(readable_within(&bound_last, PATIENCE).await);
    assert!(accept(&bound_last).await.attached.is_some());
    assert!(!readable_within(&bound_first, Duration::ZERO).await);
}

#[tokio::test]
async fn closing_a_listening_socket_disconnects_the_calls_it_had_not_accepted() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.listening(5).await;
    recorder.rings(0, caller());
    recorder.rings(0, caller());
    answers(&recorder, 2).await;
    drop(listener);
    disconnected(&recorder, 0).await;
    disconnected(&recorder, 1).await;
}

#[tokio::test]
async fn closing_a_listening_socket_leaves_an_accepted_call_up_and_its_name_held_until_it_closes() {
    let (lsockemud, recorder, listener, accepted) = on_an_answered_call().await;
    let mut live = lsockemud.table.live();
    forgotten(&mut live, listener).await;
    send(&accepted, b"still here\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"still here\r"[..]]);
    assert_eq!((recorder.disconnects(0), recorder.closes()), (0, Vec::new()));
    forgotten(&mut live, accepted).await;
    assert_eq!(recorder.disconnects(0), 1);
    let closes = until(|| Some(recorder.closes()).filter(|closes| !closes.is_empty())).await;
    assert_eq!(closes, vec![close_request(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1])]);
}

impl Lsockemud {
    async fn give_back(&self, listener: &OwnedFd, call: OwnedFd) -> Reply {
        let path = self.path.clone();
        let listener = listener.try_clone().unwrap();
        let answer = tokio::task::spawn_blocking(move || {
            let connection = connected(&path);
            set_receive_timeout(&connection);
            let attached = [listener.as_fd(), call.as_fd()];
            send_attaching(&connection, &Request::GiveBack.write(), &attached);
            receive(&connection)
        })
        .await
        .unwrap();
        Reply::read(&answer.data).unwrap()
    }
}

#[tokio::test]
async fn a_call_given_back_waits_to_be_accepted_again_with_the_callers_address_and_stays_up() {
    let (lsockemud, recorder, listener, accepted) = on_an_answered_call().await;
    let cookie = Cookie::of(&accepted).unwrap();
    assert_eq!(lsockemud.give_back(&listener, accepted).await, done(&[]));
    let Message { data, attached } = accept(&listener).await;
    assert_eq!(data, sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]));
    let accepted = attached.unwrap();
    assert_eq!(Cookie::of(&accepted).unwrap(), cookie);
    send(&accepted, b"welcome\r", None);
    assert_eq!(written(&recorder, 1).await, [&b"welcome\r"[..]]);
    assert_eq!(recorder.disconnects(0), 0);
}

#[tokio::test]
async fn a_call_given_back_waits_behind_the_calls_already_waiting() {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let listener = lsockemud.listening(5).await;
    recorder.rings(0, caller());
    recorder.rings(0, caller());
    answers(&recorder, 2).await;
    let first = accept(&listener).await.attached.unwrap();
    let first_cookie = Cookie::of(&first).unwrap();
    assert_eq!(lsockemud.give_back(&listener, first).await, done(&[]));
    let second = accept(&listener).await.attached.unwrap();
    assert_ne!(Cookie::of(&second).unwrap(), first_cookie);
    let given_back = accept(&listener).await.attached.unwrap();
    assert_eq!(Cookie::of(&given_back).unwrap(), first_cookie);
}

#[tokio::test]
async fn a_call_whose_circuit_ended_is_not_queued_again() {
    let (lsockemud, recorder, listener, accepted) = on_an_answered_call().await;
    recorder.close(0);
    lsockemud.until_answered(&accepted, Call::GetPeerName, &failed(libc::ENOTCONN)).await;
    assert_eq!(lsockemud.give_back(&listener, accepted).await, failed(libc::ENOTCONN));
    assert!(!readable_within(&listener, HELD_OFF).await);
}

const SIOCAX25GETINFO: u64 = 0x89ed;
const SIOCAX25GETINFOOLD: u64 = 0x89e9;

const CONNECTED_INFO: [u8; 76] = [
    12, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0x2c, 1, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 5, 0, 0, 0, 3, 0, 0, 0, 2, 0,
    0, 0, 5, 0, 0, 0, 0, 1, 0, 0, 4, 0, 0, 0,
];

const BOUND_INFO: [u8; 76] = [
    10, 0, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0x2c, 1, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 2, 0, 0, 0,
];

#[tokio::test]
async fn siocax25getinfo_on_a_connected_socket_is_its_options_and_its_circuits_status_in_both_forms()
 {
    let (lsockemud, recorder) = recorded().await;
    recorder.circuits_as(Some(established()));
    let sequence = SequenceNumbers { send: 5, receive: 3, acknowledged: 2 };
    recorder.figures_as(Some(Figures { unsent: 2, window: 1, sequence, ..Figures::default() }));
    let socket = lsockemud.bound_on_vhf().await;
    for (name, value) in [(AX25_T1, 5), (AX25_N2, 12)] {
        assert_eq!(lsockemud.call(&socket, setsockopt(name, value)).await, done(&[]));
    }
    assert_eq!(lsockemud.call(&socket, connect(to_n0call())).await, done(&[]));
    let present = lsockemud.call(&socket, ioctl(SIOCAX25GETINFO, &[])).await;
    assert_eq!(present, done(&CONNECTED_INFO));
    let deprecated = lsockemud.call(&socket, ioctl(SIOCAX25GETINFOOLD, &[])).await;
    assert_eq!(deprecated, done(&CONNECTED_INFO[..52]));
}

#[tokio::test]
async fn siocax25getinfo_on_a_bound_socket_asks_packetd_nothing() {
    let (lsockemud, _recorder) = recorded().await;
    let socket = lsockemud.bound_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCAX25GETINFO, &[])).await, done(&BOUND_INFO));
}

#[tokio::test]
async fn siocax25getinfo_on_a_connected_socket_whose_status_packetd_refuses_is_eio() {
    let (lsockemud, _recorder, socket) = on_a_circuit().await;
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCAX25GETINFO, &[])).await, failed(libc::EIO));
}

#[tokio::test]
async fn an_ioctl_on_an_ax25_socket_other_than_siocax25getinfo_is_einval() {
    let (lsockemud, _recorder, socket) = on_a_circuit().await;
    for request in [0x89e0, 0x5411, 0x541b] {
        let reply = lsockemud.call(&socket, ioctl(request, &[])).await;
        assert_eq!(reply, failed(libc::EINVAL), "{request:#x}");
    }
}

fn inode(socket: &OwnedFd) -> u64 {
    rustix::fs::fstat(socket).unwrap().st_ino
}

mod control;
mod datagrams;
mod digipeater;
mod every_pid;
mod files;
mod netrom;
mod packet_sockets;
mod rose;
mod routes;
mod stream;
