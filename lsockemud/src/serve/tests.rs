// SPDX-License-Identifier: ISC

use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rax25_wire::{Call, Family, Kind, Name, Reply, Request};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, sockopt};
use tempfile::TempDir;
use tokio::sync::{Mutex, MutexGuard};
use urf::packet::double::{Double, serve_at};

use super::*;
use crate::pair::Message;
use crate::testing::{name_of, patient, receive, send};

const PATIENCE: Duration = Duration::from_secs(5);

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

static NAMES: Mutex<()> = Mutex::const_new(());

struct Lsockemud {
    _names: MutexGuard<'static, ()>,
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
    let packetd = attach(&serve_at(Double::default()).await);
    let mut attaching = packetd.clone();
    tokio::time::timeout(PATIENCE, attaching.wait_for(Option::is_some)).await.unwrap().unwrap();
    packetd
}

async fn lsockemud() -> Lsockemud {
    let (directory, path) = service_path();
    Lsockemud::start(directory, path, attached().await).await
}

async fn without_packetd() -> Lsockemud {
    let (directory, path) = service_path();
    let nowhere = urf::dial::Address::Unix(directory.path().join("packetd.sock"));
    Lsockemud::start(directory, path, attach(&nowhere)).await
}

async fn exchange(path: &Path, message: Vec<u8>, attached: Option<OwnedFd>) -> Message {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let connection = unix(SocketType::SEQPACKET);
        rustix::net::connect(&connection, &SocketAddrUnix::new(&path).unwrap()).unwrap();
        patient(&connection);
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
        packetd: watch::Receiver<Option<packet::Handle>>,
    ) -> Self {
        let names = NAMES.lock().await;
        let table = start(&path, packetd).unwrap();
        Self { _names: names, _directory: directory, path, table }
    }

    async fn ask(&self, request: Request<'_>, attached: Option<OwnedFd>) -> Message {
        exchange(&self.path, request.write(), attached).await
    }

    async fn socket(&self, domain: i32, kind: i32, protocol: i32) -> Message {
        self.ask(Request::Socket { domain, kind, protocol }, None).await
    }

    async fn refuses(&self, domain: i32, kind: i32, protocol: i32) -> Reply<'static> {
        let answer = self.socket(domain, kind, protocol).await;
        assert!(answer.attached.is_none(), "a refusal with a descriptor");
        owned(Reply::read(&answer.data).unwrap())
    }

    async fn made(&self, domain: i32, kind: i32, protocol: i32) -> (OwnedFd, String) {
        let answer = self.socket(domain, kind, protocol).await;
        assert_eq!(Reply::read(&answer.data), Ok(Reply::Done { result: 0, data: &[] }));
        let socket = answer.attached.unwrap();
        let name = String::from_utf8(name_of(&socket)).unwrap();
        (socket, name)
    }
}

fn owned(reply: Reply<'_>) -> Reply<'static> {
    match reply {
        Reply::Failed { errno } => Reply::Failed { errno },
        Reply::Fill => Reply::Fill,
        Reply::Done { result, data } => panic!("done: {result}, {data:?}"),
    }
}

fn failed(errno: i32) -> Reply<'static> {
    Reply::Failed { errno }
}

#[tokio::test]
async fn a_socket_request_returns_a_descriptor_named_for_its_family_type_and_number() {
    let lsockemud = lsockemud().await;
    let (first, first_name) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    let (_second, second_name) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    assert_eq!(first_name, "rax25/ax25/seqpacket/1");
    assert_eq!(second_name, "rax25/ax25/seqpacket/2");
    assert_eq!(sockopt::socket_type(&first).unwrap(), SocketType::SEQPACKET);
}

