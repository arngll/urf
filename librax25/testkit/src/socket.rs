// SPDX-License-Identifier: ISC

use std::fs::File;
use std::io::{IoSlice, IoSliceMut, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::Duration;

use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, SocketAddrUnix, sockopt,
};

pub(crate) const LONGEST: usize = 65_536;
pub const PATIENCE: Duration = Duration::from_secs(15);

#[derive(Debug)]
pub struct Message {
    pub data: Vec<u8>,
    pub attached: Option<OwnedFd>,
}

#[derive(Debug)]
pub struct Received {
    pub data: Vec<u8>,
    pub attached: Vec<OwnedFd>,
}

pub fn set_receive_timeout(socket: impl AsFd) {
    sockopt::set_socket_timeout(&socket, sockopt::Timeout::Recv, Some(PATIENCE)).unwrap();
}

pub fn name_of(socket: impl AsFd) -> String {
    let address = SocketAddrUnix::try_from(rustix::net::getsockname(socket).unwrap()).unwrap();
    String::from_utf8(address.abstract_name().unwrap_or_default().to_vec()).unwrap()
}

pub fn send(socket: impl AsFd, data: &[u8], attached: Option<BorrowedFd<'_>>) {
    send_attaching(socket, data, attached.as_slice());
}

pub fn send_attaching(socket: impl AsFd, data: &[u8], attached: &[BorrowedFd<'_>]) {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !attached.is_empty() {
        assert!(control.push(SendAncillaryMessage::ScmRights(attached)));
    }
    rustix::net::sendmsg(socket, &[IoSlice::new(data)], &mut control, SendFlags::NOSIGNAL).unwrap();
}

pub fn receive(socket: impl AsFd) -> Message {
    let Received { data, attached } = receive_up_to(socket, LONGEST);
    Message { data, attached: attached.into_iter().next() }
}

pub fn accept(listener: impl AsFd) -> Message {
    let Received { attached, .. } = receive_up_to(listener, LONGEST);
    let [socket, address] = <[OwnedFd; 2]>::try_from(attached).unwrap();
    let mut caller = Vec::new();
    File::from(address).read_to_end(&mut caller).unwrap();
    Message { data: caller, attached: Some(socket) }
}

pub fn receive_up_to(socket: impl AsFd, longest: usize) -> Received {
    let mut data = vec![0; longest];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2), ScmCredentials(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut buffers = [IoSliceMut::new(&mut data)];
    let received =
        rustix::net::recvmsg(socket, &mut buffers, &mut control, RecvFlags::CMSG_CLOEXEC).unwrap();
    let mut attached = Vec::new();
    for message in control.drain() {
        if let RecvAncillaryMessage::ScmRights(descriptors) = message {
            attached.extend(descriptors);
        }
    }
    data.truncate(received.bytes);
    Received { data, attached }
}
