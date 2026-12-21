// SPDX-License-Identifier: ISC

use rax25_wire::{Monotonic, Reply};
use rustix::io::Errno;

use crate::linux::Backlog;
use crate::socket::{self, ConnectOutcome, Decision, Place, Reading, refuse};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State<P> {
    Unconnected,
    Connecting { peer: P, reply: ConnectReply },
    Refused { filler: Filler },
    Established { peer: P, filler: Filler },
    Connected { peer: P },
    Listening { backlog: Backlog },
    Ended { at: Monotonic },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectReply {
    Waiting,
    Abandoned,
    FillRequested { answer: Errno },
    Filled { count: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filler {
    Awaited { answer: Errno },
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
                *self = Self::Connecting { peer, reply: ConnectReply::Waiting };
                Decision::Place(place)
            }
            Mode::Nonblocking => {
                let reply = ConnectReply::FillRequested { answer: Errno::INPROGRESS };
                *self = Self::Connecting { peer, reply };
                Decision::ReplyAndPlace { reply: Reply::Fill, place }
            }
        }
    }

    pub(crate) fn connected(&mut self) -> ConnectOutcome {
        match std::mem::replace(self, Self::Unconnected) {
            Self::Connecting { peer, reply: ConnectReply::Waiting } => {
                *self = Self::Connected { peer };
                ConnectOutcome::Reply(Reply::done(Vec::new()))
            }
            Self::Connecting { peer, reply: ConnectReply::Abandoned } => {
                *self = Self::Established { peer, filler: Filler::Discarded };
                ConnectOutcome::Nothing
            }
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
            | Self::Listening { .. }
            | Self::Ended { .. }) => {
                *self = unchanged;
                ConnectOutcome::Nothing
            }
        }
    }

    pub(crate) fn failed(&mut self, errno: Errno, error: &mut Option<Errno>) -> ConnectOutcome {
        match std::mem::replace(self, Self::Unconnected) {
            Self::Connecting { reply: ConnectReply::Waiting, .. } => {
                *error = None;
                ConnectOutcome::Reply(Reply::failed(errno))
            }
            Self::Connecting { reply: ConnectReply::Abandoned, .. } => {
                *self = Self::Refused { filler: Filler::Discarded };
                *error = Some(errno);
                ConnectOutcome::Nothing
            }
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
            | Self::Listening { .. }
            | Self::Ended { .. }) => {
                *self = unchanged;
                ConnectOutcome::Nothing
            }
        }
    }

    pub(crate) fn abandoned(&mut self) {
        if let Self::Connecting { reply: reply @ ConnectReply::Waiting, .. } = self {
            *reply = ConnectReply::Abandoned;
        }
    }

    pub(crate) fn filled<S: socket::Seqpacket>(&mut self, count: u32) -> Decision<S> {
        match self {
            Self::Connecting { reply, .. } => match *reply {
                ConnectReply::FillRequested { answer } => {
                    *reply = ConnectReply::Filled { count };
                    refuse(answer)
                }
                ConnectReply::Waiting | ConnectReply::Abandoned | ConnectReply::Filled { .. } => {
                    refuse(Errno::INVAL)
                }
            },
            Self::Refused { filler } | Self::Established { filler, .. } => match *filler {
                Filler::Awaited { answer } => {
                    *filler = Filler::Discarded;
                    Decision::ReplyAndDiscard { reply: Reply::failed(answer), count }
                }
                Filler::Discarded => refuse(Errno::INVAL),
            },
            Self::Unconnected
            | Self::Connected { .. }
            | Self::Listening { .. }
            | Self::Ended { .. } => refuse(Errno::INVAL),
        }
    }

    pub(crate) fn interrupted<S: socket::Seqpacket>(
        &mut self,
        connecting: Errno,
        error: &mut Option<Errno>,
    ) -> Decision<S> {
        match std::mem::replace(self, Self::Unconnected) {
            Self::Connecting { peer, reply: ConnectReply::Waiting | ConnectReply::Abandoned } => {
                let reply = ConnectReply::FillRequested { answer: connecting };
                *self = Self::Connecting { peer, reply };
                Decision::Reply(Reply::Fill)
            }
            Self::Established { peer, .. } | Self::Connected { peer } => {
                *self = Self::Connected { peer };
                Decision::Reply(Reply::done(Vec::new()))
            }
            Self::Refused { .. } | Self::Unconnected => {
                refuse(error.take().unwrap_or(Errno::CONNREFUSED))
            }
            unchanged @ Self::Connecting { .. } => {
                *self = unchanged;
                refuse(connecting)
            }
            unchanged @ Self::Listening { .. } => {
                *self = unchanged;
                refuse(Errno::ISCONN)
            }
            unchanged @ Self::Ended { .. } => {
                *self = unchanged;
                refuse(Errno::NOTCONN)
            }
        }
    }

    pub(crate) fn restart<S: socket::Seqpacket>(&mut self, connecting: Errno) -> Restart<S> {
        match self {
            Self::Connecting { .. } => Restart::Answered(refuse(connecting)),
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
            | Self::Established { filler: Filler::Awaited { .. }, .. }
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
            Self::Established { .. } | Self::Connected { .. } => Reply::done(Vec::new()),
            Self::Ended { at } if entered < *at => {
                Reply::failed(error.take().unwrap_or(Errno::NOTCONN))
            }
            Self::Unconnected
            | Self::Connecting { .. }
            | Self::Refused { .. }
            | Self::Listening { .. }
            | Self::Ended { .. } => Reply::failed(Errno::NOTCONN),
        }
    }
}