#[tokio::test]
async fn each_family_and_type_of_ours_is_named_for_itself() {
    let lsockemud = lsockemud().await;
    let wanted = [
        (AF_AX25, SOCK_DGRAM, 0, "rax25/ax25/dgram/1"),
        (AF_AX25, SOCK_RAW, 0, "rax25/ax25/raw/2"),
        (AF_NETROM, SOCK_SEQPACKET, 0, "rax25/netrom/seqpacket/3"),
        (AF_ROSE, SOCK_SEQPACKET, 0, "rax25/rose/seqpacket/4"),
        (AF_PACKET, SOCK_PACKET, ETH_P_AX25, "rax25/packet/packet/5"),
        (AF_PACKET, SOCK_RAW, ETH_P_AX25, "rax25/packet/raw/6"),
        (AF_PACKET, SOCK_DGRAM, ETH_P_AX25, "rax25/packet/dgram/7"),
        (AF_PACKET, SOCK_PACKET, ETH_P_ALL, "rax25/packet/packet/8"),
    ];
    let mut held = Vec::new();
    for (domain, kind, protocol, expected) in wanted {
        let (socket, name) = lsockemud.made(domain, kind, protocol).await;
        assert_eq!(name, expected);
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
    assert_eq!(lsockemud.refuses(AF_AX25, SOCK_STREAM, 0).await, failed(libc::ESOCKTNOSUPPORT));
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
    assert_eq!(answer.data, [1, 2, 71, 0, 0, 0]);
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
async fn a_request_about_one_of_our_sockets_is_eopnotsupp_for_now() {
    let lsockemud = lsockemud().await;
    let (socket, _) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    let answer = lsockemud.ask(Request::Call(Call::GetSockName), Some(socket)).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::EOPNOTSUPP)));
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
    let answer = lsockemud.ask(Request::Call(Call::Bind { address: &[] }), Some(impostor)).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENOTCONN)));
}

#[tokio::test]
async fn an_open_request_finds_no_file_for_now() {
    let lsockemud = lsockemud().await;
    let answer = lsockemud.ask(Request::Open { path: b"/proc/net/dev" }, None).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENOENT)));
}

#[tokio::test]
async fn a_socket_leaves_the_table_when_the_program_has_closed_every_copy_of_it() {
    let lsockemud = lsockemud().await;
    let mut live = lsockemud.table.live();
    let (socket, _) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    let name = Name { family: Family::Ax25, kind: Kind::Seqpacket, cookie: 1 };
    assert!(live.borrow_and_update().contains(&name));
    let copy = socket.try_clone().unwrap();
    drop(socket);
    let answer =
        lsockemud.ask(Request::Call(Call::GetSockName), Some(copy.try_clone().unwrap())).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::EOPNOTSUPP)));
    drop(copy);
    let gone = live.wait_for(|live| !live.contains(&name));
    tokio::time::timeout(PATIENCE, gone).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_name_another_socket_holds_is_passed_over() {
    let lsockemud = lsockemud().await;
    let squatter = unix(SocketType::SEQPACKET);
    let address = SocketAddrUnix::new_abstract_name(b"rax25/ax25/seqpacket/1").unwrap();
    rustix::net::bind(&squatter, &address).unwrap();
    let (_socket, name) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    assert_eq!(name, "rax25/ax25/seqpacket/2");
}

#[tokio::test]
async fn lsockemud_takes_the_place_of_a_socket_file_nothing_accepts_on() {
    let (directory, path) = service_path();
    let left = unix(SocketType::SEQPACKET);
    rustix::net::bind(&left, &SocketAddrUnix::new(&path).unwrap()).unwrap();
    drop(left);
    let lsockemud = Lsockemud::start(directory, path, attached().await).await;
    let (_socket, name) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    assert_eq!(name, "rax25/ax25/seqpacket/1");
}

#[tokio::test]
async fn lsockemud_leaves_a_socket_another_accepts_on_alone() {
    let lsockemud = lsockemud().await;
    let again = start(&lsockemud.path, watch::channel(None).1).err().unwrap();
    assert_eq!(again.kind(), io::ErrorKind::AddrInUse);
    assert_eq!(
        again.to_string(),
        format!("{} accepts connections already", lsockemud.path.display())
    );
    let (_socket, name) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    assert_eq!(name, "rax25/ax25/seqpacket/1");
}

#[tokio::test]
async fn lsockemud_leaves_a_file_that_is_not_a_socket_alone() {
    let (_directory, path) = service_path();
    std::fs::write(&path, "kept").unwrap();
    assert!(start(&path, watch::channel(None).1).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept");
}
