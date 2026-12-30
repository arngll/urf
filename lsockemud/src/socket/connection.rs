// SPDX-License-Identifier: ISC

use rax25_wire::{Call, Monotonic, Reply};
use rustix::io::Errno;
use urf::packet::wire::Kind as CircuitKind;

use crate::associations::Association;
use crate::interfaces::Interfaces;
use crate::linux::Backlog;
use crate::socket::{
    self, Asker, ConnectOutcome, Decision, Place, Privilege, Reading, SocketLevel, refuse,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State<P> {
    Unconnected,
    Connecting { peer: P, reply: ConnectReply },
    Refused { filler: Filler },
    Established { peer: P, filler: Filler },
    Connected { peer: P },
    Closing { peer: P },
    Listening { backlog: Backlog },
    Ended { at: Monotonic },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectReply {
    Waiting,
    FillRequested { answer: StillConnecting },
    Filled { count: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filler {
    Awaited { answer: StillConnecting },
    Discarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StillConnecting {
    InProgress,
    Already,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Blocking,
    Nonblocking,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Restart<S: socket::Connection> {
    Answered(Decision<S>),
    Place,
}

pub(crate) fn decide<S: socket::Connection>(
    socket: &mut S,
    call: Call,
    association: Association,
    privilege: Privilege,
    interfaces: &Interfaces,
) -> Decision<S> {
    let decided = match call {
        Call::Bind { address } => socket.bind(&address, association, privilege, interfaces),
        Call::Connect { nonblocking, address } => {
            socket.connect(&address, Mode::new(nonblocking), association, interfaces)
        }
        Call::Filled { count } => socket.filled(count),
        Call::GetSockName => Ok(Decision::Reply(socket.getsockname())),
        Call::GetPeerName => {
            let name = socket.getpeername().ok_or(Errno::NOTCONN);
            name.map(|name| Decision::Reply(Reply::done(name)))
        }
        Call::SetSockOpt { level, name, value } => {
            socket.setsockopt(level, name, &value, interfaces)
        }
        Call::GetSockOpt { level, name, length } => {
            Ok(Decision::Reply(Reply::from_result(getsockopt(socket, level, name, length))))
        }
        Call::Listen { backlog } => socket.listen(Backlog::new(backlog), interfaces),
        Call::Ioctl { request, argument } => {
            socket.ioctl(request, &argument, privilege, interfaces)
        }
        Call::SetError { errno } => {
            Ok(Decision::Reply(Reply::from_result(socket::set_error(errno, socket.error()))))
        }
        Call::Shutdown { .. } | Call::SendTo { .. } => Err(Errno::OPNOTSUPP),
    };
    decided.unwrap_or_else(refuse)
}

fn getsockopt<S: socket::Connection>(
    socket: &mut S,
    level: i32,
    name: i32,
    length: u32,
) -> Result<Vec<u8>, Errno> {
    if level == S::LEVEL {
        return socket.option(name, length);
    }
    if level != libc::SOL_SOCKET {
        return Err(Errno::NOPROTOOPT);
    }
    let kind = match socket.circuit() {
        CircuitKind::Packet => libc::SOCK_SEQPACKET,
        CircuitKind::Stream => libc::SOCK_STREAM,
    };
    let level = SocketLevel {
        kind,
        domain: S::DOMAIN,
        protocol: socket.protocol(),
        listening: socket.backlog().is_some(),
    };
    level.option(name, length, socket.error())
}

impl Mode {
    fn new(nonblocking: bool) -> Self {
        if nonblocking { Self::Nonblocking } else { Self::Blocking }
    }
}

impl StillConnecting {
    fn errno(self) -> Errno {
        match self {
            Self::InProgress => Errno::INPROGRESS,
            Self::Already => Errno::ALREADY,
        }
    }
}

impl<P: Clone> State<P> {
    pub(crate) fn connecting<S: socket::Connection>(
        &mut self,
        peer: P,
        place: Place<S::Protocol>,
        mode: Mode,
    ) -> Decision<S> {
        match mode {
            Mode::Blocking => {
                *self = Self::Connecting { peer, reply: ConnectReply::Waiting };
                Decision::Place(place)
            }
            Mode::Nonblocking => {
                let reply = ConnectReply::FillRequested { answer: StillConnecting::InProgress };
                *self = Self::Connecting { peer, reply };
                Decision::ReplyAndPlace { reply: Reply::Fill, place }
            }
        }
    }

    pub(crate) fn connected(&mut self, asker: Asker) -> ConnectOutcome {
        match std::mem::replace(self, Self::Unconnected) {
            Self::Connecting { peer, reply: ConnectReply::Waiting } => match asker {
                Asker::Waiting => {
                    *self = Self::Connected { peer };
                    ConnectOutcome::Reply(Reply::done(Vec::new()))
                }
                Asker::Gone => {
                    *self = Self::Established { peer, filler: Filler::Discarded };
                    ConnectOutcome::Nothing
                }
            },
            Self::Connecting { peer, reply: ConnectReply::FillRequested { answer } } => {
                *self = Self::Established { peer, filler: Filler::Awaited { answer } };
                ConnectOutcome::Nothing
            }
            Self::Connecting { peer, reply: ConnectReply::Filled { count } } => {
                *self = Self::Established { peer, filler: Filler::Discarded };
                ConnectOutcome::DiscardFiller { count }
            }
            unchanged @ (Self::Unconnected
            | Self::Refused { .. }
            | Self::Established { .. }
            | Self::Connected { .. }
            | Self::Closing { .. }
            | Self::Listening { .. }
            | Self::Ended { .. }) => {
                *self = unchanged;
                ConnectOutcome::Nothing
            }
        }
    }

    pub(crate) fn failed(
        &mut self,
        errno: Errno,
        asker: Asker,
        error: &mut Option<Errno>,
    ) -> ConnectOutcome {
        match std::mem::replace(self, Self::Unconnected) {
            Self::Connecting { reply: ConnectReply::Waiting, .. } => match asker {
                Asker::Waiting => {
                    *error = None;
                    ConnectOutcome::Reply(Reply::failed(errno))
                }
                Asker::Gone => {
                    *self = Self::Refused { filler: Filler::Discarded };
                    *error = Some(errno);
                    ConnectOutcome::Nothing
                }
            },
            Self::Connecting { reply: ConnectReply::FillRequested { answer }, .. } => {
                *self = Self::Refused { filler: Filler::Awaited { answer } };
                *error = Some(errno);
                ConnectOutcome::Nothing
            }
            Self::Connecting { reply: ConnectReply::Filled { count }, .. } => {
                *self = Self::Refused { filler: Filler::Discarded };
                *error = Some(errno);
                ConnectOutcome::DiscardFiller { count }
            }
            unchanged @ (Self::Unconnected
            | Self::Refused { .. }
            | Self::Established { .. }
            | Self::Connected { .. }
            | Self::Closing { .. }
            | Self::Listening { .. }
            | Self::Ended { .. }) => {
                *self = unchanged;
                ConnectOutcome::Nothing
            }
        }
    }

    pub(crate) fn filled<S: socket::Connection>(&mut self, count: u32) -> Decision<S> {
        match self {
            Self::Connecting { reply, .. } => match *reply {
                ConnectReply::FillRequested { answer } => {
                    *reply = ConnectReply::Filled { count };
                    refuse(answer.errno())
                }
                ConnectReply::Waiting | ConnectReply::Filled { .. } => refuse(Errno::INVAL),
            },
            Self::Refused { filler } | Self::Established { filler, .. } => match *filler {
                Filler::Awaited { answer } => {
                    *filler = Filler::Discarded;
                    Decision::ReplyAndDiscard { reply: Reply::failed(answer.errno()), count }
                }
                Filler::Discarded => refuse(Errno::INVAL),
            },
            Self::Unconnected
            | Self::Connected { .. }
            | Self::Closing { .. }
            | Self::Listening { .. }
            | Self::Ended { .. } => refuse(Errno::INVAL),
        }
    }

    pub(crate) fn interrupted(&mut self, connecting: StillConnecting) {
        if let Self::Connecting { reply: reply @ ConnectReply::Waiting, .. } = self {
            *reply = ConnectReply::FillRequested { answer: connecting };
        }
    }

    pub(crate) fn restart<S: socket::Connection>(
        &mut self,
        connecting: StillConnecting,
    ) -> Restart<S> {
        match self {
            Self::Connecting { .. } => Restart::Answered(refuse(connecting.errno())),
            Self::Established { peer, .. } => {
                *self = Self::Connected { peer: peer.clone() };
                Restart::Answered(Decision::Reply(Reply::done(Vec::new())))
            }
            Self::Refused { .. } => {
                *self = Self::Unconnected;
                Restart::Answered(refuse(Errno::CONNREFUSED))
            }
            Self::Connected { .. } | Self::Listening { .. } => {
                Restart::Answered(refuse(Errno::ISCONN))
            }
            Self::Closing { .. } | Self::Ended { .. } => Restart::Answered(refuse(Errno::NOTCONN)),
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
            | Self::Established { filler: Filler::Awaited { .. }, .. }
            | Self::Closing { .. }
            | Self::Listening { .. }
            | Self::Ended { .. } => Reading::Nothing,
        }
    }

    pub(crate) fn peer(&self) -> Option<&P> {
        match self {
            Self::Established { peer, .. } | Self::Connected { peer } | Self::Closing { peer } => {
                Some(peer)
            }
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
            | Self::Connected { peer }
            | Self::Closing { peer } => Some(peer),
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
            | Self::Closing { .. }
            | Self::Ended { .. } => None,
        }
    }

    pub(crate) fn empty_read(&self, entered: Monotonic, error: &mut Option<Errno>) -> Reply {
        match self {
            Self::Established { .. } | Self::Connected { .. } => Reply::done(Vec::new()),
            Self::Ended { at } if entered < *at => {
                Reply::failed(error.take().unwrap_or(Errno::NOTCONN))
            }
            Self::Unconnected
            | Self::Connecting { .. }
            | Self::Refused { .. }
            | Self::Closing { .. }
            | Self::Listening { .. }
            | Self::Ended { .. } => Reply::failed(Errno::NOTCONN),
        }
    }
}
