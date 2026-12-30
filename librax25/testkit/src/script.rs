// SPDX-License-Identifier: ISC

use std::fs::File;
use std::io::{Seek, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rax25_wire::{Family, Interrupted, Kind, Name, Reply, Request};
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::fs::MemfdFlags;
use rustix::io::Errno;
use rustix::net::{AddressFamily, RecvFlags, SocketAddrUnix, SocketFlags, SocketType, sockopt};
use tempfile::TempDir;

use crate::socket::{
    LONGEST, Message, PATIENCE, name_of, receive, send, send_attaching, set_receive_timeout,
};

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

fn unix() -> OwnedFd {
    rustix::net::socket_with(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)
        .unwrap()
}

impl Lsockemud {
    pub fn listen() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("lsockemud.sock");
        let listener = unix();
        rustix::net::bind(&listener, &SocketAddrUnix::new(&path).unwrap()).unwrap();
        rustix::net::listen(&listener, BACKLOG).unwrap();
        set_receive_timeout(&listener);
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
        set_receive_timeout(&connection);
        let Message { data, attached } = receive(&connection);
        check(Request::read(&data).unwrap());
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
    #[must_use]
    pub fn alone(self) -> Self {
        assert!(self.attached.is_none(), "a descriptor attached to a request about no socket");
        self
    }

    #[must_use]
    pub fn about(self, name: &str) -> Self {
        let attached = self.attached.as_ref().expect("the socket attached");
        assert_eq!(name_of(attached), name);
        self
    }

    pub fn reply(self, reply: &Reply) {
        self.send(reply, None);
    }

    #[must_use]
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

    #[must_use]
    pub fn interrupted(self) -> Self {
        let mut data = [0; 16];
        let received = rustix::net::recv(&self.connection, &mut data, RecvFlags::empty()).unwrap();
        assert_eq!(Interrupted::read(&data[..received.0]), Ok(Interrupted));
        self
    }

    #[must_use]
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
        send(&self.connection, &reply.write(), attached);
    }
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

    pub fn offer(&self, message: &[u8]) {
        send(&self.ours, message, None);
    }

    pub fn offer_call(&self, call: impl AsFd, caller: &[u8]) {
        send_attaching(&self.ours, &[0], &[call.as_fd(), file(caller).as_fd()]);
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
    file(content.as_bytes())
}

fn file(content: &[u8]) -> OwnedFd {
    let mut file = File::from(rustix::fs::memfd_create("content", MemfdFlags::CLOEXEC).unwrap());
    file.write_all(content).unwrap();
    file.rewind().unwrap();
    file.into()
}
