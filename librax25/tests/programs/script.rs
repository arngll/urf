// SPDX-License-Identifier: ISC

use std::fs::File;
use std::io::{IoSlice, IoSliceMut, Seek, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rax25_wire::{Family, Interrupted, Kind, Name, Reply, Request};
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::fs::MemfdFlags;
use rustix::io::Errno;
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, SocketAddrUnix, SocketFlags, SocketType, sockopt,
};
use tempfile::TempDir;

const LONGEST: usize = 65_536;
const PATIENCE: Duration = Duration::from_secs(15);
const BACKLOG: i32 = 8;

pub struct Lsockemud {
    _directory: TempDir,
    path: PathBuf,
    listener: OwnedFd,
}

pub struct Asked {
    connection: OwnedFd,
    attached: Option<OwnedFd>,
}

pub struct Socket {
    pub program: OwnedFd,
    pub name: String,
    ours: OwnedFd,
}

fn patient(socket: impl AsFd) {
    sockopt::set_socket_timeout(&socket, sockopt::Timeout::Recv, Some(PATIENCE)).unwrap();
}

fn unix() -> OwnedFd {
    rustix::net::socket_with(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)
        .unwrap()
}

fn name_of(socket: impl AsFd) -> String {
    let address = SocketAddrUnix::try_from(rustix::net::getsockname(socket).unwrap()).unwrap();
    String::from_utf8(address.abstract_name().unwrap_or_default().to_vec()).unwrap()
}

impl Lsockemud {
    pub fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("lsockemud.sock");
        let listener = unix();
        rustix::net::bind(&listener, &SocketAddrUnix::new(&path).unwrap()).unwrap();
        rustix::net::listen(&listener, BACKLOG).unwrap();
        patient(&listener);
        Self { _directory: directory, path, listener }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn accepting_no_more(&self) -> Vec<OwnedFd> {
        (0..=BACKLOG)
            .map(|_| {
                let waiting = unix();
                rustix::net::connect(&waiting, &SocketAddrUnix::new(&self.path).unwrap()).unwrap();
                waiting
            })
            .collect()
    }

    pub fn accepting_again(&self, waiting: Vec<OwnedFd>) {
        for _ in waiting {
            rustix::net::accept(&self.listener).unwrap();
        }
    }

    pub fn asked(&self, expected: Request) -> Asked {
        let wanted = format!("{expected:?}");
        self.received(&wanted, move |request| assert_eq!(request, expected))
    }

    pub fn asked_an_empty_read(&self, peeked: bool) -> Asked {
        self.received("an empty read", |request| {
            let Request::EmptyRead { peeked: asked_peeked, .. } = request else {
                panic!("asked {request:?} where an empty read was wanted");
            };
            assert_eq!(asked_peeked, peeked);
        })
    }

    fn received(&self, wanted: &str, check: impl FnOnce(Request)) -> Asked {
        let connection = rustix::net::accept_with(&self.listener, SocketFlags::CLOEXEC)
            .unwrap_or_else(|errno| panic!("waiting for {wanted}: {errno}"));
        patient(&connection);
        let mut data = vec![0; LONGEST];
        let mut space =
            [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1), ScmCredentials(1))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let mut buffers = [IoSliceMut::new(&mut data)];
        let received =
            rustix::net::recvmsg(&connection, &mut buffers, &mut control, RecvFlags::CMSG_CLOEXEC)
                .unwrap();
        let attached = control.drain().find_map(|message| match message {
            RecvAncillaryMessage::ScmRights(mut descriptors) => descriptors.next(),
            _ => None,
        });
        check(Request::read(&data[..received.bytes]).unwrap());
        Asked { connection, attached }
    }

    pub fn until_connected(&self) {
        let mut ready = [PollFd::new(&self.listener, PollFlags::IN)];
        let patience = Timespec::try_from(PATIENCE).unwrap();
        rustix::event::poll(&mut ready, Some(&patience)).unwrap();
        assert!(ready[0].revents().contains(PollFlags::IN), "no program connected");
    }

    pub fn heard_nothing_for(&self, wait: Duration) {
        let mut ready = [PollFd::new(&self.listener, PollFlags::IN)];
        rustix::event::poll(&mut ready, Some(&Timespec::try_from(wait).unwrap())).unwrap();
        assert!(!ready[0].revents().contains(PollFlags::IN), "a program connected");
    }

    pub fn heard_nothing(&self) {
        rustix::io::ioctl_fionbio(&self.listener, true).unwrap();
        let heard = rustix::net::accept(&self.listener).map(|_| "a connection");
        assert_eq!(heard, Err(Errno::AGAIN));
    }
}

