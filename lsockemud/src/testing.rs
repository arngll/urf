// SPDX-License-Identifier: ISC

use std::os::fd::OwnedFd;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
use rax25_testkit::socket::PATIENCE;
use urf::types::rose;
use urf::types::station::testing::id;
use urf::wire::netrom;
use urf::wire::rose::Node;
use urf::wire::station::Identity;

use crate::config::Config;
use crate::interfaces::Interfaces;

pub(crate) mod addresses;
pub(crate) mod calls;
pub(crate) mod seqpacket;

use addresses::{G4KLX, N0CALL};

const GLANCE: Duration = Duration::from_millis(5);

const CONFIG: &str = r#"daemon { address unix "/run/packetd/sessions.sock"; }
interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
interface "rose0" { rose { address "3100123456"; }; }
interface "ax1" { ax25 { port "hf"; id "KZ2X-2"; }; }
"#;

pub(crate) fn sockaddr_ax25(call: [u8; 7], count: i32, slots: &[[u8; 7]]) -> Vec<u8> {
    let mut octets = [&[0x03, 0x00][..], &call, &[0, 0, 0], &count.to_le_bytes()].concat();
    octets.extend(slots.iter().flatten());
    octets.resize(72, 0);
    octets
}

pub(crate) fn sockaddr_netrom(call: [u8; 7], count: i32, slots: &[[u8; 7]]) -> Vec<u8> {
    let mut octets = sockaddr_ax25(call, count, slots);
    octets[0] = 0x06;
    octets
}

pub(crate) fn short_sockaddr_ax25(call: [u8; 7]) -> Vec<u8> {
    [&[0x03, 0x00][..], &call, &[0, 0, 0], &[0, 0, 0, 0]].concat()
}

pub(crate) fn short_sockaddr_netrom(call: [u8; 7]) -> Vec<u8> {
    [&[0x06, 0x00][..], &call, &[0, 0, 0], &[0, 0, 0, 0]].concat()
}

pub(crate) fn to_n0call() -> Vec<u8> {
    sockaddr_ax25(N0CALL, 1, &[G4KLX])
}

pub(crate) fn interfaces() -> Interfaces {
    configured(CONFIG)
}

pub(crate) fn identity() -> Identity {
    let netrom =
        netrom::Node { address: id("KZ2X"), alias: None, own_addresses: [id("KZ2X-2")].into() };
    let rose = Node {
        ax25: id("KZ2X"),
        address: rose::Address::parse_str("3100123456").unwrap(),
        coverage: Vec::new(),
        far_ends: Default::default(),
    };
    Identity { netrom: Some(netrom), rose: Some(rose), arngll: None, ports: Vec::new() }
}

pub(crate) fn configured(config: &str) -> Interfaces {
    Interfaces::new(Config::parse(config).unwrap().interfaces)
}

pub(crate) async fn until<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let checking = async {
        loop {
            if let Some(found) = check() {
                return found;
            }
            tokio::time::sleep(GLANCE).await;
        }
    };
    tokio::time::timeout(PATIENCE, checking).await.unwrap()
}

pub(crate) fn pipe() -> (OwnedFd, OwnedFd) {
    rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap()
}

pub(crate) fn bind_request(callsign: &str, ssid: u32, ports: &[&str]) -> v1::BindRequest {
    ax25_bind_request(ax25_name(callsign, ssid, ports))
}

pub(crate) fn digipeater_bind_request(
    callsign: &str,
    ssid: u32,
    ports: &[&str],
) -> v1::BindRequest {
    ax25_bind_request(v1::ax25::Name { digipeater: true, ..ax25_name(callsign, ssid, ports) })
}

fn ax25_name(callsign: &str, ssid: u32, ports: &[&str]) -> v1::ax25::Name {
    v1::ax25::Name {
        station: Some(v1::ax25::Pattern { callsign: callsign.to_owned(), ssid: Some(ssid) }),
        ports: ports.iter().map(|&port| port.to_owned()).collect(),
        pids: Vec::new(),
        peers: Vec::new(),
        digipeater: false,
    }
}

fn ax25_bind_request(name: v1::ax25::Name) -> v1::BindRequest {
    let bind = v1::ax25::Bind { name: Some(name), backlog: None, answer_time: None };
    v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Ax25(bind)) }
}

pub(crate) fn close_request(descriptor: &'static [u8]) -> v1::CloseRequest {
    let endpoint = v1::ax25::Endpoint { descriptor: Bytes::from_static(descriptor) };
    v1::CloseRequest { endpoint: Some(v1::close_request::Endpoint::Ax25(endpoint)) }
}
