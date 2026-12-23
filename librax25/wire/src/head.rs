// SPDX-License-Identifier: ISC

use crate::{Monotonic, VERSION};

const LONGEST: usize = 14;

pub(crate) const SOCKET: u8 = 1;
pub(crate) const BIND: u8 = 2;
pub(crate) const CONNECT: u8 = 3;
pub(crate) const FILLED: u8 = 4;
pub(crate) const LISTEN: u8 = 5;
pub(crate) const GET_SOCK_NAME: u8 = 6;
pub(crate) const GET_PEER_NAME: u8 = 7;
pub(crate) const SET_SOCK_OPT: u8 = 8;
pub(crate) const GET_SOCK_OPT: u8 = 9;
pub(crate) const IOCTL: u8 = 10;
pub(crate) const SHUTDOWN: u8 = 11;
pub(crate) const SEND_TO: u8 = 12;
pub(crate) const OPEN: u8 = 13;
pub(crate) const INTERFACE: u8 = 14;
pub(crate) const EMPTY_READ: u8 = 15;
pub(crate) const INTERRUPTED: u8 = 16;
pub(crate) const GIVE_BACK: u8 = 17;
pub(crate) const SET_ERROR: u8 = 18;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    octets: [u8; LONGEST],
    length: usize,
}

impl Head {
    pub(crate) fn new(operation: u8) -> Self {
        Self { octets: [0; LONGEST], length: 0 }.with([VERSION, operation])
    }

    pub(crate) fn with<const N: usize>(mut self, field: [u8; N]) -> Self {
        self.octets[self.length..][..N].copy_from_slice(&field);
        self.length += N;
        self
    }

    pub fn octets(&self) -> &[u8] {
        &self.octets[..self.length]
    }

    pub(crate) fn followed_by(&self, rest: &[u8]) -> Vec<u8> {
        [self.octets(), rest].concat()
    }

    pub fn socket(domain: i32, kind: i32, protocol: i32) -> Self {
        Self::new(SOCKET)
            .with(domain.to_le_bytes())
            .with(kind.to_le_bytes())
            .with(protocol.to_le_bytes())
    }

    pub fn open() -> Self {
        Self::new(OPEN)
    }

    pub fn interface(request: u64) -> Self {
        Self::new(INTERFACE).with(request.to_le_bytes())
    }

    pub fn empty_read(peeked: bool, entered: Monotonic) -> Self {
        Self::new(EMPTY_READ).with([u8::from(peeked)]).with(entered.nanoseconds.to_le_bytes())
    }

    pub fn interrupted() -> Self {
        Self::new(INTERRUPTED)
    }

    pub fn give_back() -> Self {
        Self::new(GIVE_BACK)
    }

    pub fn bind() -> Self {
        Self::new(BIND)
    }

    pub fn connect(nonblocking: bool) -> Self {
        Self::new(CONNECT).with([u8::from(nonblocking)])
    }

    pub fn filled(count: u32) -> Self {
        Self::new(FILLED).with(count.to_le_bytes())
    }

    pub fn listen(backlog: i32) -> Self {
        Self::new(LISTEN).with(backlog.to_le_bytes())
    }

    pub fn get_sock_name() -> Self {
        Self::new(GET_SOCK_NAME)
    }

    pub fn get_peer_name() -> Self {
        Self::new(GET_PEER_NAME)
    }

    pub fn set_sock_opt(level: i32, name: i32) -> Self {
        Self::new(SET_SOCK_OPT).with(level.to_le_bytes()).with(name.to_le_bytes())
    }

    pub fn get_sock_opt(level: i32, name: i32, length: u32) -> Self {
        Self::new(GET_SOCK_OPT)
            .with(level.to_le_bytes())
            .with(name.to_le_bytes())
            .with(length.to_le_bytes())
    }

    pub fn ioctl(request: u64) -> Self {
        Self::new(IOCTL).with(request.to_le_bytes())
    }

    pub fn shutdown(how: i32) -> Self {
        Self::new(SHUTDOWN).with(how.to_le_bytes())
    }

    pub fn set_error(errno: i32) -> Self {
        Self::new(SET_ERROR).with(errno.to_le_bytes())
    }

    pub fn send_to(flags: i32, address_length: u32) -> Self {
        Self::new(SEND_TO).with(flags.to_le_bytes()).with(address_length.to_le_bytes())
    }
}