impl Asked {
    pub fn alone(self) -> Self {
        assert!(self.attached.is_none(), "a descriptor attached to a request about no socket");
        self
    }

    pub fn about(self, name: &str) -> Self {
        let attached = self.attached.as_ref().expect("the socket attached");
        assert_eq!(name_of(attached), name);
        self
    }

    pub fn reply(self, reply: &Reply) {
        self.send(reply, None);
    }

    pub fn still_open_after(self, wait: Duration) -> Self {
        let mut ready = [PollFd::new(&self.connection, PollFlags::IN)];
        rustix::event::poll(&mut ready, Some(&Timespec::try_from(wait).unwrap())).unwrap();
        assert!(
            ready[0].revents().is_empty(),
            "the program sent or closed: {:?}",
            ready[0].revents()
        );
        self
    }

    pub fn interrupted(self) -> Self {
        let mut data = [0; 16];
        let received = rustix::net::recv(&self.connection, &mut data, RecvFlags::empty()).unwrap();
        assert_eq!(Interrupted::read(&data[..received.0]), Ok(Interrupted));
        self
    }

    pub fn replied(self, reply: &Reply) -> Self {
        self.send(reply, None);
        self
    }

    pub fn closed_by_the_program(self) {
        let mut data = [0; 1];
        let received = rustix::net::recv(&self.connection, &mut data, RecvFlags::empty()).unwrap();
        assert_eq!(received.0, 0, "the program sent more after its request");
    }

    pub fn attaching(self, reply: &Reply, attached: impl AsFd) {
        self.send(reply, Some(attached.as_fd()));
    }

    fn send(&self, reply: &Reply, attached: Option<BorrowedFd<'_>>) {
        send(self.connection.as_fd(), &reply.write(), attached);
    }
}

fn send(socket: BorrowedFd<'_>, message: &[u8], attached: Option<BorrowedFd<'_>>) {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    let attached = attached.as_slice();
    if !attached.is_empty() {
        assert!(control.push(SendAncillaryMessage::ScmRights(attached)));
    }
    rustix::net::sendmsg(socket, &[IoSlice::new(message)], &mut control, SendFlags::NOSIGNAL)
        .unwrap();
}

impl Socket {
    pub fn new(family: Family, kind: Kind) -> Self {
        let (ours, program) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        let cookie = sockopt::socket_cookie(&program).unwrap();
        let name = Name { family, kind, cookie }.to_string();
        let address = SocketAddrUnix::new_abstract_name(name.as_bytes()).unwrap();
        rustix::net::bind(&program, &address).unwrap();
        Self { program, name, ours }
    }

    pub fn writable(&self) -> bool {
        let mut ready = [PollFd::new(&self.program, PollFlags::OUT)];
        rustix::event::poll(&mut ready, Some(&Timespec::default())).unwrap();
        ready[0].revents().contains(PollFlags::OUT)
    }

    pub fn offer(&self, caller: &[u8], accepted: Option<BorrowedFd<'_>>) {
        send(self.ours.as_fd(), caller, accepted);
    }

    pub fn waiting(&self) -> Vec<Vec<u8>> {
        let mut waiting = Vec::new();
        let mut message = vec![0; LONGEST];
        while let Ok(received) = rustix::net::recv(&self.ours, &mut message, RecvFlags::DONTWAIT) {
            waiting.push(message[..received.0].to_vec());
        }
        waiting
    }
}

pub fn text(content: &str) -> OwnedFd {
    let mut file = File::from(rustix::fs::memfd_create("text", MemfdFlags::CLOEXEC).unwrap());
    file.write_all(content.as_bytes()).unwrap();
    file.rewind().unwrap();
    file.into()
}
