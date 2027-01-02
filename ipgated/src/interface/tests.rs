// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::num::NonZeroU16;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use packet_api::v1;
use tokio::sync::watch;
use urf::arp::{Operation, Packet};
use urf::ax25;
use urf::ax25::wire::{ClientPid, Listed, Pids};
use urf::packet::calls::{Ax25, Bind};
use urf::packet::double::{Double, Recorder, serve_at, serve_on};
use urf::port;
use urf::station;
use urf::station::testing::id;
use urf::station::wire::Identity;

use super::*;
use crate::config::{self, Mode};
use crate::device::{Kernel, Memory};
use crate::fib::{self, Address, Change};

const HERE: Ipv4Addr = Ipv4Addr::new(44, 0, 0, 1);
const W1AW_AT: Ipv4Addr = Ipv4Addr::new(44, 0, 0, 2);

#[derive(Clone)]
struct Stepped(Arc<watch::Sender<Instant>>);

impl Stepped {
    fn new() -> Self {
        Self(Arc::new(watch::Sender::new(Instant::now())))
    }

    fn step(&self, by: Duration) {
        self.0.send_modify(|now| *now += by);
    }
}

impl Clock for Stepped {
    fn now(&self) -> Instant {
        *self.0.borrow()
    }

    async fn sleep_until(&self, deadline: Instant) {
        let mut now = self.0.subscribe();
        let _ = now.wait_for(|now| *now >= deadline).await;
    }
}

struct OnLink(Ipv4Addr);

impl fib::Kernel for OnLink {
    async fn next_hop(&self, destination: std::net::IpAddr) -> io::Result<std::net::IpAddr> {
        Ok(destination)
    }

    async fn addresses(&self) -> io::Result<Vec<Address>> {
        Ok(vec![Address { address: self.0.into(), prefix: 24 }])
    }

    async fn own_link_local(&self, _address: Ipv6Addr) -> io::Result<()> {
        Ok(())
    }

    async fn pace_neighbors(&self, _family: fib::Family) -> io::Result<()> {
        Ok(())
    }
}

struct Owning(Arc<Mutex<Vec<Ipv6Addr>>>, Vec<Address>);

impl fib::Kernel for Owning {
    async fn next_hop(&self, destination: std::net::IpAddr) -> io::Result<std::net::IpAddr> {
        Ok(destination)
    }

    async fn addresses(&self) -> io::Result<Vec<Address>> {
        Ok(self.1.clone())
    }

    async fn own_link_local(&self, address: Ipv6Addr) -> io::Result<()> {
        self.0.lock().unwrap().push(address);
        Ok(())
    }

    async fn pace_neighbors(&self, _family: fib::Family) -> io::Result<()> {
        Ok(())
    }
}

type Paced = Arc<Mutex<Vec<(fib::Family, Option<u16>)>>>;

struct Pacing(Paced, Arc<Kernel>);

impl fib::Kernel for Pacing {
    async fn next_hop(&self, destination: std::net::IpAddr) -> io::Result<std::net::IpAddr> {
        Ok(destination)
    }

    async fn addresses(&self) -> io::Result<Vec<Address>> {
        Ok(vec![Address { address: HERE.into(), prefix: 24 }])
    }

    async fn own_link_local(&self, _address: Ipv6Addr) -> io::Result<()> {
        Ok(())
    }

    async fn pace_neighbors(&self, family: fib::Family) -> io::Result<()> {
        self.0.lock().unwrap().push((family, self.1.mtu()));
        Ok(())
    }
}

struct Unchanging;

impl fib::Changes for Unchanging {
    async fn next(&mut self) -> Option<Change> {
        std::future::pending().await
    }
}

fn vhf() -> port::Name {
    "vhf".parse().unwrap()
}

fn interface(call: &str, name: &str, port: port::Name) -> config::Interface {
    config::Interface {
        name: Name::parse(name).unwrap(),
        tap: false,
        link: config::Link::Ax25(config::Ax25 {
            port,
            id: id(call),
            mode: Mode::Datagram,
            neighbors: BTreeMap::new(),
            arp: BTreeMap::new(),
        }),
    }
}

fn with_arp(mut interface: config::Interface, at: Ipv4Addr, call: &str) -> config::Interface {
    let config::Link::Ax25(ax25) = &mut interface.link else { panic!("AX.25") };
    ax25.arp.insert(at, id(call));
    interface
}

struct Running {
    handle: Handle,
    kernel: Kernel,
    clock: Stepped,
}

fn start_at(address: &urf::dial::Address, interface: config::Interface) -> Running {
    start_as(address, interface, HERE)
}

fn start_as(address: &urf::dial::Address, interface: config::Interface, at: Ipv4Addr) -> Running {
    let (device, kernel) = Memory::new();
    let clock = Stepped::new();
    let parts = Parts { device, kernel: OnLink(at), changes: Unchanging, clock: clock.clone() };
    let handle = start(interface, urf::dial::dial_lazy(address), parts);
    Running { handle, kernel, clock }
}

fn identity() -> Identity {
    let netrom =
        urf::netrom::wire::Node { id: id("N7LEM"), alias: None, addresses: BTreeSet::new() };
    let rose = urf::rose::wire::Node {
        ax25: id("N7LEM"),
        address: x121("2403110100"),
        coverage: Vec::new(),
        far_ends: Default::default(),
    };
    Identity { netrom: Some(netrom), rose: Some(rose), ..Identity::default() }
}

async fn attached(interface: config::Interface) -> (Running, Recorder) {
    let (double, recorder) = Double::recording();
    recorder.identity_as(identity());
    let running = start_at(&serve_at(double).await, interface);
    until(|| (running.kernel.carrier() == Some(true)).then_some(())).await;
    (running, recorder)
}

async fn until<T>(what: impl Fn() -> Option<T>) -> T {
    let polled = async {
        loop {
            if let Some(found) = what() {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), polled).await.expect("in time")
}

async fn sent(recorder: &Recorder, count: usize) -> Vec<v1::SendPktRequest> {
    until(|| Some(recorder.sent()).filter(|sent| sent.len() >= count)).await
}

async fn written(kernel: &Kernel) -> Vec<Bytes> {
    until(|| Some(kernel.received()).filter(|received| !received.is_empty())).await
}

fn packet(to: Ipv4Addr) -> Bytes {
    let mut bytes = vec![0x45, 0, 0, 0x1D, 0, 1, 0, 0, 0x40, 0x11, 0, 0, 44, 0, 0, 1];
    bytes.extend_from_slice(&to.octets());
    bytes.extend_from_slice(&[0x30, 0x39, 0x00, 0x35, 0x00, 0x09, 0x00, 0x00, b'x']);
    Bytes::from(bytes)
}

fn ui(to: &str, pid: ClientPid, info: Bytes) -> v1::SendPktRequest {
    let send = ax25::wire::Send {
        port: vhf(),
        source: id("KZ2X-7"),
        destination: id(to),
        via: ax25::wire::Path::new(vec![]).unwrap(),
        pid,
        info,
        mode: None,
    };
    v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Ax25(send.into())) }
}

fn heard(from: &str, to: &str, pid: u8, info: Bytes) -> ax25::wire::Received {
    ax25::wire::Received {
        port: vhf(),
        at: jiff::Timestamp::UNIX_EPOCH,
        source: id(from),
        destination: id(to),
        via: vec![],
        pid,
        command: true,
        poll: false,
        info,
        reception: None,
    }
}

fn arp(packet: &Packet) -> Bytes {
    Bytes::from(urf::arp::encode(packet))
}

fn request_for(target: Ipv4Addr) -> Packet {
    Packet {
        operation: Operation::Request,
        sender_hardware: id("KZ2X-7"),
        sender: HERE,
        target_hardware: None,
        target,
    }
}

#[tokio::test]
async fn a_packet_written_to_the_device_goes_as_the_ui_frame_the_example_names() {
    let (running, recorder) =
        attached(with_arp(interface("KZ2X-7", "ax0", vhf()), W1AW_AT, "W1AW-5")).await;
    running.kernel.sends(packet(W1AW_AT));
    assert_eq!(sent(&recorder, 1).await, vec![ui("W1AW-5", ClientPid::IP, packet(W1AW_AT))]);
}

#[tokio::test]
async fn an_unresolved_next_hop_asks_and_the_reply_sends_the_packet() {
    let (running, recorder) = attached(interface("KZ2X-7", "ax0", vhf())).await;
    running.kernel.sends(packet(W1AW_AT));
    assert_eq!(
        sent(&recorder, 1).await,
        vec![ui("QST", ClientPid::ARP, arp(&request_for(W1AW_AT)))]
    );
    let reply = Packet {
        operation: Operation::Reply,
        sender_hardware: id("W1AW-5"),
        sender: W1AW_AT,
        target_hardware: Some(id("KZ2X-7")),
        target: HERE,
    };
    recorder.hears(0, heard("W1AW-5", "KZ2X-7", 0xCD, arp(&reply)));
    assert_eq!(sent(&recorder, 2).await[1], ui("W1AW-5", ClientPid::IP, packet(W1AW_AT)));
}

#[tokio::test]
async fn an_unanswered_next_hop_is_written_host_unreachable_and_counted() {
    let (running, recorder) = attached(interface("KZ2X-7", "ax0", vhf())).await;
    running.kernel.sends(packet(W1AW_AT));
    sent(&recorder, 1).await;
    running.clock.step(Duration::from_secs(5));
    sent(&recorder, 2).await;
    running.clock.step(Duration::from_secs(5));
    sent(&recorder, 3).await;
    running.clock.step(Duration::from_secs(5));
    let unreachable = crate::ip::host_unreachable(W1AW_AT, &packet(W1AW_AT)).unwrap();
    assert_eq!(written(&running.kernel).await, vec![Bytes::from(unreachable)]);
    assert_eq!(running.handle.counts().await, Some(Counts { unreachable: 1, ..Counts::default() }));
}

