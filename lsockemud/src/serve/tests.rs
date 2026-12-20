// SPDX-License-Identifier: ISC

use std::collections::HashSet;
use std::io::Read;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rax25_wire::{Call, Family, Kind, Name, Reply, Request};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, sockopt};
use tempfile::TempDir;
use urf::packet::double::{Double, serve_at};
use urf::types::port;
use urf::wire::link::{Offers, Port};

use super::*;
use crate::config::Config;
use crate::pair::Message;
use crate::testing::{name_of, patient, pipe, receive, send};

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

const SIOCGIFNAME: u64 = 0x8910;
const SIOCGIFFLAGS: u64 = 0x8913;
const SIOCGIFMTU: u64 = 0x8921;
const SIOCGIFHWADDR: u64 = 0x8927;
const SIOCGIFINDEX: u64 = 0x8933;

const CONFIG: &str = r#"daemon { address unix "/run/packetd/sessions.sock"; }
interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
interface "rose0" { rose { address "3100123456"; }; }
interface "ax1" { ax25 { port "hf"; id "KZ2X-2"; }; }
"#;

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

fn interfaces() -> Arc<Interfaces> {
    Arc::new(Interfaces::new(Config::parse(CONFIG).unwrap().interfaces))
}

async fn attached() -> watch::Receiver<Option<packet::Handle>> {
    attached_to(Double::default()).await
}

async fn attached_to(double: Double) -> watch::Receiver<Option<packet::Handle>> {
    let packetd = attach(&serve_at(double).await);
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
        let connection = connected(&path);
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
        let table = start(&path, interfaces(), packetd).unwrap();
        Self { _directory: directory, path, table }
    }

    async fn ask(&self, request: Request<'_>, attached: Option<OwnedFd>) -> Message {
        exchange(&self.path, request.write(), attached).await
    }

    async fn interface(&self, request: u64, argument: &[u8]) -> Message {
        self.ask(Request::Interface { request, argument }, None).await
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

fn answered(answer: &Message) -> Vec<u8> {
    match Reply::read(&answer.data) {
        Ok(Reply::Done { result: 0, data }) => data.to_vec(),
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
        (AF_NETROM, SOCK_SEQPACKET, 0, "netrom/seqpacket"),
        (AF_ROSE, SOCK_SEQPACKET, 0, "rose/seqpacket"),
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
async fn a_request_about_one_of_our_sockets_is_eopnotsupp_for_now() {
    let lsockemud = lsockemud().await;
    let (socket, _) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    let answer = lsockemud.ask(Request::Call(Call::GetSockName), Some(socket)).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::EOPNOTSUPP)));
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
    let answer = lsockemud.ask(Request::Call(Call::Bind { address: &[] }), Some(impostor)).await;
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
    for path in [&b"/proc/net/nr_nodes"[..], b"/proc/net/dev2", b"/etc/passwd", b""] {
        let answer = lsockemud.ask(Request::Open { path }, None).await;
        assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENOENT)), "{path:?}");
        assert!(answer.attached.is_none());
    }
}

#[tokio::test]
async fn proc_net_dev_is_the_kernels_with_a_line_for_each_interface_after_it() {
    let lsockemud = lsockemud().await;
    let answer = lsockemud.ask(Request::Open { path: b"/proc/net/dev" }, None).await;
    assert_eq!(Reply::read(&answer.data), Ok(Reply::Done { result: 0, data: &[] }));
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
    let request = Request::Interface { request: 0x8927, argument: &[0; 40] };
    let answer = lsockemud.ask(request, None).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENODEV)));
}

#[tokio::test]
async fn siocgifhwaddr_gives_each_interfaces_type_and_address() {
    let lsockemud = lsockemud().await;
    let ax0 = lsockemud.interface(SIOCGIFHWADDR, &ifreq(b"ax0", &[])).await;
    let ax0_address = [0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x62];
    assert_eq!(answered(&ax0), ifreq(b"ax0", &ax0_address));
    let nr0 = lsockemud.interface(SIOCGIFHWADDR, &ifreq(b"nr0", &[])).await;
    let nr0_address = [0x00, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x64];
    assert_eq!(answered(&nr0), ifreq(b"nr0", &nr0_address));
    let rose0 = lsockemud.interface(SIOCGIFHWADDR, &ifreq(b"rose0", &[])).await;
    let rose0_address = [0x0e, 0x01, 0x31, 0x00, 0x12, 0x34, 0x56];
    assert_eq!(answered(&rose0), ifreq(b"rose0", &rose0_address));
}

