// SPDX-License-Identifier: ISC

use std::io::{IoSlice, IoSliceMut};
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
    let mut data = vec![0; LONGEST];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1), ScmCredentials(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut buffers = [IoSliceMut::new(&mut data)];
    let received =
        rustix::net::recvmsg(socket, &mut buffers, &mut control, RecvFlags::CMSG_CLOEXEC).unwrap();
    let attached = control.drain().find_map(|message| match message {
        RecvAncillaryMessage::ScmRights(mut descriptors) => descriptors.next(),
        _ => None,
    });
    data.truncate(received.bytes);
    Message { data, attached }
}