#[tokio::test]
async fn a_waiting_packet_that_a_later_one_replaces_is_counted() {
    let (running, _recorder) = attached(interface("KZ2X-7", "ax0", vhf())).await;
    running.kernel.sends(packet(W1AW_AT));
    running.kernel.sends(packet(W1AW_AT));
    counted(&running.handle, Counts { unsent: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_packet_that_waits_when_packetd_goes_is_counted() {
    let (running, recorder) = attached(interface("KZ2X-7", "ax0", vhf())).await;
    running.kernel.sends(packet(W1AW_AT));
    sent(&recorder, 1).await;
    recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
    recorder.end_registration();
    counted(&running.handle, Counts { unsent: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_packet_that_waits_on_a_call_and_is_replaced_is_counted() {
    let (running, recorder) = attached(in_vc_mode(interface("KZ2X-7", "ax0", vhf()))).await;
    recorder.circuits_as(Some(established()));
    recorder.hold_calls();
    running.kernel.sends(packet(W1AW_AT));
    running.kernel.sends(packet(W1AW_AT));
    counted(&running.handle, Counts { unsent: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_ui_frame_on_the_channel_comes_out_of_the_device() {
    let (running, recorder) = attached(interface("KZ2X-7", "ax0", vhf())).await;
    recorder.hears(1, heard("W1AW-5", "QST", 0xCC, packet(HERE)));
    assert_eq!(written(&running.kernel).await, vec![packet(HERE)]);
}

#[tokio::test]
async fn a_packet_heard_that_the_device_does_not_take_is_counted() {
    let (running, recorder) = attached(interface("KZ2X-7", "ax0", vhf())).await;
    running.kernel.refuses_writes();
    recorder.hears(0, heard("W1AW-5", "KZ2X-7", 0xCC, packet(HERE)));
    counted(&running.handle, Counts { unwritten: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn what_cannot_be_carried_is_counted() {
    let (running, recorder) = attached(interface("KZ2X-7", "ax0", vhf())).await;
    running.kernel.sends(Bytes::from_static(&[0x60, 0, 0, 0]));
    recorder.hears(0, heard("W1AW-5", "KZ2X-7", 0xCD, Bytes::from_static(b"not arp")));
    let expected = Counts { not_ipv4: 1, unreadable: 1, ..Counts::default() };
    let handle = &running.handle;
    let counted = async {
        while handle.counts().await != Some(expected) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), counted).await.expect("counted in time");
}

#[tokio::test]
async fn each_packet_that_packetd_says_it_dropped_is_counted() {
    let (running, recorder) = attached(interface("KZ2X-7", "ax0", vhf())).await;
    let dropped = || v1::Dropped { count: 3 };
    recorder.tells(0, v1::ax25::listen_event::Event::Dropped(dropped()));
    counted(&running.handle, Counts { lost: 3, ..Counts::default() }).await;
    let (running, recorder) = on_arngll(4, 200).await;
    recorder.arngll_tells(0, v1::arngll::listen_event::Event::Dropped(dropped()));
    counted(&running.handle, Counts { lost: 3, ..Counts::default() }).await;
}

#[tokio::test]
async fn the_mtu_is_the_ports_paclen_and_follows_it() {
    let (running, recorder) = attached(interface("KZ2X-7", "ax0", vhf())).await;
    assert_eq!(running.kernel.mtu(), Some(256));
    vhf_becomes(&recorder, 160);
    until(|| (running.kernel.mtu() == Some(160)).then_some(())).await;
}

fn vhf_with_paclen(paclen: u16) -> urf::packet::link::Port {
    urf::packet::link::Port {
        name: vhf(),
        offers: urf::packet::link::Offers::Wire,
        bit_rate: 1200,
        largest_frame: 256,
        largest_arngll_packet: NonZeroU16::new(256).unwrap(),
        paclen: NonZeroU16::new(paclen).unwrap(),
        arngll_protocol: None,
        loss: None,
        occupancy: None,
        effective_packet_size: None,
    }
}

fn vhf_becomes(recorder: &Recorder, paclen: u16) {
    let changed = v1::ax25::listen_event::Event::PortChanged(vhf_with_paclen(paclen).into());
    recorder.tells(0, changed);
}

fn with_neighbor(
    mut interface: config::Interface,
    neighbor: &str,
    via: &[&str],
) -> config::Interface {
    let config::Link::Ax25(ax25) = &mut interface.link else { panic!("AX.25") };
    let via = config::Path::new(via.iter().map(|call| id(call)).collect()).unwrap();
    ax25.neighbors.insert(id(neighbor), config::Neighbor { mode: None, via });
    interface
}

async fn started_on_vhf(paclen: u16, interface: config::Interface) -> (Running, Recorder) {
    let (double, recorder) = Double::recording();
    recorder.ports_as(vec![vhf_with_paclen(paclen)]);
    let running = start_at(&serve_at(double).await, interface);
    (running, recorder)
}

#[tokio::test]
async fn the_mtu_leaves_room_for_the_digipeaters_of_the_longest_path() {
    let ax0 = with_neighbor(interface("KZ2X-7", "ax0", vhf()), "K1ABC-4", &["RELAY-1"]);
    let ax0 = with_neighbor(ax0, "N7LEM-1", &["RELAY-1", "RELAY-2"]);
    let ax0 = with_neighbor(ax0, "W1AW-5", &[]);
    let (running, recorder) = started_on_vhf(239, ax0).await;
    until(|| (running.kernel.carrier() == Some(true)).then_some(())).await;
    assert_eq!(running.kernel.mtu(), Some(225));
    vhf_becomes(&recorder, 178);
    until(|| (running.kernel.mtu() == Some(164)).then_some(())).await;
}

#[tokio::test]
async fn an_interface_whose_path_leaves_too_little_has_no_carrier_until_the_port_carries_more() {
    let six = ["RELAY-1", "RELAY-2", "RELAY-3", "RELAY-4", "RELAY-5", "RELAY-6"];
    let ax0 = with_neighbor(interface("KZ2X-7", "ax0", vhf()), "N7LEM-1", &six);
    let (running, recorder) = started_on_vhf(109, ax0).await;
    until(|| (running.kernel.carriers() == [false, false]).then_some(())).await;
    assert_eq!(running.kernel.mtu(), None);
    vhf_becomes(&recorder, 110);
    until(|| (running.kernel.carriers() == [false, false, true]).then_some(())).await;
    assert_eq!(running.kernel.mtu(), Some(68));
    vhf_becomes(&recorder, 109);
    until(|| (running.kernel.carriers() == [false, false, true, false]).then_some(())).await;
}

#[tokio::test]
async fn an_ax25_interface_has_no_carrier_while_the_ports_paclen_is_less_than_ipv4_needs() {
    let (running, recorder) = started_on_vhf(67, interface("KZ2X-7", "ax0", vhf())).await;
    until(|| (running.kernel.carriers() == [false, false]).then_some(())).await;
    assert_eq!(running.kernel.mtu(), None);
    vhf_becomes(&recorder, 68);
    until(|| (running.kernel.carriers() == [false, false, true]).then_some(())).await;
    assert_eq!(running.kernel.mtu(), Some(68));
    vhf_becomes(&recorder, 67);
    until(|| (running.kernel.carriers() == [false, false, true, false]).then_some(())).await;
    running.kernel.sends(packet(W1AW_AT));
    counted(&running.handle, Counts { detached: 1, ..Counts::default() }).await;
}

fn reserved() -> tokio::net::TcpSocket {
    let reserved = tokio::net::TcpSocket::new_v4().unwrap();
    reserved.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    reserved
}

#[tokio::test]
async fn the_carrier_is_off_until_the_endpoints_are_held_and_off_again_when_packetd_goes() {
    let reserved = reserved();
    let at = reserved.local_addr().unwrap();
    let running = start_at(&at.into(), interface("KZ2X-7", "ax0", vhf()));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(running.kernel.carriers(), [false]);
    let (double, recorder) = Double::recording();
    serve_on(double, reserved.listen(16).unwrap());
    until(|| (running.kernel.carriers() == [false, true]).then_some(())).await;
    recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
    recorder.end_registration();
    until(|| (running.kernel.carriers() == [false, true, false]).then_some(())).await;
    recorder.refuse_binds_at(vec![]);
    until(|| (running.kernel.carriers() == [false, true, false, true]).then_some(())).await;
}

#[tokio::test]
async fn a_packet_from_the_device_while_detached_is_counted() {
    let reserved = reserved();
    let at = reserved.local_addr().unwrap();
    let running = start_at(&at.into(), interface("KZ2X-7", "ax0", vhf()));
    running.kernel.sends(packet(W1AW_AT));
    let expected = Some(Counts { detached: 1, ..Counts::default() });
    let handle = &running.handle;
    let counted = async {
        while handle.counts().await != expected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), counted).await.expect("counted in time");
}

fn bind_at(call: &str, port: port::Name) -> v1::BindRequest {
    let pids = Pids::new([ClientPid::IP, ClientPid::ARP]).unwrap();
    let listed = Listed { pids, peers: Vec::<station::Id>::new() };
    let role = ax25::wire::Role::Station { station: id(call).into(), lists: Some(listed) };
    let name = ax25::wire::Name { role, ports: vec![port] };
    let bind = Bind::<Ax25> { name, backlog: None, answer_time: None };
    v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Ax25(bind.into())) }
}

#[tokio::test]
async fn a_refused_bind_is_retried_and_other_interfaces_run() {
    let (double, recorder) = Double::recording();
    recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
    let at = serve_at(double).await;
    let refused = start_at(&at, interface("KZ2X-7", "ax0", vhf()));
    let other = start_at(&at, interface("KZ2X-8", "ax1", port::Name::local()));
    until(|| (other.kernel.carrier() == Some(true)).then_some(())).await;
    let asked = bind_at("KZ2X-7", vhf());
    until(|| (recorder.binds().iter().filter(|bind| **bind == asked).count() >= 2).then_some(()))
        .await;
    assert_eq!(refused.kernel.carriers(), [false]);
    recorder.refuse_binds_at(vec![]);
    until(|| (refused.kernel.carrier() == Some(true)).then_some(())).await;
}

#[test]
#[ignore = "runs packetd and the ether from PACKETD_BIN; tools/interop.sh runs it"]
fn a_packet_crosses_the_ether_from_one_interface_to_the_other() {
    use testkit::packetd::{Bins, Ether, Packetd, Station};

    let dir = testkit::log_dir();
    let bins = Bins::from_env();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let station = |call: &str| Station::new(call, &ether.at).port("vhf", "2m");
    let a = Packetd::start(&bins, &dir, "a", &station("KZ2X"));
    let b = Packetd::start(&bins, &dir, "b", &station("W1AW"));
    let client_socket =
        |packetd: &Packetd| packetd.client.url().parse::<urf::dial::Address>().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let here = start_as(&client_socket(&a), interface("KZ2X-7", "ax0", vhf()), HERE);
        let there = start_as(&client_socket(&b), interface("W1AW-5", "ax1", vhf()), W1AW_AT);
        for running in [&here, &there] {
            until(|| (running.kernel.carrier() == Some(true)).then_some(())).await;
        }
        here.kernel.sends(packet(W1AW_AT));
        assert_eq!(written(&there.kernel).await, vec![packet(W1AW_AT)]);
        here.kernel.sends(packet(W1AW_AT));
        assert_eq!(written(&there.kernel).await, vec![packet(W1AW_AT)]);
    });
}

fn in_vc_mode(mut interface: config::Interface) -> config::Interface {
    let config::Link::Ax25(ax25) = &mut interface.link else { panic!("AX.25") };
    let via = config::Path::new(vec![]).unwrap();
    ax25.neighbors.insert(id("W1AW-5"), config::Neighbor { mode: Some(Mode::Vc), via });
    ax25.arp.insert(W1AW_AT, id("W1AW-5"));
    interface
}

fn established() -> ax25::wire::Established {
    ax25::wire::Established {
        remote: id("W1AW-5"),
        local: id("KZ2X-7"),
        via: ax25::wire::Path::new(vec![]).unwrap(),
        effective: ax25::wire::Effective {
            version: Some(ax25::wire::Version::V2_0),
            modulus: None,
            window: 4,
            n1: 256,
            paclen: 256,
            pid: 0xCC,
            compression: false,
        },
        largest_packet: 32_639,
        link: urf::packet::link::Link {
            port: vhf(),
            medium: urf::packet::link::Medium::Wire,
            bit_rate: 1200,
            largest_frame: 256,
        },
    }
}

async fn on_a_circuit(recorder: &Recorder, running: &Running) {
    running.kernel.sends(packet(W1AW_AT));
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    until(|| (recorder.written(0) == [packet(W1AW_AT)]).then_some(())).await;
}

#[tokio::test]
async fn a_packet_for_a_vc_neighbor_connects_and_goes_on_the_circuit() {
    let (running, recorder) = attached(in_vc_mode(interface("KZ2X-7", "ax0", vhf()))).await;
    recorder.circuits_as(Some(established()));
    on_a_circuit(&recorder, &running).await;
    running.kernel.sends(packet(W1AW_AT));
    until(|| (recorder.written(0).len() == 2).then_some(())).await;
    assert_eq!(recorder.connects().len(), 1);
    assert_eq!(recorder.sent(), vec![]);
}

#[tokio::test]
async fn a_failed_call_writes_host_unreachable_and_counts() {
    let (running, recorder) = attached(in_vc_mode(interface("KZ2X-7", "ax0", vhf()))).await;
    recorder.circuits_as(None);
    running.kernel.sends(packet(W1AW_AT));
    let unreachable = crate::ip::host_unreachable(W1AW_AT, &packet(W1AW_AT)).unwrap();
    assert_eq!(written(&running.kernel).await, vec![Bytes::from(unreachable)]);
    assert_eq!(running.handle.counts().await, Some(Counts { unreachable: 1, ..Counts::default() }));
}

#[tokio::test]
async fn an_idle_circuit_is_disconnected_after_five_minutes() {
    let (running, recorder) = attached(in_vc_mode(interface("KZ2X-7", "ax0", vhf()))).await;
    recorder.circuits_as(Some(established()));
    on_a_circuit(&recorder, &running).await;
    running.clock.step(Duration::from_secs(299));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(recorder.disconnects(0), 0);
    running.clock.step(Duration::from_secs(1));
    until(|| (recorder.disconnects(0) == 1).then_some(())).await;
}

#[tokio::test]
async fn a_ring_under_0xcc_delivers_to_the_device() {
    let (running, recorder) = attached(interface("KZ2X-7", "ax0", vhf())).await;
    recorder.circuits_as(Some(established()));
    let caller = ax25::wire::Caller {
        remote: id("W1AW-5"),
        local: id("KZ2X-7"),
        via: ax25::wire::Path::new(vec![]).unwrap(),
        link: established().link,
        version: Some(ax25::wire::Version::V2_0),
        rides_link: true,
        pid: ClientPid::IP,
        behind: ax25::wire::Path::DIRECT,
    };
    recorder.rings(0, caller);
    until(|| (recorder.answers().len() == 1).then_some(())).await;
    recorder.send_on(0, packet(HERE));
    assert_eq!(written(&running.kernel).await, vec![packet(HERE)]);
}

#[tokio::test]
async fn losing_the_endpoints_drops_every_circuit_so_the_next_packet_calls_again() {
    let (running, recorder) = attached(in_vc_mode(interface("KZ2X-7", "ax0", vhf()))).await;
    recorder.circuits_as(Some(established()));
    on_a_circuit(&recorder, &running).await;
    recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
    recorder.end_registration();
    until(|| (running.kernel.carriers() == [false, true, false]).then_some(())).await;
    recorder.refuse_binds_at(vec![]);
    until(|| (running.kernel.carriers() == [false, true, false, true]).then_some(())).await;
    running.kernel.sends(packet(W1AW_AT));
    until(|| (recorder.connects().len() == 2).then_some(())).await;
}

const HOST: Ipv4Addr = Ipv4Addr::new(44, 0, 1, 9);

fn nr0() -> config::Interface {
    config::Interface {
        name: Name::parse("nr0").unwrap(),
        tap: false,
        link: config::Link::Netrom(config::Netrom {
            id: id("N7LEM"),
            hosts: BTreeMap::from([(HOST, id("K1ABC-4"))]),
        }),
    }
}

fn datagram_to(to: &str, info: Bytes) -> v1::SendPktRequest {
    let send = urf::netrom::wire::Send {
        source: id("N7LEM"),
        destination: id(to),
        family: urf::netrom::wire::ClientFamily::IP,
        info,
    };
    v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Netrom(send.into())) }
}

async fn counted(handle: &Handle, expected: Counts) {
    let counted = async {
        while handle.counts().await != Some(expected) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), counted).await.expect("counted in time");
}

#[tokio::test]
async fn a_packet_for_a_netrom_host_goes_as_a_datagram() {
    let (running, recorder) = attached(nr0()).await;
    running.kernel.sends(packet(HOST));
    assert_eq!(sent(&recorder, 1).await, vec![datagram_to("K1ABC-4", packet(HOST))]);
}

#[tokio::test]
async fn a_packet_for_a_next_hop_with_no_host_is_unreachable_at_once() {
    let (running, _recorder) = attached(nr0()).await;
    let other = Ipv4Addr::new(44, 0, 1, 8);
    running.kernel.sends(packet(other));
    let unreachable = crate::ip::host_unreachable(other, &packet(other)).unwrap();
    assert_eq!(written(&running.kernel).await, vec![Bytes::from(unreachable)]);
    counted(&running.handle, Counts { unreachable: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn an_unreachable_packet_that_ip_allows_no_error_for_is_counted() {
    let (running, _recorder) = attached(nr0()).await;
    let mut icmp_error = packet(Ipv4Addr::new(44, 0, 1, 8)).to_vec();
    icmp_error[9] = 1;
    icmp_error[20] = 3;
    running.kernel.sends(Bytes::from(icmp_error));
    counted(&running.handle, Counts { unreachable: 1, ..Counts::default() }).await;
    assert_eq!(running.kernel.received(), Vec::<Bytes>::new());
}

fn unfragmented(to: Ipv4Addr) -> Bytes {
    let mut whole = packet(to).to_vec();
    whole[6] = 0x40;
    Bytes::from(whole)
}

fn cut_for_28(to: Ipv4Addr, checksums: [[u8; 2]; 2]) -> [Bytes; 2] {
    let header = |length, [flags, offset]: [u8; 2], [high, low]: [u8; 2]| {
        let fixed = [0x45, 0, 0, length, 0, 1, flags, offset, 0x40, 0x11, high, low, 44, 0, 0, 1];
        [&fixed[..], &to.octets()].concat()
    };
    let [first, second] = checksums;
    let data = [0x30, 0x39, 0x00, 0x35, 0x00, 0x09, 0x00, 0x00];
    [
        Bytes::from([&header(0x1C, [0x20, 0], first)[..], &data].concat()),
        Bytes::from([&header(0x15, [0, 1], second)[..], b"x"].concat()),
    ]
}

const TO_HOST: [[u8; 2]; 2] = [[0x01, 0xC7], [0x21, 0xCD]];
const TO_W1AW: [[u8; 2]; 2] = [[0x02, 0xCE], [0x22, 0xD4]];
const TO_ROSE_HOST: [[u8; 2]; 2] = [[0x00, 0xBC], [0x20, 0xC2]];
const TO_BROADCAST: [[u8; 2]; 2] = [[0x01, 0xD1], [0x21, 0xD7]];
const TO_MULTICAST: [[u8; 2]; 2] = [[0x3D, 0xCB], [0x5D, 0xD1]];

fn needs_28(to: Ipv4Addr) -> Bytes {
    Bytes::from(crate::ip::fragmentation_needed(to, &unfragmented(to), 28).unwrap())
}

#[tokio::test]
async fn a_packet_too_long_for_the_way_to_its_netrom_host_is_told_what_goes() {
    let (running, recorder) = attached(nr0()).await;
    recorder.refuses_longer_than(28);
    running.kernel.sends(unfragmented(HOST));
    assert_eq!(written(&running.kernel).await, vec![needs_28(HOST)]);
    counted(&running.handle, Counts { too_long: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_packet_too_long_that_may_be_fragmented_goes_in_fragments_over_netrom() {
    let (running, recorder) = attached(nr0()).await;
    recorder.refuses_longer_than(28);
    running.kernel.sends(packet(HOST));
    let [first, second] = cut_for_28(HOST, TO_HOST);
    let expected = [packet(HOST), first, second].map(|info| datagram_to("K1ABC-4", info));
    assert_eq!(sent(&recorder, 3).await, expected);
    counted(&running.handle, Counts { fragmented: 1, ..Counts::default() }).await;
    assert_eq!(running.kernel.received(), Vec::<Bytes>::new());
}

#[tokio::test]
async fn a_packet_too_long_for_a_size_without_room_for_a_fragment_is_counted_and_not_answered() {
    let (running, recorder) = attached(nr0()).await;
    recorder.refuses_longer_than(27);
    running.kernel.sends(packet(HOST));
    counted(&running.handle, Counts { too_long: 1, ..Counts::default() }).await;
    assert_eq!(recorder.sent(), vec![datagram_to("K1ABC-4", packet(HOST))]);
    assert_eq!(running.kernel.received(), Vec::<Bytes>::new());
}

#[tokio::test]
async fn a_fragment_that_is_too_long_in_its_turn_is_dropped_with_the_rest_and_counted_once() {
    let cut_once = Counts { fragmented: 1, too_long: 1, ..Counts::default() };

    let (running, recorder) = attached(nr0()).await;
    recorder.refuses_longer_than_each([28, 27]);
    running.kernel.sends(packet(HOST));
    counted(&running.handle, cut_once).await;
    let [first, _] = cut_for_28(HOST, TO_HOST);
    assert_eq!(recorder.sent(), [packet(HOST), first].map(|info| datagram_to("K1ABC-4", info)));

    let ax0 = with_arp(interface("KZ2X-7", "ax0", vhf()), W1AW_AT, "W1AW-5");
    let (running, recorder) = attached(ax0).await;
    recorder.refuses_longer_than_each([28, 27]);
    running.kernel.sends(packet(W1AW_AT));
    counted(&running.handle, cut_once).await;
    let [first, _] = cut_for_28(W1AW_AT, TO_W1AW);
    let expected = [packet(W1AW_AT), first].map(|info| ui("W1AW-5", ClientPid::IP, info));
    assert_eq!(recorder.sent(), expected);

    let (running, recorder) = on_arngll_tapped(4, 200).await;
    recorder.refuses_longer_than_each([28, 27]);
    running.kernel.sends(frame(NA1SS_MAC, N6DRC_MAC, 0x0800, &packet(W1AW_AT)));
    counted(&running.handle, cut_once).await;
    let to = urf::arngll::wire::Destination::Station(ham("NA1SS"));
    let [first, _] = cut_for_28(W1AW_AT, TO_W1AW);
    let expected = [packet(W1AW_AT), first].map(|payload| on_air(to, true, payload));
    assert_eq!(recorder.sent(), expected);
}

#[tokio::test]
async fn a_packet_too_long_for_a_ui_frame_goes_in_fragments_and_so_does_a_broadcast() {
    let ax0 = with_arp(interface("KZ2X-7", "ax0", vhf()), W1AW_AT, "W1AW-5");
    let (running, recorder) = attached(ax0).await;
    recorder.refuses_longer_than(28);
    let everyone = Ipv4Addr::new(44, 0, 0, 255);
    running.kernel.sends(packet(W1AW_AT));
    running.kernel.sends(packet(everyone));
    let [first, second] = cut_for_28(W1AW_AT, TO_W1AW);
    let to_one = [packet(W1AW_AT), first, second].map(|info| ui("W1AW-5", ClientPid::IP, info));
    let [first, second] = cut_for_28(everyone, TO_BROADCAST);
    let to_all = [packet(everyone), first, second].map(|info| ui("QST", ClientPid::IP, info));
    assert_eq!(sent(&recorder, 6).await, [to_one, to_all].concat());
    counted(&running.handle, Counts { fragmented: 2, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_packet_too_long_for_an_ax25_circuit_goes_on_it_in_fragments() {
    let (running, recorder) = attached(in_vc_mode(interface("KZ2X-7", "ax0", vhf()))).await;
    recorder.circuits_as(Some(ax25::wire::Established { largest_packet: 28, ..established() }));
    running.kernel.sends(packet(W1AW_AT));
    until(|| (recorder.written(0) == cut_for_28(W1AW_AT, TO_W1AW)).then_some(())).await;
    counted(&running.handle, Counts { fragmented: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_packet_too_long_for_a_rose_circuit_goes_on_it_in_fragments() {
    let (running, recorder) = attached(rs0()).await;
    let established = urf::rose::wire::Established { largest_packet: 28, ..rose_established() };
    recorder.rose_circuits_as(Some(established));
    running.kernel.sends(packet(ROSE_HOST));
    until(|| (recorder.written(0) == cut_for_28(ROSE_HOST, TO_ROSE_HOST)).then_some(())).await;
    counted(&running.handle, Counts { fragmented: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_packet_too_long_for_an_arngll_frame_goes_in_fragments_and_so_does_a_multicast() {
    use urf::arngll::wire::Destination;
    let (running, recorder) = on_arngll(4, 200).await;
    resolved_on_arngll(&running, &recorder).await;
    sent(&recorder, 2).await;
    recorder.refuses_longer_than(28);
    running.kernel.sends(packet(W1AW_AT));
    let [first, second] = cut_for_28(W1AW_AT, TO_W1AW);
    let to = Destination::Station(ham("NA1SS"));
    let expected = [packet(W1AW_AT), first, second].map(|payload| on_air(to, true, payload));
    assert_eq!(sent(&recorder, 5).await[2..], expected);

    let group = Ipv4Addr::new(239, 1, 2, 3);
    running.kernel.sends(packet(group));
    let [first, second] = cut_for_28(group, TO_MULTICAST);
    let to = Destination::Group(urf::arngll::Group::Ipv4([1, 2, 3]));
    let expected = [packet(group), first, second].map(|payload| on_air(to, false, payload));
    assert_eq!(sent(&recorder, 8).await[5..], expected);
    counted(&running.handle, Counts { fragmented: 2, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_packet_too_long_in_tap_mode_goes_in_fragments() {
    let (running, recorder) = attached(tapped(interface("KZ2X-7", "ax0", vhf()))).await;
    recorder.refuses_longer_than(28);
    running.kernel.sends(frame(W1AW_5_MAC, KZ2X_7_MAC, 0x0800, &packet(W1AW_AT)));
    let [first, second] = cut_for_28(W1AW_AT, TO_W1AW);
    let expected = [packet(W1AW_AT), first, second].map(|info| ui("W1AW-5", ClientPid::IP, info));
    assert_eq!(sent(&recorder, 3).await, expected);
    counted(&running.handle, Counts { fragmented: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_packet_too_long_for_a_ui_frame_is_told_what_goes_and_a_broadcast_is_not() {
    let ax0 = with_arp(interface("KZ2X-7", "ax0", vhf()), W1AW_AT, "W1AW-5");
    let (running, recorder) = attached(ax0).await;
    recorder.refuses_longer_than(28);
    running.kernel.sends(unfragmented(W1AW_AT));
    assert_eq!(written(&running.kernel).await, vec![needs_28(W1AW_AT)]);
    running.kernel.sends(unfragmented(Ipv4Addr::new(44, 0, 0, 255)));
    counted(&running.handle, Counts { too_long: 2, ..Counts::default() }).await;
    assert_eq!(running.kernel.received(), Vec::<Bytes>::new());
}

#[tokio::test]
async fn a_packet_too_long_for_an_ax25_circuit_is_told_its_largest() {
    let (running, recorder) = attached(in_vc_mode(interface("KZ2X-7", "ax0", vhf()))).await;
    recorder.circuits_as(Some(ax25::wire::Established { largest_packet: 28, ..established() }));
    running.kernel.sends(unfragmented(W1AW_AT));
    assert_eq!(written(&running.kernel).await, vec![needs_28(W1AW_AT)]);
    counted(&running.handle, Counts { too_long: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_packet_too_long_for_a_rose_circuit_is_told_its_largest() {
    let (running, recorder) = attached(rs0()).await;
    let established = urf::rose::wire::Established { largest_packet: 28, ..rose_established() };
    recorder.rose_circuits_as(Some(established));
    running.kernel.sends(unfragmented(ROSE_HOST));
    assert_eq!(written(&running.kernel).await, vec![needs_28(ROSE_HOST)]);
    counted(&running.handle, Counts { too_long: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_packet_too_long_for_an_arngll_frame_is_told_what_goes_and_a_multicast_is_not() {
    let (running, recorder) = on_arngll(4, 200).await;
    resolved_on_arngll(&running, &recorder).await;
    sent(&recorder, 2).await;
    recorder.refuses_longer_than(28);
    running.kernel.sends(unfragmented(W1AW_AT));
    assert_eq!(written(&running.kernel).await, vec![needs_28(W1AW_AT)]);
    running.kernel.sends(unfragmented(Ipv4Addr::new(239, 1, 2, 3)));
    counted(&running.handle, Counts { too_long: 2, ..Counts::default() }).await;
    assert_eq!(running.kernel.received(), Vec::<Bytes>::new());
}

#[tokio::test]
async fn an_ipv6_packet_too_big_for_the_frame_or_for_fragments_is_told_what_goes() {
    for (protocol, length, largest) in [(5, 1400, 1300), (6, 2100, 1280)] {
        let (running, recorder) = on_arngll6(protocol, 1500).await;
        recorder.refuses_longer_than(1300);
        let echo = echo_of(n6drc6(), length - 40);
        running.kernel.sends(echo.clone());
        let answer = crate::ip::ipv6::packet_too_big(n6drc6(), &echo, largest).unwrap();
        assert_eq!(written(&running.kernel).await, vec![Bytes::from(answer)]);
        counted(&running.handle, Counts { too_long: 1, ..Counts::default() }).await;
    }
}

#[tokio::test]
async fn a_packet_too_long_in_tap_mode_is_answered_from_its_stations_address() {
    let (running, recorder) = attached(tapped(interface("KZ2X-7", "ax0", vhf()))).await;
    recorder.refuses_longer_than(28);
    running.kernel.sends(frame(W1AW_5_MAC, KZ2X_7_MAC, 0x0800, &unfragmented(W1AW_AT)));
    let answer = frame(KZ2X_7_MAC, W1AW_5_MAC, 0x0800, &needs_28(W1AW_AT));
    assert_eq!(written(&running.kernel).await, vec![answer]);

    let (running, recorder) = attached(tapped(nr0())).await;
    recorder.refuses_longer_than(28);
    running.kernel.sends(frame(K1ABC_4_MAC, N7LEM_MAC, 0x0800, &unfragmented(HOST)));
    let answer = frame(N7LEM_MAC, K1ABC_4_MAC, 0x0800, &needs_28(HOST));
    assert_eq!(written(&running.kernel).await, vec![answer]);

    let (running, recorder) = on_arngll_tapped(4, 200).await;
    recorder.refuses_longer_than(28);
    running.kernel.sends(frame(NA1SS_MAC, N6DRC_MAC, 0x0800, &unfragmented(W1AW_AT)));
    let answer = frame(N6DRC_MAC, NA1SS_MAC, 0x0800, &needs_28(W1AW_AT));
    assert_eq!(written(&running.kernel).await, vec![answer]);
}

#[tokio::test]
async fn a_node_with_no_route_writes_host_unreachable_and_its_hosts_stay_unreachable() {
    let (running, recorder) = attached(nr0()).await;
    recorder.no_route_to(vec![id("K1ABC-4")]);
    running.kernel.sends(packet(HOST));
    let unreachable = Bytes::from(crate::ip::host_unreachable(HOST, &packet(HOST)).unwrap());
    assert_eq!(written(&running.kernel).await, vec![unreachable.clone()]);
    recorder.no_route_to(vec![]);
    running.kernel.sends(packet(HOST));
    assert_eq!(written(&running.kernel).await, vec![unreachable]);
    assert_eq!(recorder.sent().len(), 1);
    counted(&running.handle, Counts { unreachable: 2, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_broadcast_on_netrom_is_dropped_and_counted() {
    let (running, recorder) = attached(nr0()).await;
    running.kernel.sends(packet(Ipv4Addr::new(44, 0, 0, 255)));
    counted(&running.handle, Counts { no_broadcast: 1, ..Counts::default() }).await;
    assert_eq!(recorder.sent(), vec![]);
}

#[tokio::test]
async fn the_netrom_mtu_is_what_a_datagram_holds() {
    let (running, _recorder) = attached(nr0()).await;
    assert_eq!(running.kernel.mtu(), Some(236));
}

#[tokio::test]
async fn a_datagram_heard_comes_out_of_the_device() {
    let (running, recorder) = attached(nr0()).await;
    let heard = urf::netrom::wire::Received {
        at: jiff::Timestamp::UNIX_EPOCH,
        source: id("K1ABC-4"),
        destination: id("N7LEM"),
        family: urf::netrom::wire::ClientFamily::IP,
        info: packet(HERE),
    };
    recorder.netrom_hears(0, heard);
    assert_eq!(written(&running.kernel).await, vec![packet(HERE)]);
}

fn x121(digits: &str) -> urf::rose::Address {
    digits.parse().unwrap()
}

const ROSE_HOST: Ipv4Addr = Ipv4Addr::new(44, 0, 2, 20);

fn rs0() -> config::Interface {
    config::Interface {
        name: Name::parse("rs0").unwrap(),
        tap: false,
        link: config::Link::Rose(config::Rose {
            address: x121("2403110100"),
            hosts: BTreeMap::from([(ROSE_HOST, x121("2403110200"))]),
        }),
    }
}

fn ip_at(digits: &str) -> urf::rose::wire::Station {
    urf::rose::wire::Station { address: x121(digits), ax25: id("IP") }
}

fn rose_through() -> ax25::wire::NeighborLinked {
    ax25::wire::NeighborLinked { neighbor: id("W1AW"), link: established().link, local: id("KZ2X") }
}

fn rose_established() -> urf::rose::wire::Established {
    urf::rose::wire::Established {
        remote: ip_at("2403110200").into(),
        local: ip_at("2403110100").into(),
        lci: 1,
        largest_packet: 32_639,
        through: rose_through(),
    }
}

fn rose_caller(digits: &str) -> urf::rose::wire::Caller {
    urf::rose::wire::Caller {
        remote: ip_at(digits).into(),
        local: ip_at("2403110100").into(),
        via: urf::rose::wire::Path::DIRECT,
        called_via: urf::rose::wire::Path::DIRECT,
        through: rose_through(),
        lci: urf::rose::codec::packet::Lci::ZERO,
        random_number: None,
        user_data: urf::rose::wire::UserData::new(Bytes::from_static(&[0xCC])).unwrap(),
    }
}

async fn on_a_rose_circuit(recorder: &Recorder, running: &Running) {
    running.kernel.sends(packet(ROSE_HOST));
    until(|| (recorder.rose_connects().len() == 1).then_some(())).await;
    until(|| (recorder.written(0) == [packet(ROSE_HOST)]).then_some(())).await;
}

#[tokio::test]
async fn a_packet_for_a_rose_host_calls_and_goes_on_the_circuit() {
    let (running, recorder) = attached(rs0()).await;
    recorder.rose_circuits_as(Some(rose_established()));
    on_a_rose_circuit(&recorder, &running).await;
}

#[tokio::test]
async fn a_cleared_call_writes_host_unreachable() {
    let (running, recorder) = attached(rs0()).await;
    recorder.rose_circuits_as(None);
    running.kernel.sends(packet(ROSE_HOST));
    let unreachable = crate::ip::host_unreachable(ROSE_HOST, &packet(ROSE_HOST)).unwrap();
    assert_eq!(written(&running.kernel).await, vec![Bytes::from(unreachable)]);
    counted(&running.handle, Counts { unreachable: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn an_answered_call_from_a_host_is_its_circuit() {
    let (running, recorder) = attached(rs0()).await;
    recorder.rose_circuits_as(Some(rose_established()));
    recorder.rose_rings(0, rose_caller("2403110200"));
    until(|| (recorder.answers().len() == 1).then_some(())).await;
    recorder.send_on(0, packet(HERE));
    assert_eq!(written(&running.kernel).await, vec![packet(HERE)]);
    running.kernel.sends(packet(ROSE_HOST));
    until(|| (recorder.written(0) == [packet(ROSE_HOST)]).then_some(())).await;
    assert_eq!(recorder.rose_connects(), vec![]);
}

#[tokio::test]
async fn a_caller_at_no_hosts_address_is_read_and_never_sent_to() {
    let (running, recorder) = attached(rs0()).await;
    recorder.rose_circuits_as(Some(rose_established()));
    recorder.rose_rings(0, rose_caller("2403110300"));
    until(|| (recorder.answers().len() == 1).then_some(())).await;
    recorder.send_on(0, packet(HERE));
    assert_eq!(written(&running.kernel).await, vec![packet(HERE)]);
    running.kernel.sends(packet(ROSE_HOST));
    until(|| (recorder.rose_connects().len() == 1).then_some(())).await;
    assert_eq!(recorder.written(0), Vec::<Bytes>::new());
}

#[tokio::test]
async fn a_circuit_from_no_hosts_address_is_cleared_after_five_idle_minutes() {
    let (running, recorder) = attached(rs0()).await;
    recorder.rose_circuits_as(Some(rose_established()));
    recorder.rose_rings(0, rose_caller("2403110300"));
    until(|| (recorder.answers().len() == 1).then_some(())).await;
    recorder.send_on(0, packet(HERE));
    assert_eq!(written(&running.kernel).await, vec![packet(HERE)]);
    running.clock.step(Duration::from_secs(299));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(recorder.disconnects(0), 0);
    running.clock.step(Duration::from_secs(1));
    until(|| (recorder.disconnects(0) == 1).then_some(())).await;
}

#[tokio::test]
async fn the_rose_mtu_is_rfc_1356s() {
    let (running, _recorder) = attached(rs0()).await;
    assert_eq!(running.kernel.mtu(), Some(1500));
}

#[tokio::test]
async fn a_broadcast_on_rose_is_dropped_and_counted() {
    let (running, recorder) = attached(rs0()).await;
    running.kernel.sends(packet(Ipv4Addr::new(44, 0, 0, 255)));
    counted(&running.handle, Counts { no_broadcast: 1, ..Counts::default() }).await;
    assert_eq!(recorder.rose_connects(), vec![]);
}

#[tokio::test]
async fn losing_packetd_drops_rose_circuits() {
    let (running, recorder) = attached(rs0()).await;
    recorder.rose_circuits_as(Some(rose_established()));
    on_a_rose_circuit(&recorder, &running).await;
    recorder.refuse_binds_at(vec![id("IP").into()]);
    recorder.end_registration();
    until(|| (running.kernel.carriers() == [false, true, false]).then_some(())).await;
    recorder.refuse_binds_at(vec![]);
    until(|| (running.kernel.carriers() == [false, true, false, true]).then_some(())).await;
    running.kernel.sends(packet(ROSE_HOST));
    until(|| (recorder.rose_connects().len() == 2).then_some(())).await;
}

fn ar4() -> config::Interface {
    config::Interface {
        name: Name::parse("ar4").unwrap(),
        tap: false,
        link: config::Link::Arngll(config::Arngll {
            port: "uhf".parse::<port::Name>().unwrap(),
            address: urf::arngll::Address::parse("N6DRC").unwrap(),
            family: config::Family::Ipv4,
            neighbors: BTreeMap::new(),
        }),
    }
}

fn uhf_carrying(protocol: u32, largest_frame: u32) -> urf::packet::link::Port {
    urf::packet::link::Port {
        name: "uhf".parse::<port::Name>().unwrap(),
        offers: urf::packet::link::Offers::Wire,
        bit_rate: 9600,
        largest_frame,
        largest_arngll_packet: NonZeroU16::new(u16::try_from(largest_frame).unwrap()).unwrap(),
        paclen: NonZeroU16::new(u16::try_from(largest_frame).unwrap()).unwrap(),
        arngll_protocol: urf::arngll::Protocol::new(protocol),
        loss: None,
        occupancy: None,
        effective_packet_size: None,
    }
}

fn uhf_with_paclen(protocol: u32, largest_frame: u32, paclen: u16) -> urf::packet::link::Port {
    let paclen = NonZeroU16::new(paclen).unwrap();
    urf::packet::link::Port { paclen, ..uhf_carrying(protocol, largest_frame) }
}

async fn on_arngll(protocol: u32, largest_frame: u32) -> (Running, Recorder) {
    on_arngll_port(uhf_carrying(protocol, largest_frame)).await
}

async fn on_arngll_port(port: urf::packet::link::Port) -> (Running, Recorder) {
    let (double, recorder) = Double::recording();
    recorder.ports_as(vec![port]);
    let running = start_at(&serve_at(double).await, ar4());
    until(|| (running.kernel.carriers().len() >= 2).then_some(())).await;
    (running, recorder)
}

fn ham(text: &str) -> urf::arngll::Address {
    urf::arngll::Address::parse(text).unwrap()
}

fn on_air(
    destination: urf::arngll::wire::Destination,
    acknowledge: bool,
    payload: Bytes,
) -> v1::SendPktRequest {
    let send = urf::arngll::wire::Send {
        port: "uhf".parse::<port::Name>().unwrap(),
        source: ham("N6DRC"),
        destination,
        relay: None,
        acknowledge: Some(acknowledge),
        payload,
        mode: None,
        protocol: urf::arngll::Protocol::new(4),
    };
    v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Arngll(send.into())) }
}

fn heard_on_arngll(payload: Bytes) -> urf::arngll::wire::Received {
    urf::arngll::wire::Received {
        port: "uhf".parse::<port::Name>().unwrap(),
        at: jiff::Timestamp::UNIX_EPOCH,
        source: ham("NA1SS"),
        destination: urf::arngll::wire::Destination::Station(ham("N6DRC")),
        relayed: None,
        payload,
        reception: None,
        protocol: urf::arngll::Protocol::new(4),
    }
}

async fn resolved_on_arngll(running: &Running, recorder: &Recorder) {
    running.kernel.sends(packet(W1AW_AT));
    let request = Packet {
        operation: Operation::Request,
        sender_hardware: ham("N6DRC"),
        sender: HERE,
        target_hardware: None,
        target: W1AW_AT,
    };
    let asked = Bytes::from(crate::arp::encode_arngll(&request));
    assert_eq!(
        sent(recorder, 1).await,
        vec![on_air(urf::arngll::wire::Destination::AllStations, false, asked)]
    );
    let reply = Packet {
        operation: Operation::Reply,
        sender_hardware: ham("NA1SS"),
        sender: W1AW_AT,
        target_hardware: Some(ham("N6DRC")),
        target: HERE,
    };
    recorder.arngll_hears(0, heard_on_arngll(Bytes::from(crate::arp::encode_arngll(&reply))));
}

#[tokio::test]
async fn a_packet_for_an_arngll_neighbor_asks_by_arp_and_goes_acknowledged() {
    let (running, recorder) = on_arngll(4, 200).await;
    resolved_on_arngll(&running, &recorder).await;
    let to = urf::arngll::wire::Destination::Station(ham("NA1SS"));
    assert_eq!(sent(&recorder, 2).await[1], on_air(to, true, packet(W1AW_AT)));
}

#[tokio::test]
async fn an_unacknowledged_packet_makes_the_neighbor_unreachable() {
    let (running, recorder) = on_arngll(4, 200).await;
    recorder.acknowledges(false);
    resolved_on_arngll(&running, &recorder).await;
    let unreachable = Bytes::from(crate::ip::host_unreachable(W1AW_AT, &packet(W1AW_AT)).unwrap());
    assert_eq!(written(&running.kernel).await, vec![unreachable.clone()]);
    running.kernel.sends(packet(W1AW_AT));
    assert_eq!(written(&running.kernel).await, vec![unreachable]);
    assert_eq!(recorder.sent().len(), 2);
}

#[tokio::test]
async fn the_arngll_mtu_is_the_ports_paclen_less_the_protocol_number_on_a_mixed_network() {
    let (running, _recorder) = on_arngll_port(uhf_with_paclen(4, 256, 160)).await;
    assert_eq!(running.kernel.mtu(), Some(160));
    let (running, _recorder) = on_arngll_port(uhf_with_paclen(1, 256, 160)).await;
    assert_eq!(running.kernel.mtu(), Some(159));
}

#[tokio::test]
async fn a_network_without_protocol_4_has_no_carrier_until_the_port_carries_it() {
    let (running, recorder) = on_arngll(5, 1280).await;
    assert_eq!(running.kernel.carriers(), [false, false]);
    let changed = uhf_carrying(4, 200);
    recorder.arngll_tells(0, v1::arngll::listen_event::Event::PortChanged(changed.into()));
    until(|| (running.kernel.carrier() == Some(true)).then_some(())).await;
    assert_eq!(running.kernel.mtu(), Some(200));
}

#[tokio::test]
async fn an_arngll_interface_has_no_carrier_while_the_ports_paclen_is_less_than_ipv4_needs() {
    let becomes = |recorder: &Recorder, paclen| {
        let changed = uhf_with_paclen(1, 256, paclen).into();
        recorder.arngll_tells(0, v1::arngll::listen_event::Event::PortChanged(changed));
    };
    let (running, recorder) = on_arngll_port(uhf_with_paclen(1, 256, 68)).await;
    assert_eq!(running.kernel.carriers(), [false, false]);
    assert_eq!(running.kernel.mtu(), None);
    becomes(&recorder, 69);
    until(|| (running.kernel.carriers() == [false, false, true]).then_some(())).await;
    assert_eq!(running.kernel.mtu(), Some(68));
    becomes(&recorder, 68);
    until(|| (running.kernel.carriers() == [false, false, true, false]).then_some(())).await;
}

#[tokio::test]
async fn an_igmp_report_from_the_kernel_joins_its_group() {
    let (running, recorder) = on_arngll(4, 200).await;
    let mut report = vec![0x45, 0, 0, 28, 0, 1, 0, 0, 1, 2, 0, 0, 44, 0, 0, 1, 224, 0, 0, 251];
    report.extend_from_slice(&[0x16, 0x00, 0x09, 0x04, 0xE0, 0x00, 0x00, 0xFB]);
    running.kernel.sends(Bytes::from(report));
    let groups = until(|| recorder.groups_set().first().cloned()).await;
    let expected: Vec<v1::arngll::Group> =
        [urf::arngll::Group::Ipv4([0, 0, 1]), urf::arngll::Group::Ipv4([0, 0, 251])]
            .into_iter()
            .map(Into::into)
            .collect();
    assert_eq!(groups.groups, expected);
}

fn ipv6_packet() -> Bytes {
    let to = "2001:db8::9".parse().unwrap();
    Bytes::from(crate::ip::ipv6::write("2001:db8::1".parse().unwrap(), to, 64, 17, &[0; 8]))
}

#[tokio::test]
async fn an_ipv6_packet_is_not_carried_over_ax25_netrom_or_rose() {
    for config in [interface("KZ2X-7", "ax0", vhf()), nr0(), rs0()] {
        let (running, recorder) = attached(config).await;
        running.kernel.sends(ipv6_packet());
        counted(&running.handle, Counts { not_ipv4: 1, ..Counts::default() }).await;
        assert_eq!(recorder.sent(), vec![]);
    }
}

fn ar6() -> config::Interface {
    let address = urf::arngll::Address::parse("KZ2X").unwrap();
    let identifier = address.ham_addr().eui64().unwrap();
    let encapsulation = config::Encapsulation::Plain;
    config::Interface {
        name: Name::parse("ar6").unwrap(),
        tap: false,
        link: config::Link::Arngll(config::Arngll {
            port: "uhf".parse::<port::Name>().unwrap(),
            address,
            family: config::Family::Ipv6 { encapsulation, identifier },
            neighbors: BTreeMap::new(),
        }),
    }
}

#[tokio::test]
async fn an_ipv6_interface_gives_its_device_the_link_local_of_its_address_at_1280() {
    let (double, _recorder) = Double::recording();
    let address = serve_at(double).await;
    let (device, kernel) = Memory::new();
    let owned = Arc::new(Mutex::new(Vec::new()));
    let parts = Parts {
        device,
        kernel: Owning(owned.clone(), Vec::new()),
        changes: Unchanging,
        clock: Stepped::new(),
    };
    let interface = ar6();
    let _handle = start(interface, urf::dial::dial_lazy(&address), parts);
    let kz2x: Ipv6Addr = "fe80::48:edff:fe96:0".parse().unwrap();
    until(|| (*owned.lock().unwrap() == [kz2x]).then_some(())).await;
    assert_eq!(kernel.mtu(), Some(1280));
    assert_eq!(kernel.carrier(), Some(false));
}

fn here6() -> Ipv6Addr {
    "2001:db8::1".parse().unwrap()
}

fn w1aw6() -> Ipv6Addr {
    "2001:db8::9".parse().unwrap()
}

fn kz2x_local() -> Ipv6Addr {
    "fe80::48:edff:fe96:0".parse().unwrap()
}

fn ours6() -> Vec<Address> {
    vec![
        Address { address: here6().into(), prefix: 64 },
        Address { address: kz2x_local().into(), prefix: 64 },
    ]
}

fn ar6_as(encapsulation: config::Encapsulation) -> config::Interface {
    let mut interface = ar6();
    if let config::Link::Arngll(arngll) = &mut interface.link {
        let identifier = arngll.address.ham_addr().eui64().unwrap();
        arngll.family = config::Family::Ipv6 { encapsulation, identifier };
    }
    interface
}

struct Changing(Option<Change>);

impl fib::Changes for Changing {
    async fn next(&mut self) -> Option<Change> {
        match self.0.take() {
            Some(change) => Some(change),
            None => std::future::pending().await,
        }
    }
}

struct Running6 {
    running: Running,
    owned: Arc<Mutex<Vec<Ipv6Addr>>>,
}

async fn on_arngll6_with(
    protocol: u32,
    largest: u32,
    encapsulation: config::Encapsulation,
    change: Option<Change>,
) -> (Running6, Recorder) {
    on_arngll6_as(uhf_carrying(protocol, largest), ar6_as(encapsulation), change).await
}

async fn on_arngll6_as(
    port: urf::packet::link::Port,
    interface: config::Interface,
    change: Option<Change>,
) -> (Running6, Recorder) {
    let (double, recorder) = Double::recording();
    recorder.ports_as(vec![port]);
    let address = serve_at(double).await;
    let (device, kernel) = Memory::new();
    let owned = Arc::new(Mutex::new(Vec::new()));
    let clock = Stepped::new();
    let parts = Parts {
        device,
        kernel: Owning(owned.clone(), ours6()),
        changes: Changing(change),
        clock: clock.clone(),
    };
    let handle = start(interface, urf::dial::dial_lazy(&address), parts);
    let running = Running { handle, kernel, clock };
    until(|| (running.kernel.carriers().len() >= 2).then_some(())).await;
    (Running6 { running, owned }, recorder)
}

async fn on_arngll6(protocol: u32, largest: u32) -> (Running, Recorder) {
    let (running, recorder) =
        on_arngll6_with(protocol, largest, config::Encapsulation::Plain, None).await;
    (running.running, recorder)
}

fn on_air6(
    destination: urf::arngll::wire::Destination,
    acknowledge: bool,
    payload: Bytes,
) -> v1::SendPktRequest {
    on_air_under(5, destination, acknowledge, payload)
}

fn on_air_under(
    protocol: u32,
    destination: urf::arngll::wire::Destination,
    acknowledge: bool,
    payload: Bytes,
) -> v1::SendPktRequest {
    let send = urf::arngll::wire::Send {
        port: "uhf".parse::<port::Name>().unwrap(),
        source: ham("KZ2X"),
        destination,
        relay: None,
        acknowledge: Some(acknowledge),
        payload,
        mode: None,
        protocol: urf::arngll::Protocol::new(protocol),
    };
    v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Arngll(send.into())) }
}

fn heard6(source: &str, payload: Bytes) -> urf::arngll::wire::Received {
    urf::arngll::wire::Received {
        port: "uhf".parse::<port::Name>().unwrap(),
        at: jiff::Timestamp::UNIX_EPOCH,
        source: ham(source),
        destination: urf::arngll::wire::Destination::Station(ham("KZ2X")),
        relayed: None,
        payload,
        reception: None,
        protocol: urf::arngll::Protocol::new(5),
    }
}

fn echo6(to: Ipv6Addr) -> Bytes {
    Bytes::from(crate::ip::ipv6::write(here6(), to, 64, 58, &[128, 0, 0, 0, 0, 1, 0, 1]))
}

fn v6_groups(groups: &[[u8; 7]]) -> Vec<v1::arngll::Group> {
    groups.iter().map(|&group| urf::arngll::Group::Ipv6(group).into()).collect()
}

const ALL_NODES: [u8; 7] = [0, 0, 0, 0, 0, 0, 1];
const SOLICITED_HERE: [u8; 7] = [0, 0, 1, 0xFF, 0, 0, 1];
const SOLICITED_LOCAL: [u8; 7] = [0, 0, 1, 0xFF, 0x96, 0, 0];

async fn solicited_and_advertised(running: &Running, recorder: &Recorder) {
    use crate::ip::nd::{Advertisement, Message, Solicitation};
    running.kernel.sends(echo6(w1aw6()));
    let asking = Message::Solicitation(Solicitation { target: w1aw6(), link: Some(ham("KZ2X")) });
    let solicitation = crate::ip::nd::write(here6(), "ff02::1:ff00:9".parse().unwrap(), &asking);
    let group = urf::arngll::Group::Ipv6([0, 0, 1, 0xFF, 0, 0, 9]);
    let to_group = urf::arngll::wire::Destination::Group(group);
    assert_eq!(sent(recorder, 1).await, vec![on_air6(to_group, false, Bytes::from(solicitation))]);
    let told = Message::Advertisement(Advertisement {
        target: w1aw6(),
        router: false,
        solicited: true,
        overrides: true,
        link: Some(ham("W1AW")),
    });
    let advertisement = Bytes::from(crate::ip::nd::write(w1aw6(), here6(), &told));
    recorder.arngll_hears(0, heard6("W1AW", advertisement));
}

#[tokio::test]
async fn an_ipv6_echo_goes_after_a_solicitation_and_an_advertisement() {
    let (running, recorder) = on_arngll6(5, 1500).await;
    solicited_and_advertised(&running, &recorder).await;
    let to = urf::arngll::wire::Destination::Station(ham("W1AW"));
    assert_eq!(sent(&recorder, 2).await[1], on_air6(to, true, echo6(w1aw6())));
}

#[tokio::test]
async fn an_ipv6_echo_to_a_link_local_of_arnce_form_goes_at_once() {
    let (running, recorder) = on_arngll6(5, 1500).await;
    let n6drc: Ipv6Addr = "fe80::5c:acff:fe70:f800".parse().unwrap();
    running.kernel.sends(echo6(n6drc));
    let to = urf::arngll::wire::Destination::Station(ham("N6DRC"));
    assert_eq!(sent(&recorder, 1).await, vec![on_air6(to, true, echo6(n6drc))]);
}

#[tokio::test]
async fn an_ipv6_interface_runs_at_1280_where_the_network_has_room() {
    let (running, _recorder) = on_arngll6(5, 1500).await;
    assert_eq!((running.kernel.mtu(), running.kernel.carrier()), (Some(1280), Some(true)));
    let (running, _recorder) = on_arngll6(1, 1281).await;
    assert_eq!((running.kernel.mtu(), running.kernel.carrier()), (Some(1280), Some(true)));
}

#[tokio::test]
async fn a_whole_ipv6_packet_needs_1280_of_the_ports_largest_arngll_packet_and_of_nothing_else() {
    for (protocol, largest) in [(5, 1280), (1, 1281)] {
        let port = urf::packet::link::Port {
            largest_frame: 256,
            ..uhf_with_paclen(protocol, largest, 160)
        };
        let plain = ar6_as(config::Encapsulation::Plain);
        let (Running6 { running, .. }, _recorder) = on_arngll6_as(port, plain, None).await;
        assert_eq!((running.kernel.mtu(), running.kernel.carrier()), (Some(1280), Some(true)));
    }
}

#[tokio::test]
async fn a_whole_ipv6_packet_fits_on_an_il2p_port_whose_largest_arngll_packet_holds_it() {
    use urf::packet::link::{Framing, Mode, Modulation, Offers, Port};
    let il2p = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Il2p };
    let carrier = async |largest| {
        let port = Port {
            offers: Offers::Radio { default: Some(il2p), modes: vec![il2p] },
            largest_frame: 1006,
            ..uhf_with_paclen(5, largest, 1006)
        };
        let plain = ar6_as(config::Encapsulation::Plain);
        let (Running6 { running, .. }, _recorder) = on_arngll6_as(port, plain, None).await;
        running.kernel.carrier()
    };
    assert_eq!(carrier(1280).await, Some(true));
    assert_eq!(carrier(1006).await, Some(false));
}

#[tokio::test]
async fn an_ipv6_interface_has_no_carrier_where_1280_does_not_fit_under_protocol_5() {
    for (protocol, largest) in [(5, 1279), (1, 1280), (4, 1500)] {
        let (running, _recorder) = on_arngll6(protocol, largest).await;
        assert_eq!(running.kernel.carriers(), [false, false], "{protocol} {largest}");
    }
}

#[tokio::test]
async fn an_ipv6_interface_names_all_nodes_and_its_solicited_node_groups() {
    let (_running, recorder) = on_arngll6(5, 1500).await;
    let groups = until(|| recorder.groups_set().first().cloned()).await;
    assert_eq!(groups.groups, v6_groups(&[ALL_NODES, SOLICITED_HERE, SOLICITED_LOCAL]));
}

#[tokio::test]
async fn an_mld_report_from_the_kernel_joins_its_group() {
    let (running, recorder) = on_arngll6(5, 1500).await;
    until(|| recorder.groups_set().first().cloned()).await;
    let mut report = crate::ip::ipv6::write(
        kz2x_local(),
        "ff02::16".parse().unwrap(),
        1,
        58,
        &[
            143, 0, 0, 0, 0, 0, 0, 1, 4, 0, 0, 0, 0xFF, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0xFB,
        ],
    );
    let length = report.len() - 40;
    let upper = report[40..].to_vec();
    let sum = {
        let mut summed = [
            &report[8..40],
            &u32::try_from(length).unwrap().to_be_bytes()[..],
            &[0, 0, 0, 58],
            &upper,
        ]
        .concat();
        if summed.len() % 2 == 1 {
            summed.push(0);
        }
        let mut sum: u32 = summed.chunks(2).map(|w| u32::from(w[0]) << 8 | u32::from(w[1])).sum();
        while sum > 0xFFFF {
            sum = (sum & 0xFFFF) + (sum >> 16);
        }
        !(sum as u16)
    };
    report[42..44].copy_from_slice(&sum.to_be_bytes());
    running.kernel.sends(Bytes::from(report));
    let groups = until(|| recorder.groups_set().get(1).cloned()).await;
    let mdns = [0, 0, 0, 0, 0, 0, 0xFB];
    assert_eq!(groups.groups, v6_groups(&[ALL_NODES, mdns, SOLICITED_HERE, SOLICITED_LOCAL]));
}

#[tokio::test]
async fn an_unacknowledged_ipv6_station_writes_address_unreachable() {
    let (running, recorder) = on_arngll6(5, 1500).await;
    recorder.acknowledges(false);
    solicited_and_advertised(&running, &recorder).await;
    let unreachable = crate::ip::ipv6::address_unreachable(w1aw6(), &echo6(w1aw6())).unwrap();
    assert_eq!(written(&running.kernel).await, vec![Bytes::from(unreachable)]);
}

#[tokio::test]
async fn neighbor_discovery_the_kernel_writes_is_not_sent() {
    use crate::ip::nd::{Message, Solicitation};
    let (running, recorder) = on_arngll6(5, 1500).await;
    let asking = Message::Solicitation(Solicitation { target: w1aw6(), link: None });
    let kernels = crate::ip::nd::write(here6(), "ff02::1:ff00:9".parse().unwrap(), &asking);
    running.kernel.sends(Bytes::from(kernels));
    let n6drc: Ipv6Addr = "fe80::5c:acff:fe70:f800".parse().unwrap();
    running.kernel.sends(echo6(n6drc));
    let to = urf::arngll::wire::Destination::Station(ham("N6DRC"));
    assert_eq!(sent(&recorder, 1).await, vec![on_air6(to, true, echo6(n6drc))]);
    counted(&running.handle, Counts { neighbor_discovery: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn the_link_local_is_given_again_when_the_devices_addresses_change() {
    let plain = config::Encapsulation::Plain;
    let (running, _recorder) = on_arngll6_with(5, 1500, plain, Some(Change::Addresses)).await;
    until(|| (*running.owned.lock().unwrap() == [kz2x_local(), kz2x_local()]).then_some(())).await;
}

fn heard_under(protocol: u32, source: &str, payload: Bytes) -> urf::arngll::wire::Received {
    urf::arngll::wire::Received {
        protocol: urf::arngll::Protocol::new(protocol),
        ..heard6(source, payload)
    }
}

fn n6drc6() -> Ipv6Addr {
    "fe80::5c:acff:fe70:f800".parse().unwrap()
}

fn echo_of(to: Ipv6Addr, length: usize) -> Bytes {
    let payload: Vec<u8> = (0..length).map(|n| u8::try_from(n % 251).unwrap() | 0x80).collect();
    Bytes::from(crate::ip::ipv6::write(here6(), to, 64, 58, &payload))
}

fn to_station(callsign: &str) -> urf::arngll::wire::Destination {
    urf::arngll::wire::Destination::Station(ham(callsign))
}

#[tokio::test]
async fn an_ipv6_echo_goes_compressed_under_protocol_6_on_a_network_of_6() {
    let (running, recorder) = on_arngll6(6, 1500).await;
    running.kernel.sends(echo6(n6drc6()));
    let compressed =
        [&[0x7A, 0x03, 0x3A][..], &here6().octets(), &[128, 0, 0, 0, 0, 1, 0, 1]].concat();
    let expected = on_air_under(6, to_station("N6DRC"), true, Bytes::from(compressed));
    assert_eq!(sent(&recorder, 1).await, vec![expected]);
}

#[tokio::test]
async fn a_packet_longer_than_the_frame_goes_in_fragments_and_comes_in_whole() {
    let (running, recorder) = on_arngll6(6, 128).await;
    let echo = echo_of(n6drc6(), 600);
    running.kernel.sends(echo.clone());
    let frames =
        crate::sixlowpan::fragment::cut(&echo, ham("KZ2X"), to_station("N6DRC"), 128, 0).unwrap();
    let expected: Vec<_> = frames
        .into_iter()
        .map(|frame| on_air_under(6, to_station("N6DRC"), true, Bytes::from(frame)))
        .collect();
    assert_eq!(sent(&recorder, expected.len()).await, expected);
    let reply = Bytes::from(crate::ip::ipv6::write(n6drc6(), here6(), 64, 58, &[129; 600]));
    let heard =
        crate::sixlowpan::fragment::cut(&reply, ham("N6DRC"), to_station("KZ2X"), 128, 7).unwrap();
    for frame in heard.into_iter().rev() {
        recorder.arngll_hears(0, heard_under(6, "N6DRC", Bytes::from(frame)));
    }
    assert_eq!(written(&running.kernel).await, vec![reply]);
}

#[tokio::test]
async fn a_packet_under_protocol_6_goes_in_fragments_no_longer_than_the_ports_paclen() {
    let port = uhf_with_paclen(6, 1500, 128);
    let sixlowpan = ar6_as(config::Encapsulation::Sixlowpan);
    let (Running6 { running, .. }, recorder) = on_arngll6_as(port, sixlowpan, None).await;
    let echo = echo_of(n6drc6(), 600);
    running.kernel.sends(echo.clone());
    let frames =
        crate::sixlowpan::fragment::cut(&echo, ham("KZ2X"), to_station("N6DRC"), 128, 0).unwrap();
    let expected: Vec<_> = frames
        .into_iter()
        .map(|frame| on_air_under(6, to_station("N6DRC"), true, Bytes::from(frame)))
        .collect();
    assert_eq!(sent(&recorder, expected.len()).await, expected);
}

#[tokio::test]
async fn a_datagram_whose_fragments_do_not_all_arrive_is_counted_after_sixty_seconds() {
    let (running, recorder) = on_arngll6(6, 128).await;
    let reply = crate::ip::ipv6::write(n6drc6(), here6(), 64, 58, &[129; 600]);
    let frames =
        crate::sixlowpan::fragment::cut(&reply, ham("N6DRC"), to_station("KZ2X"), 128, 7).unwrap();
    recorder.arngll_hears(0, heard_under(6, "N6DRC", Bytes::from(frames[0].clone())));
    let whole = Bytes::from(crate::ip::ipv6::write(n6drc6(), here6(), 64, 58, &[129, 0, 0, 0]));
    recorder.arngll_hears(0, heard_under(5, "N6DRC", whole.clone()));
    assert_eq!(written(&running.kernel).await, vec![whole]);
    assert_eq!(running.handle.counts().await, Some(Counts::default()));
    running.clock.step(Duration::from_secs(60));
    counted(&running.handle, Counts { lost: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn a_frame_under_protocol_5_is_still_read_where_6_is_sent() {
    let (running, recorder) = on_arngll6(6, 1500).await;
    let reply = Bytes::from(crate::ip::ipv6::write(n6drc6(), here6(), 64, 58, &[129, 0, 0, 0]));
    recorder.arngll_hears(0, heard_under(5, "N6DRC", reply.clone()));
    assert_eq!(written(&running.kernel).await, vec![reply]);
}

#[tokio::test]
async fn protocol_6_needs_a_frame_that_holds_the_longest_compressed_header() {
    let (running, _recorder) = on_arngll6(6, 49).await;
    assert_eq!(running.kernel.carriers(), [false, false]);
    let (running, _recorder) = on_arngll6(6, 50).await;
    assert_eq!((running.kernel.mtu(), running.kernel.carrier()), (Some(1280), Some(true)));
    let sixlowpan = config::Encapsulation::Sixlowpan;
    let (running, _recorder) = on_arngll6_with(1, 50, sixlowpan, None).await;
    assert_eq!(running.running.kernel.carriers(), [false, false]);
    let (running, _recorder) = on_arngll6_with(1, 51, sixlowpan, None).await;
    assert_eq!(running.running.kernel.carrier(), Some(true));
}

#[tokio::test]
async fn an_unacknowledged_fragment_stops_the_datagram_and_solicits_the_station() {
    let (running, recorder) = on_arngll6(6, 128).await;
    recorder.acknowledges(false);
    let echo = echo_of(n6drc6(), 600);
    running.kernel.sends(echo.clone());
    let frames =
        crate::sixlowpan::fragment::cut(&echo, ham("KZ2X"), to_station("N6DRC"), 128, 0).unwrap();
    let sent = sent(&recorder, 2).await;
    assert_eq!(sent[0], on_air_under(6, to_station("N6DRC"), true, Bytes::from(frames[0].clone())));
    let Some(v1::send_pkt_request::Packet::Arngll(asked)) = &sent[1].packet else {
        panic!("ARNGLL")
    };
    let asked = urf::arngll::wire::Send::try_from(asked.clone()).unwrap();
    let group = urf::arngll::Group::Ipv6([0, 0, 1, 0xFF, 0x70, 0xF8, 0x00]);
    assert_eq!(asked.destination, urf::arngll::wire::Destination::Group(group));
}

fn advertised_by_n6drc(options: &[u8], damaged: bool) -> Bytes {
    let all_nodes: Ipv6Addr = "ff02::1".parse().unwrap();
    let fixed = [134, 0, 0, 0, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut message = [&fixed[..], options].concat();
    let sum = crate::ip::ipv6::upper_checksum(n6drc6(), all_nodes, 58, &message);
    message[2..4].copy_from_slice(&(sum ^ u16::from(damaged)).to_be_bytes());
    Bytes::from(crate::ip::ipv6::write(n6drc6(), all_nodes, 255, 58, &message))
}

#[tokio::test]
async fn a_router_advertisement_reaches_the_tun_device_without_its_sixteen_octet_option() {
    let (running, recorder) = on_arngll6(5, 1500).await;
    let option = [1, 2, 0x5C, 0xAC, 0x70, 0xF8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    recorder.arngll_hears(0, heard6("N6DRC", advertised_by_n6drc(&option, false)));
    assert_eq!(written(&running.kernel).await, vec![advertised_by_n6drc(&[], false)]);
    recorder.arngll_hears(0, heard6("N6DRC", advertised_by_n6drc(&option, true)));
    counted(&running.handle, Counts { unreadable: 1, ..Counts::default() }).await;
}

const KZ2X_7_MAC: [u8; 6] = [0x02, 0x48, 0xED, 0x9C, 0x12, 0x00];
const W1AW_5_MAC: [u8; 6] = [0x02, 0x94, 0x21, 0x95, 0xD0, 0x00];
const G8BPQ_1_MAC: [u8; 6] = [0x02, 0x31, 0x3A, 0x66, 0xCE, 0xAF];
const EVERYONE: [u8; 6] = [0xFF; 6];

fn tapped(interface: config::Interface) -> config::Interface {
    config::Interface { tap: true, ..interface }
}

fn frame(destination: [u8; 6], source: [u8; 6], kind: u16, payload: &[u8]) -> Bytes {
    Bytes::from([&destination[..], &source, &kind.to_be_bytes(), payload].concat())
}

fn ethernet_arp(
    operation: Operation,
    sender: ([u8; 6], Ipv4Addr),
    target: (Option<[u8; 6]>, Ipv4Addr),
) -> Bytes {
    let packet = Packet {
        operation,
        sender_hardware: sender.0,
        sender: sender.1,
        target_hardware: target.0,
        target: target.1,
    };
    Bytes::from(crate::arp::encode_ethernet(&packet))
}

#[tokio::test]
async fn a_frame_to_a_stations_address_goes_as_a_ui_frame_and_a_broadcast_to_qst() {
    let (running, recorder) = attached(tapped(interface("KZ2X-7", "ax0", vhf()))).await;
    running.kernel.sends(frame(W1AW_5_MAC, KZ2X_7_MAC, 0x0800, &packet(W1AW_AT)));
    running.kernel.sends(frame(
        EVERYONE,
        KZ2X_7_MAC,
        0x0800,
        &packet(Ipv4Addr::new(44, 0, 0, 255)),
    ));
    let expected = vec![
        ui("W1AW-5", ClientPid::IP, packet(W1AW_AT)),
        ui("QST", ClientPid::IP, packet(Ipv4Addr::new(44, 0, 0, 255))),
    ];
    assert_eq!(sent(&recorder, 2).await, expected);
}

#[tokio::test]
async fn the_kernels_arp_goes_on_the_air_in_ax25s_form() {
    let (running, recorder) = attached(tapped(interface("KZ2X-7", "ax0", vhf()))).await;
    let asked = ethernet_arp(Operation::Request, (KZ2X_7_MAC, HERE), (None, W1AW_AT));
    running.kernel.sends(frame(EVERYONE, KZ2X_7_MAC, 0x0806, &asked));
    assert_eq!(
        sent(&recorder, 1).await,
        vec![ui("QST", ClientPid::ARP, arp(&request_for(W1AW_AT)))]
    );
}

#[tokio::test]
async fn the_kernels_arp_to_one_stations_address_goes_to_that_station() {
    let (running, recorder) = attached(tapped(interface("KZ2X-7", "ax0", vhf()))).await;
    let asked = ethernet_arp(Operation::Request, (KZ2X_7_MAC, HERE), (None, W1AW_AT));
    running.kernel.sends(frame(W1AW_5_MAC, KZ2X_7_MAC, 0x0806, &asked));
    assert_eq!(
        sent(&recorder, 1).await,
        vec![ui("W1AW-5", ClientPid::ARP, arp(&request_for(W1AW_AT)))]
    );
}

#[tokio::test]
async fn the_kernels_arp_to_an_address_of_no_station_is_unrouted() {
    let (running, recorder) = attached(tapped(interface("KZ2X-7", "ax0", vhf()))).await;
    let asked = ethernet_arp(Operation::Request, (KZ2X_7_MAC, HERE), (None, W1AW_AT));
    running.kernel.sends(frame([0x06, 0, 0, 0, 0, 9], KZ2X_7_MAC, 0x0806, &asked));
    counted(&running.handle, Counts { unrouted: 1, ..Counts::default() }).await;
    assert_eq!(recorder.sent(), vec![]);
}

#[tokio::test]
async fn the_kernels_arp_for_a_fixed_entry_is_answered_at_once() {
    let fixed = Ipv4Addr::new(44, 0, 0, 3);
    let configured = with_arp(interface("KZ2X-7", "ax0", vhf()), fixed, "G8BPQ-1");
    let (running, recorder) = attached(tapped(configured)).await;
    let asked = ethernet_arp(Operation::Request, (KZ2X_7_MAC, HERE), (None, fixed));
    running.kernel.sends(frame(EVERYONE, KZ2X_7_MAC, 0x0806, &asked));
    let told = ethernet_arp(Operation::Reply, (G8BPQ_1_MAC, fixed), (Some(KZ2X_7_MAC), HERE));
    assert_eq!(written(&running.kernel).await, vec![frame(KZ2X_7_MAC, G8BPQ_1_MAC, 0x0806, &told)]);
    assert_eq!(recorder.sent(), vec![]);
}

#[tokio::test]
async fn what_is_heard_comes_out_of_the_device_from_the_stations_address() {
    let (running, recorder) = attached(tapped(interface("KZ2X-7", "ax0", vhf()))).await;
    recorder.hears(0, heard("W1AW-5", "KZ2X-7", 0xCC, packet(HERE)));
    assert_eq!(
        written(&running.kernel).await,
        vec![frame(KZ2X_7_MAC, W1AW_5_MAC, 0x0800, &packet(HERE))]
    );
    let reply = Packet {
        operation: Operation::Reply,
        sender_hardware: id("W1AW-5"),
        sender: W1AW_AT,
        target_hardware: Some(id("KZ2X-7")),
        target: HERE,
    };
    recorder.hears(0, heard("W1AW-5", "KZ2X-7", 0xCD, arp(&reply)));
    let told = ethernet_arp(Operation::Reply, (W1AW_5_MAC, W1AW_AT), (Some(KZ2X_7_MAC), HERE));
    assert_eq!(written(&running.kernel).await, vec![frame(KZ2X_7_MAC, W1AW_5_MAC, 0x0806, &told)]);
    recorder.hears(1, heard("W1AW-5", "QST", 0xCC, packet(Ipv4Addr::new(44, 0, 0, 255))));
    let everyone = frame(EVERYONE, W1AW_5_MAC, 0x0800, &packet(Ipv4Addr::new(44, 0, 0, 255)));
    assert_eq!(written(&running.kernel).await, vec![everyone]);
}

const N6DRC_MAC: [u8; 6] = [0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00];
const NA1SS_MAC: [u8; 6] = [0x02, 0x57, 0xC4, 0x79, 0xB8, 0x00];
const W1AW_MAC: [u8; 6] = [0x02, 0x94, 0x21, 0x8F, 0xC0, 0x00];
const KZ2X_MAC: [u8; 6] = [0x02, 0x48, 0xED, 0x96, 0x00, 0x00];

async fn on_arngll_tapped(protocol: u32, largest_frame: u32) -> (Running, Recorder) {
    let (double, recorder) = Double::recording();
    recorder.ports_as(vec![uhf_carrying(protocol, largest_frame)]);
    let running = start_at(&serve_at(double).await, tapped(ar4()));
    until(|| (running.kernel.carriers().len() >= 2).then_some(())).await;
    (running, recorder)
}

#[tokio::test]
async fn an_ipv4_frame_to_a_stations_address_goes_acknowledged_over_arngll() {
    let (running, recorder) = on_arngll_tapped(4, 200).await;
    running.kernel.sends(frame(NA1SS_MAC, N6DRC_MAC, 0x0800, &packet(W1AW_AT)));
    let to = urf::arngll::wire::Destination::Station(ham("NA1SS"));
    assert_eq!(sent(&recorder, 1).await, vec![on_air(to, true, packet(W1AW_AT))]);
}

#[tokio::test]
async fn the_kernels_arp_goes_on_the_air_in_arnglls_form_and_the_answer_comes_back() {
    let (running, recorder) = on_arngll_tapped(4, 200).await;
    let asked = ethernet_arp(Operation::Request, (N6DRC_MAC, HERE), (None, W1AW_AT));
    running.kernel.sends(frame(EVERYONE, N6DRC_MAC, 0x0806, &asked));
    let request = Packet {
        operation: Operation::Request,
        sender_hardware: ham("N6DRC"),
        sender: HERE,
        target_hardware: None,
        target: W1AW_AT,
    };
    let on_the_air = Bytes::from(crate::arp::encode_arngll(&request));
    let everyone = urf::arngll::wire::Destination::AllStations;
    assert_eq!(sent(&recorder, 1).await, vec![on_air(everyone, false, on_the_air)]);
    let reply = Packet {
        operation: Operation::Reply,
        sender_hardware: ham("NA1SS"),
        sender: W1AW_AT,
        target_hardware: Some(ham("N6DRC")),
        target: HERE,
    };
    recorder.arngll_hears(0, heard_on_arngll(Bytes::from(crate::arp::encode_arngll(&reply))));
    let told = ethernet_arp(Operation::Reply, (NA1SS_MAC, W1AW_AT), (Some(N6DRC_MAC), HERE));
    assert_eq!(written(&running.kernel).await, vec![frame(N6DRC_MAC, NA1SS_MAC, 0x0806, &told)]);
}

#[tokio::test]
async fn the_kernels_arp_to_one_stations_address_goes_acknowledged_over_arngll() {
    let (running, recorder) = on_arngll_tapped(4, 200).await;
    let asked = ethernet_arp(Operation::Request, (N6DRC_MAC, HERE), (None, W1AW_AT));
    running.kernel.sends(frame(NA1SS_MAC, N6DRC_MAC, 0x0806, &asked));
    let request = Packet {
        operation: Operation::Request,
        sender_hardware: ham("N6DRC"),
        sender: HERE,
        target_hardware: None,
        target: W1AW_AT,
    };
    let on_the_air = Bytes::from(crate::arp::encode_arngll(&request));
    let to = urf::arngll::wire::Destination::Station(ham("NA1SS"));
    assert_eq!(sent(&recorder, 1).await, vec![on_air(to, true, on_the_air)]);
}

#[tokio::test]
async fn an_ipv4_packet_heard_over_arngll_comes_out_from_its_station() {
    let (running, recorder) = on_arngll_tapped(4, 200).await;
    recorder.arngll_hears(0, heard_on_arngll(packet(HERE)));
    assert_eq!(
        written(&running.kernel).await,
        vec![frame(N6DRC_MAC, NA1SS_MAC, 0x0800, &packet(HERE))]
    );
}

#[tokio::test]
async fn the_kernels_solicitation_goes_on_the_air_with_the_stations_option() {
    use crate::ip::nd::{Message, Solicitation};
    let (running, recorder) =
        on_arngll6_as(uhf_carrying(5, 1500), tapped(ar6_as(config::Encapsulation::Plain)), None)
            .await;
    let group: Ipv6Addr = "ff02::1:ff00:9".parse().unwrap();
    let ethernet = crate::ip::nd::write(
        here6(),
        group,
        &Message::Solicitation(Solicitation { target: w1aw6(), link: None }),
    );
    let option =
        [1, 1, KZ2X_MAC[0], KZ2X_MAC[1], KZ2X_MAC[2], KZ2X_MAC[3], KZ2X_MAC[4], KZ2X_MAC[5]];
    let mut kernels = ethernet.clone();
    kernels.extend_from_slice(&option);
    kernels[5] += 8;
    let sum = crate::ip::ipv6::upper_checksum(here6(), group, 58, &{
        let mut message = kernels[40..].to_vec();
        message[2..4].fill(0);
        message
    });
    kernels[42..44].copy_from_slice(&sum.to_be_bytes());
    running.running.kernel.sends(frame([0x33, 0x33, 0xFF, 0, 0, 9], KZ2X_MAC, 0x86DD, &kernels));
    let asking = Message::Solicitation(Solicitation { target: w1aw6(), link: Some(ham("KZ2X")) });
    let on_the_air = Bytes::from(crate::ip::nd::write(here6(), group, &asking));
    let to =
        urf::arngll::wire::Destination::Group(urf::arngll::Group::Ipv6([0, 0, 1, 0xFF, 0, 0, 9]));
    assert_eq!(sent(&recorder, 1).await, vec![on_air6(to, false, on_the_air)]);
}

#[tokio::test]
async fn an_advertisement_heard_comes_out_with_the_stations_ethernet_address() {
    use crate::ip::nd::{Advertisement, Message};
    let (running, recorder) =
        on_arngll6_as(uhf_carrying(5, 1500), tapped(ar6_as(config::Encapsulation::Plain)), None)
            .await;
    let told = |link| {
        Message::Advertisement(Advertisement {
            target: w1aw6(),
            router: false,
            solicited: true,
            overrides: true,
            link,
        })
    };
    let on_the_air = crate::ip::nd::write(w1aw6(), here6(), &told(Some(ham("W1AW"))));
    recorder.arngll_hears(0, heard6("W1AW", Bytes::from(on_the_air)));
    let mut kernels = crate::ip::nd::write(w1aw6(), here6(), &told(None));
    kernels.extend_from_slice(&[
        2,
        1,
        W1AW_MAC[0],
        W1AW_MAC[1],
        W1AW_MAC[2],
        W1AW_MAC[3],
        W1AW_MAC[4],
        W1AW_MAC[5],
    ]);
    kernels[5] += 8;
    let sum = crate::ip::ipv6::upper_checksum(w1aw6(), here6(), 58, &{
        let mut message = kernels[40..].to_vec();
        message[2..4].fill(0);
        message
    });
    kernels[42..44].copy_from_slice(&sum.to_be_bytes());
    assert_eq!(
        written(&running.running.kernel).await,
        vec![frame(KZ2X_MAC, W1AW_MAC, 0x86DD, &kernels)]
    );
}

#[tokio::test]
async fn an_ipv6_frame_to_a_stations_address_goes_acknowledged_under_protocol_5() {
    let (running, recorder) =
        on_arngll6_as(uhf_carrying(5, 1500), tapped(ar6_as(config::Encapsulation::Plain)), None)
            .await;
    running.running.kernel.sends(frame(N6DRC_MAC, KZ2X_MAC, 0x86DD, &echo6(n6drc6())));
    let to = urf::arngll::wire::Destination::Station(ham("N6DRC"));
    assert_eq!(sent(&recorder, 1).await, vec![on_air6(to, true, echo6(n6drc6()))]);
}

const N7LEM_MAC: [u8; 6] = [0x02, 0x5C, 0xDC, 0x21, 0x48, 0x00];
const K1ABC_4_MAC: [u8; 6] = [0xC2, 0x49, 0x21, 0x0D, 0x1E, 0xC1];

#[tokio::test]
async fn a_netrom_interface_in_tap_mode_answers_for_its_hosts_and_carries_to_their_nodes() {
    let (running, recorder) = attached(tapped(nr0())).await;
    let asked = ethernet_arp(Operation::Request, (N7LEM_MAC, HERE), (None, HOST));
    running.kernel.sends(frame(EVERYONE, N7LEM_MAC, 0x0806, &asked));
    let told = ethernet_arp(Operation::Reply, (K1ABC_4_MAC, HOST), (Some(N7LEM_MAC), HERE));
    assert_eq!(written(&running.kernel).await, vec![frame(N7LEM_MAC, K1ABC_4_MAC, 0x0806, &told)]);
    running.kernel.sends(frame(K1ABC_4_MAC, N7LEM_MAC, 0x0800, &packet(HOST)));
    assert_eq!(sent(&recorder, 1).await, vec![datagram_to("K1ABC-4", packet(HOST))]);
    let heard = urf::netrom::wire::Received {
        at: jiff::Timestamp::UNIX_EPOCH,
        source: id("K1ABC-4"),
        destination: id("N7LEM"),
        family: urf::netrom::wire::ClientFamily::IP,
        info: packet(HERE),
    };
    recorder.netrom_hears(0, heard);
    assert_eq!(
        written(&running.kernel).await,
        vec![frame(N7LEM_MAC, K1ABC_4_MAC, 0x0800, &packet(HERE))]
    );
}

#[tokio::test]
async fn the_kernels_arp_for_an_address_that_is_no_host_goes_unanswered() {
    let (running, recorder) = attached(tapped(nr0())).await;
    let asked =
        ethernet_arp(Operation::Request, (N7LEM_MAC, HERE), (None, Ipv4Addr::new(44, 0, 1, 77)));
    running.kernel.sends(frame(EVERYONE, N7LEM_MAC, 0x0806, &asked));
    running.kernel.sends(frame(K1ABC_4_MAC, N7LEM_MAC, 0x0800, &packet(HOST)));
    assert_eq!(sent(&recorder, 1).await, vec![datagram_to("K1ABC-4", packet(HOST))]);
    assert_eq!(running.kernel.received(), Vec::<Bytes>::new());
    counted(&running.handle, Counts { unrouted: 1, ..Counts::default() }).await;
}

#[tokio::test]
async fn the_kernels_arp_for_an_address_that_is_no_rose_host_goes_unanswered() {
    let (running, _recorder) = attached(tapped(rs0())).await;
    let own = [0x06, 0, 0, 0, 0, 1];
    let asked = ethernet_arp(Operation::Request, (own, HERE), (None, Ipv4Addr::new(44, 0, 2, 77)));
    running.kernel.sends(frame(EVERYONE, own, 0x0806, &asked));
    counted(&running.handle, Counts { unrouted: 1, ..Counts::default() }).await;
    assert_eq!(running.kernel.received(), Vec::<Bytes>::new());
}

#[tokio::test]
async fn a_rose_interface_in_tap_mode_answers_for_its_hosts_and_calls_their_stations() {
    let (running, recorder) = attached(tapped(rs0())).await;
    recorder.rose_circuits_as(Some(rose_established()));
    let own = [0x06, 0, 0, 0, 0, 1];
    let host = [0x06, 0, 0, 0, 0, 2];
    let asked = ethernet_arp(Operation::Request, (own, HERE), (None, ROSE_HOST));
    running.kernel.sends(frame(EVERYONE, own, 0x0806, &asked));
    let told = ethernet_arp(Operation::Reply, (host, ROSE_HOST), (Some(own), HERE));
    assert_eq!(written(&running.kernel).await, vec![frame(own, host, 0x0806, &told)]);
    running.kernel.sends(frame(host, own, 0x0800, &packet(ROSE_HOST)));
    until(|| (recorder.rose_connects().len() == 1).then_some(())).await;
    until(|| (recorder.written(0) == [packet(ROSE_HOST)]).then_some(())).await;
}

#[tokio::test]
async fn a_failed_call_in_tap_mode_writes_nothing_and_is_counted() {
    let vc = in_vc_mode(interface("KZ2X-7", "ax0", vhf()));
    let (running, recorder) = attached(tapped(vc)).await;
    recorder.circuits_as(None);
    running.kernel.sends(frame(W1AW_5_MAC, KZ2X_7_MAC, 0x0800, &packet(W1AW_AT)));
    counted(&running.handle, Counts { unreachable: 1, ..Counts::default() }).await;
    assert_eq!(running.kernel.received(), Vec::<Bytes>::new());
}

#[tokio::test]
async fn a_cleared_rose_call_in_tap_mode_writes_nothing_and_is_counted() {
    let (running, recorder) = attached(tapped(rs0())).await;
    recorder.rose_circuits_as(None);
    let own = [0x06, 0, 0, 0, 0, 1];
    let host = [0x06, 0, 0, 0, 0, 2];
    let asked = ethernet_arp(Operation::Request, (own, HERE), (None, ROSE_HOST));
    running.kernel.sends(frame(EVERYONE, own, 0x0806, &asked));
    assert_eq!(written(&running.kernel).await.len(), 1);
    running.kernel.sends(frame(host, own, 0x0800, &packet(ROSE_HOST)));
    counted(&running.handle, Counts { unreachable: 1, ..Counts::default() }).await;
    assert_eq!(running.kernel.received(), Vec::<Bytes>::new());
}

#[tokio::test]
async fn a_node_with_no_route_in_tap_mode_writes_nothing_and_is_counted() {
    let (running, recorder) = attached(tapped(nr0())).await;
    recorder.no_route_to(vec![id("K1ABC-4")]);
    running.kernel.sends(frame(K1ABC_4_MAC, N7LEM_MAC, 0x0800, &packet(HOST)));
    counted(&running.handle, Counts { unreachable: 1, ..Counts::default() }).await;
    assert_eq!(running.kernel.received(), Vec::<Bytes>::new());
}

#[tokio::test]
async fn an_unacknowledged_packet_in_tap_mode_writes_nothing_and_is_counted() {
    let (running, recorder) = on_arngll_tapped(4, 200).await;
    recorder.acknowledges(false);
    running.kernel.sends(frame(NA1SS_MAC, N6DRC_MAC, 0x0800, &packet(W1AW_AT)));
    counted(&running.handle, Counts { unreachable: 1, ..Counts::default() }).await;
    assert_eq!(running.kernel.received(), Vec::<Bytes>::new());
}

async fn pacing(interface: config::Interface) -> (Handle, Paced, Arc<Kernel>) {
    let (double, _recorder) = Double::recording();
    let address = serve_at(double).await;
    let (device, kernel) = Memory::new();
    let (paced, kernel) = (Paced::default(), Arc::new(kernel));
    let parts = Parts {
        device,
        kernel: Pacing(paced.clone(), kernel.clone()),
        changes: Unchanging,
        clock: Stepped::new(),
    };
    (start(interface, urf::dial::dial_lazy(&address), parts), paced, kernel)
}

#[tokio::test]
async fn a_tap_device_has_the_neighbor_times_of_the_version_it_carries_set() {
    let (_handle, paced, _kernel) = pacing(tapped(interface("KZ2X-7", "ax0", vhf()))).await;
    until(|| (!paced.lock().unwrap().is_empty()).then_some(())).await;
    assert_eq!(*paced.lock().unwrap(), [(fib::Family::Ipv4, None)]);
}

#[tokio::test]
async fn an_ipv6_tap_devices_neighbor_times_are_set_once_its_mtu_admits_ipv6() {
    let (_handle, paced, _kernel) = pacing(tapped(ar6())).await;
    until(|| (!paced.lock().unwrap().is_empty()).then_some(())).await;
    assert_eq!(*paced.lock().unwrap(), [(fib::Family::Ipv6, Some(1280))]);
}

#[tokio::test]
async fn a_tun_device_has_no_neighbor_times_set() {
    let (_handle, paced, kernel) = pacing(interface("KZ2X-7", "ax0", vhf())).await;
    until(|| (kernel.carrier() == Some(true)).then_some(())).await;
    assert_eq!(*paced.lock().unwrap(), []);
}