#[tokio::test]
async fn siocgifflags_gives_up_and_running_for_an_interface_on_a_port_packetd_lists() {
    let lsockemud = lsockemud().await;
    let up = [0x41, 0x00];
    for name in [&b"ax0"[..], b"nr0", b"rose0"] {
        let answer = lsockemud.interface(SIOCGIFFLAGS, &ifreq(name, &[])).await;
        assert_eq!(answered(&answer), ifreq(name, &up), "{name:?}");
    }
    let ax1 = lsockemud.interface(SIOCGIFFLAGS, &ifreq(b"ax1", &[])).await;
    assert_eq!(answered(&ax1), ifreq(b"ax1", &[0x00, 0x00]));
}

#[tokio::test]
async fn siocgifflags_gives_nothing_for_an_ax25_interface_whose_port_packetd_does_not_list() {
    let (double, recorder) = Double::recording();
    let hf = Port {
        name: port::Name::parse("hf").unwrap(),
        offers: Offers::Wire,
        bit_rate: 1200,
        largest_frame: 330,
        arngll_protocol: None,
    };
    recorder.ports_as(vec![hf]);
    let (directory, path) = service_path();
    let lsockemud = Lsockemud::start(directory, path, attached_to(double).await).await;
    let ax0 = lsockemud.interface(SIOCGIFFLAGS, &ifreq(b"ax0", &[])).await;
    assert_eq!(answered(&ax0), ifreq(b"ax0", &[0x00, 0x00]));
    let ax1 = lsockemud.interface(SIOCGIFFLAGS, &ifreq(b"ax1", &[])).await;
    assert_eq!(answered(&ax1), ifreq(b"ax1", &[0x41, 0x00]));
}

#[tokio::test]
async fn with_packetd_out_of_reach_siocgifflags_gives_nothing() {
    let lsockemud = without_packetd().await;
    for name in [&b"ax0"[..], b"nr0", b"rose0", b"ax1"] {
        let answer = lsockemud.interface(SIOCGIFFLAGS, &ifreq(name, &[])).await;
        assert_eq!(answered(&answer), ifreq(name, &[0x00, 0x00]), "{name:?}");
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
    let cases = [(&b"ax0"[..], [0x00, 0x01]), (b"nr0", [0xec, 0x00]), (b"rose0", [0xfb, 0x00])];
    for (name, mtu) in cases {
        let answer = lsockemud.interface(SIOCGIFMTU, &ifreq(name, &[])).await;
        assert_eq!(answered(&answer), ifreq(name, &mtu), "{name:?}");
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
    let answer =
        lsockemud.ask(Request::Call(Call::GetSockName), Some(copy.try_clone().unwrap())).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::EOPNOTSUPP)));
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
    let lsockemud = Lsockemud::start(directory, path, attached().await).await;
    let (socket, name) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    assert_eq!(name, named(&socket, "ax25/seqpacket"));
}

#[tokio::test]
async fn lsockemud_leaves_a_socket_another_accepts_on_alone() {
    let lsockemud = lsockemud().await;
    let again = start(&lsockemud.path, interfaces(), watch::channel(None).1).err().unwrap();
    assert_eq!(again.kind(), io::ErrorKind::AddrInUse);
    assert_eq!(
        again.to_string(),
        format!("{} accepts connections already", lsockemud.path.display())
    );
    let (socket, name) = lsockemud.made(AF_AX25, SOCK_SEQPACKET, 0).await;
    assert_eq!(name, named(&socket, "ax25/seqpacket"));
}

#[tokio::test]
async fn lsockemud_leaves_a_file_that_is_not_a_socket_alone() {
    let (_directory, path) = service_path();
    std::fs::write(&path, "kept").unwrap();
    assert!(start(&path, interfaces(), watch::channel(None).1).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept");
}

#[tokio::test]
async fn a_request_sent_before_lsockemud_accepts_the_connection_is_a_message() {
    let (_directory, path) = service_path();
    let listener = listen(&path).unwrap();
    let connection = connected(&path);
    send(&connection, &Request::Call(Call::GetSockName).write(), None);
    let end = accepted(&listener);
    let Received::Message(message) = end.receive().await.unwrap() else {
        panic!("a request was read as the connection closing");
    };
    assert_eq!(message.data, &[1, 6][..]);
}

#[tokio::test]
async fn a_connection_closed_before_lsockemud_accepts_it_and_without_a_request_is_closed() {
    let (_directory, path) = service_path();
    let listener = listen(&path).unwrap();
    drop(connected(&path));
    let end = accepted(&listener);
    assert!(matches!(end.receive().await.unwrap(), Received::Closed));
}
