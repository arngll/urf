// SPDX-License-Identifier: ISC

use rax25_wire::{Monotonic, Reply};
use rustix::io::Errno;

use crate::linux::{Backlog, SocketLength};
use crate::socket::{self, Decision, Owed, Place, Reading, done, failed, refuse};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State<P> {
    Unconnected,
    Connecting { peer: P, reply: Pending },
    Refused { filler: Filler },
    Established { peer: P, filler: Filler },
    Connected { peer: P },
    Listening { backlog: Backlog },
    Ended { at: Monotonic },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pending {
    Reply,
    Fill,
    Filled { count: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filler {
    Awaited,
    Discarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Blocking,
    Nonblocking,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Restart<S: socket::Seqpacket> {
    Answered(Decision<S>),
    Place,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SocketLevel {
    pub(crate) domain: i32,
    pub(crate) protocol: i32,
    pub(crate) acceptconn: bool,
}

impl Mode {
    pub(crate) fn new(nonblocking: bool) -> Self {
        if nonblocking { Self::Nonblocking } else { Self::Blocking }
    }
}

impl<P: Clone> State<P> {
    pub(crate) fn connecting<S: socket::Seqpacket>(
        &mut self,
        peer: P,
        place: Place<S::Protocol>,
        mode: Mode,
    ) -> Decision<S> {
        match mode {
            Mode::Blocking => {
                *self = Self::Connecting { peer, reply: Pending::Reply };
                Decision::Place(place)
            }
            Mode::Nonblocking => {
                *self = Self::Connecting { peer, reply: Pending::Fill };
                Decision::ReplyAndPlace { reply: Reply::Fill, place }
            }
        }
    }

    pub(crate) fn connected(&mut self) -> Owed {
        match std::mem::replace(self, Self::Unconnected) {
            Self::Connecting { peer, reply: Pending::Reply } => {
                *self = Self::Connected { peer };
                Owed::Reply(done(Vec::new()))
            }
            Self::Connecting { peer, reply: Pending::Fill } => {
                *self = Self::Established { peer, filler: Filler::Awaited };
                Owed::Nothing
            }
            Self::Connecting { peer, reply: Pending::Filled { count } } => {
                *self = Self::Established { peer, filler: Filler::Discarded };
                Owed::Discard { count }
            }
            unchanged @ (Self::Unconnected
            | Self::Refused { .. }
            | Self::Established { .. }
            | Self::Connected { .. }
            | Self::Listening { .. }
            | Self::Ended { .. }) => {
                *self = unchanged;
                Owed::Nothing
            }
        }
    }

    pub(crate) fn failed(&mut self, errno: Errno, error: &mut Option<Errno>) -> Owed {
        match std::mem::replace(self, Self::Unconnected) {
            Self::Connecting { reply: Pending::Reply, .. } => {
                *error = None;
                Owed::Reply(failed(errno))
            }
            Self::Connecting { reply: Pending::Fill, .. } => {
                *self = Self::Refused { filler: Filler::Awaited };
                *error = Some(errno);
                Owed::Nothing
            }
            Self::Connecting { reply: Pending::Filled { count }, .. } => {
                *self = Self::Refused { filler: Filler::Discarded };
                *error = Some(errno);
                Owed::Discard { count }
            }
            unchanged @ (Self::Unconnected
            | Self::Refused { .. }
            | Self::Established { .. }
            | Self::Connected { .. }
            | Self::Listening { .. }
            | Self::Ended { .. }) => {
                *self = unchanged;
                Owed::Nothing
            }
        }
    }

    pub(crate) fn filled<S: socket::Seqpacket>(&mut self, count: u32) -> Decision<S> {
        match self {
            Self::Connecting { reply: reply @ Pending::Fill, .. } => {
                *reply = Pending::Filled { count };
                refuse(Errno::INPROGRESS)
            }
            Self::Refused { filler: filler @ Filler::Awaited }
            | Self::Established { filler: filler @ Filler::Awaited, .. } => {
                *filler = Filler::Discarded;
                Decision::ReplyAndDiscard { reply: failed(Errno::INPROGRESS), count }
            }
            Self::Unconnected
            | Self::Connecting { .. }
            | Self::Refused { .. }
            | Self::Established { .. }
            | Self::Connected { .. }
            | Self::Listening { .. }
            | Self::Ended { .. } => refuse(Errno::INVAL),
        }
    }

    pub(crate) fn restart<S: socket::Seqpacket>(&mut self, connecting: Errno) -> Restart<S> {
        match self {
            Self::Connecting { .. } => Restart::Answered(refuse(connecting)),
            Self::Established { peer, .. } => {
                *self = Self::Connected { peer: peer.clone() };
                Restart::Answered(Decision::Reply(done(Vec::new())))
            }
            Self::Refused { .. } => {
                *self = Self::Unconnected;
                Restart::Answered(refuse(Errno::CONNREFUSED))
            }
            Self::Connected { .. } | Self::Listening { .. } => {
                Restart::Answered(refuse(Errno::ISCONN))
            }
            Self::Ended { .. } => Restart::Answered(refuse(Errno::NOTCONN)),
            Self::Unconnected => Restart::Place,
        }
    }

    pub(crate) fn reading(&self) -> Reading {
        match self {
            Self::Connected { .. } | Self::Established { filler: Filler::Discarded, .. } => {
                Reading::Packets
            }
            Self::Unconnected
            | Self::Connecting { .. }
            | Self::Refused { .. }
            | Self::Established { filler: Filler::Awaited, .. }
            | Self::Listening { .. }
            | Self::Ended { .. } => Reading::Nothing,
        }
    }

    pub(crate) fn peer(&self) -> Option<&P> {
        match self {
            Self::Established { peer, .. } | Self::Connected { peer } => Some(peer),
            Self::Unconnected
            | Self::Connecting { .. }
            | Self::Refused { .. }
            | Self::Listening { .. }
            | Self::Ended { .. } => None,
        }
    }

    pub(crate) fn destination(&self) -> Option<&P> {
        match self {
            Self::Connecting { peer, .. }
            | Self::Established { peer, .. }
            | Self::Connected { peer } => Some(peer),
            Self::Unconnected
            | Self::Refused { .. }
            | Self::Listening { .. }
            | Self::Ended { .. } => None,
        }
    }

    pub(crate) fn backlog(&self) -> Option<Backlog> {
        match self {
            Self::Listening { backlog } => Some(*backlog),
            Self::Unconnected
            | Self::Connecting { .. }
            | Self::Refused { .. }
            | Self::Established { .. }
            | Self::Connected { .. }
            | Self::Ended { .. } => None,
        }
    }

    pub(crate) fn empty_read(&self, entered: Monotonic, error: &mut Option<Errno>) -> Reply {
        match self {
            Self::Established { .. } | Self::Connected { .. } => done(Vec::new()),
            Self::Ended { at } if entered < *at => failed(error.take().unwrap_or(Errno::NOTCONN)),
            Self::Unconnected
            | Self::Connecting { .. }
            | Self::Refused { .. }
            | Self::Listening { .. }
            | Self::Ended { .. } => failed(Errno::NOTCONN),
        }
    }
}

pub(crate) fn socket_option(
    name: i32,
    length: u32,
    level: SocketLevel,
    error: &mut Option<Errno>,
) -> Result<Vec<u8>, Errno> {
    let length = SocketLength::new(length)?;
    let value = match name {
        libc::SO_TYPE => libc::SOCK_SEQPACKET,
        libc::SO_DOMAIN => level.domain,
        libc::SO_PROTOCOL => level.protocol,
        libc::SO_ACCEPTCONN => i32::from(level.acceptconn),
        libc::SO_ERROR => error.take().map_or(0, Errno::raw_os_error),
        _ => return Err(Errno::NOPROTOOPT),
    };
    Ok(length.int(value))
}
