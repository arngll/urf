// SPDX-License-Identifier: ISC

use std::io::{IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::Duration;

use bytes::Bytes;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, SocketAddrUnix, sockopt,
};

use crate::pair::Message;

const LONGEST: usize = 4096;
const PATIENCE: Duration = Duration::from_secs(5);

pub(crate) fn patient(socket: impl AsFd) {
    sockopt::set_socket_timeout(&socket, sockopt::Timeout::Recv, Some(PATIENCE)).unwrap();
}

pub(crate) fn send(socket: impl AsFd, data: &[u8], attached: Option<BorrowedFd<'_>>) {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    let attached = attached.as_slice();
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

pub(crate) fn pipe() -> (OwnedFd, OwnedFd) {
    rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap()
}
