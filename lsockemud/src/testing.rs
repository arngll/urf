// SPDX-License-Identifier: ISC

use std::io::{IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, SocketAddrUnix, sockopt,
};

use crate::config::Config;
use crate::interfaces::Interfaces;

const LONGEST: usize = 4096;
pub(crate) const PATIENCE: Duration = Duration::from_secs(5);
const GLANCE: Duration = Duration::from_millis(5);

#[derive(Debug)]
pub(crate) struct Message {
    pub(crate) data: Bytes,
    pub(crate) attached: Option<OwnedFd>,
}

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

pub(crate) fn interfaces() -> Interfaces {
    Interfaces::new(Config::parse(CONFIG).unwrap().interfaces)
}

pub(crate) fn set_receive_timeout(socket: impl AsFd) {
    sockopt::set_socket_timeout(&socket, sockopt::Timeout::Recv, Some(PATIENCE)).unwrap();
}

pub(crate) fn send(socket: impl AsFd, data: &[u8], attached: Option<BorrowedFd<'_>>) {
    send_attaching(socket, data, attached.as_slice());
}

pub(crate) fn send_attaching(socket: impl AsFd, data: &[u8], attached: &[BorrowedFd<'_>]) {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !attached.is_empty() {
        assert!(control.push(SendAncillaryMessage::ScmRights(attached)));
    }
    rustix::net::sendmsg(socket, &[IoSlice::new(data)], &mut control, SendFlags::empty()).unwrap();
}

pub(crate) fn receive(socket: impl AsFd) -> Message {
    let mut data = vec![0; LONGEST];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut buffers = [IoSliceMut::new(&mut data)];
    let received =
        rustix::net::recvmsg(socket, &mut buffers, &mut control, RecvFlags::CMSG_CLOEXEC).unwrap();
    let attached = control.drain().find_map(|message| match message {
        RecvAncillaryMessage::ScmRights(mut descriptors) => descriptors.next(),
        _ => None,
    });
    data.truncate(received.bytes);
    Message { data: Bytes::from(data), attached }
}

pub(crate) fn name_of(socket: impl AsFd) -> Vec<u8> {
    let address = rustix::net::getsockname(socket).unwrap();
    let address = SocketAddrUnix::try_from(address).unwrap();
    address.abstract_name().unwrap_or_default().to_vec()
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
