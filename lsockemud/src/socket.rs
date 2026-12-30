// SPDX-License-Identifier: ISC

use std::fmt;
use std::sync::Arc;

use bytes::Bytes;
use rax25_wire::{Call, Family, Kind, Monotonic, Owner, Reply, SOCK_TYPE_MASK};
use rustix::io::Errno;
use rustix::process::{Uid, geteuid};
use tokio::sync::watch;
use urf::ax25::wire::ClientPid;
use urf::packet::calls::{self, CircuitStatus};
use urf::packet::wire::{Kind as CircuitKind, Setting, Settings};
use urf::packet::{Closed, NotConnected};
use urf::station;
use urf::station::wire::Identity;

use crate::associations::{self, Association};
use crate::config::Neighbors;
use crate::interfaces::Interfaces;
use crate::linux::ax25::Control;
use crate::linux::proc::NeighborNumbers;
use crate::linux::{self, Backlog, OptionLength};
use crate::names::{self, Origin};
use crate::pair::{Charge, Cookie, Inode};
use crate::routes::Change;
use crate::socket::connection::{Mode, State, StillConnecting};

pub(crate) mod ax25;
mod connection;
mod handle;
pub(crate) mod netrom;
pub(crate) mod packet;
pub(crate) mod rose;
mod table;

pub(crate) use handle::{Accepted, Asking, Command, ControlReply, Handle};
pub(crate) use table::Table;

const SOCK_MAX: i32 = 11;
const SOCK_FLAGS: i32 = libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;
const MAX_ERRNO: i32 = 4095;

const PF_AX25: u8 = 3;
const AX25_P_ROSE: u8 = 0x01;
const AX25_P_SEGMENT: u8 = 0x08;
const AX25_P_IP: u8 = 0xcc;
const AX25_P_ARP: u8 = 0xcd;
const AX25_P_NETROM: u8 = 0xcf;
const AX25_P_TEXT: u8 = 0xf0;

#[derive(Clone)]
pub(crate) struct Host {
    pub(crate) interfaces: watch::Receiver<Arc<Interfaces>>,
    pub(crate) associations: associations::Handle,
    pub(crate) neighbors: Arc<Neighbors>,
    pub(crate) ax25: names::Handle<calls::Ax25>,
    pub(crate) netrom: names::Handle<calls::Netrom>,
    pub(crate) rose: names::Handle<calls::Rose>,
    pub(crate) packetd: watch::Receiver<Option<urf::packet::Handle>>,
    pub(crate) control: Option<urf::packet::Control>,
    pub(crate) charge: Charge,
    pub(crate) clock: fn() -> Monotonic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Privilege {
    Privileged,
    Unprivileged,
}

impl Host {
    pub(crate) fn interfaces(&self) -> Arc<Interfaces> {
        self.interfaces.borrow().clone()
    }
}

impl Privilege {
    pub(crate) fn new(uid: Uid) -> Self {
        Self::of(uid, geteuid())
    }

    fn of(uid: Uid, own: Uid) -> Self {
        if uid.is_root() || uid == own { Self::Privileged } else { Self::Unprivileged }
    }

    pub(crate) fn require_privileged(self) -> Result<(), Errno> {
        match self {
            Self::Privileged => Ok(()),
            Self::Unprivileged => Err(Errno::PERM),
        }
    }
}

pub(crate) trait Connection: Sized {
    type Protocol: names::Protocol<Ended: fmt::Display, NotConnected: fmt::Display>;
    type Peer: Clone;
    type Hold: fmt::Debug + Clone + PartialEq;
    type Status: fmt::Debug + Clone + PartialEq;
    type Identity: fmt::Debug + Clone + PartialEq;

    const LEVEL: i32;
    const DOMAIN: i32;
    const STILL_CONNECTING: StillConnecting;

    fn circuit(&self) -> CircuitKind;
    fn bind(
        &mut self,
        octets: &[u8],
        association: Association,
        privilege: Privilege,
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno>;
    fn connect(
        &mut self,
        octets: &[u8],
        mode: Mode,
        association: Association,
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno>;
    fn listen(
        &mut self,
        backlog: Backlog,
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno>;
    fn getsockname(&self) -> Reply;
    fn getpeername(&self) -> Option<Vec<u8>>;
    fn setsockopt(
        &mut self,
        level: i32,
        name: i32,
        value: &[u8],
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno>;
    fn option(&self, name: i32, length: u32) -> Result<Vec<u8>, Errno>;
    fn ioctl(
        &mut self,
        request: u64,
        argument: &[u8],
        privilege: Privilege,
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno>;
    fn backlog(&self) -> Option<Backlog>;
    fn error(&mut self) -> &mut Option<Errno>;
    fn state(&self) -> Option<&State<Self::Peer>>;
    fn state_and_error(&mut self) -> Option<(&mut State<Self::Peer>, &mut Option<Errno>)>;
    fn names_handle(host: &Host) -> &names::Handle<Self::Protocol>;
    fn name(hold: &Self::Hold) -> <Self::Protocol as names::Protocol>::Key;
    fn bound(&mut self, hold: Self::Hold) -> Reply;
    fn closed(&mut self);
    fn written(&self, packet: Bytes) -> Written<Self::Protocol>;
    fn received(&self, packet: Bytes) -> Bytes;
    fn received_under(&self, packet: Under<Self>) -> Option<Bytes>;
    fn qualified(&self, data: Qualified<Self>) -> Bytes;
    fn decide_call(
        &self,
        caller: &<Self::Protocol as calls::Protocol>::Caller,
        waiting: u32,
        interfaces: &Interfaces,
    ) -> CallDecision<Self>;
    fn circuit_info(&self, asked: Self::Status, status: &CircuitStatus<Self::Protocol>) -> Reply;
    fn identity_info(&self, asked: Self::Identity, identity: &Identity) -> Reply;
    fn ended(&mut self, closed: &Closed<Self::Protocol>, at: Monotonic);
    fn connect_failed(why: &NotConnected<Self::Protocol>) -> Errno;
    fn line(
        &self,
        cookie: Cookie,
        inode: Inode,
        reported: Reported<'_, Self::Protocol>,
        interfaces: &Interfaces,
        neighbors: &NeighborNumbers,
        now: Monotonic,
    ) -> Option<String>;

    fn decide(
        &mut self,
        call: Call,
        association: Association,
        privilege: Privilege,
        interfaces: &Interfaces,
    ) -> Decision<Self> {
        connection::decide(self, call, association, privilege, interfaces)
    }

    fn protocol(&self) -> i32 {
        0
    }

    fn filled(&mut self, count: u32) -> Result<Decision<Self>, Errno> {
        let (state, _) = self.state_and_error().ok_or(Errno::INVAL)?;
        Ok(state.filled(count))
    }

    fn connected(&mut self, asker: Asker) -> ConnectOutcome {
        let Some((state, _)) = self.state_and_error() else { return ConnectOutcome::Nothing };
        state.connected(asker)
    }

    fn failed(&mut self, errno: Errno, asker: Asker) -> ConnectOutcome {
        let Some((state, error)) = self.state_and_error() else { return ConnectOutcome::Nothing };
        state.failed(errno, asker, error)
    }

    fn interrupted(&mut self) {
        if let Some((state, _)) = self.state_and_error() {
            state.interrupted(Self::STILL_CONNECTING);
        }
    }

    fn reading(&self) -> Reading {
        self.state().map_or(Reading::Nothing, State::reading)
    }

    fn empty_read(&mut self, entered: Monotonic) -> Reply {
        match self.state_and_error() {
            Some((state, error)) => state.empty_read(entered, error),
            None => Reply::failed(Errno::NOTCONN),
        }
    }

    fn progressed(&mut self, _: &<Self::Protocol as calls::Protocol>::Progress, _: Monotonic) {}

    fn not_connected(
        &mut self,
        why: &NotConnected<Self::Protocol>,
        asker: Asker,
    ) -> ConnectOutcome {
        self.failed(Self::connect_failed(why), asker)
    }

    fn clear(&self) -> Option<<Self::Protocol as calls::Protocol>::Clear> {
        None
    }

    fn ringing(&self) -> Ringing<<Self::Protocol as calls::Protocol>::Setting> {
        Ringing::No
    }

    fn controlled(
        &mut self,
        _: &Control,
        _: Monotonic,
    ) -> Controlled<<Self::Protocol as calls::Protocol>::Setting> {
        Controlled::Elsewhere
    }
}

pub(crate) enum Reported<'a, P: calls::Protocol> {
    Nothing,
    Caller(&'a P::Caller),
    Status(&'a CircuitStatus<P>),
}

impl<'a, P: calls::Protocol> Reported<'a, P> {
    fn status(&self) -> Option<&'a CircuitStatus<P>> {
        match self {
            Self::Status(status) => Some(status),
            Self::Nothing | Self::Caller(_) => None,
        }
    }
}

type Under<S> = <<S as Connection>::Protocol as calls::Protocol>::Under;
type Qualified<S> = <<S as Connection>::Protocol as calls::Protocol>::Qualified;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Place<P: names::Protocol> {
    pub(crate) from: Origin<P>,
    pub(crate) dial: P::Dial,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Decision<S: Connection> {
    Reply(Reply),
    Hold(S::Hold),
    HoldAndListen(S::Hold),
    Place(Place<S::Protocol>),
    ReplyAndPlace { reply: Reply, place: Place<S::Protocol> },
    ReplyAndChange { reply: Reply, setting: <S::Protocol as calls::Protocol>::Setting },
    ReplyAndDiscard { reply: Reply, count: u32 },
    ReplyAndListen { reply: Reply },
    ReplyAndWrite { reply: Reply, packet: Bytes },
    ReplyAndWriteUnder { reply: Reply, packet: Under<S> },
    Ask(Ask<S>),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Ask<S: Connection> {
    Status(S::Status),
    Identity(S::Identity),
    Uid(station::Id),
    Route(Change),
    Associations(associations::Change),
    Control(Control),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Administered {
    Route(Change),
    Associations(associations::Change),
    Control(Control),
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Controlled<T> {
    Elsewhere,
    Kill,
    Change(T),
    Refused(Errno),
}

impl<S: Connection> From<Administered> for Decision<S> {
    fn from(administered: Administered) -> Self {
        match administered {
            Administered::Route(change) => Self::Ask(Ask::Route(change)),
            Administered::Associations(change) => Self::Ask(Ask::Associations(change)),
            Administered::Control(control) => Self::Ask(Ask::Control(control)),
            Administered::Done => Self::Reply(Reply::done(Vec::new())),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CallDecision<S: Connection> {
    Refuse,
    Answer(Box<Answer<S>>),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Answer<S: Connection> {
    pub(crate) settings: Settings<<S::Protocol as calls::Protocol>::Setting>,
    pub(crate) socket: S,
    pub(crate) caller: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConnectOutcome {
    Reply(Reply),
    DiscardFiller { count: u32 },
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asker {
    Waiting,
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SocketLevel {
    pub(crate) kind: i32,
    pub(crate) domain: i32,
    pub(crate) protocol: i32,
    pub(crate) listening: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Written<P: calls::Protocol> {
    Send(Bytes),
    Under(P::Under),
    Qualified(P::Qualified),
    Dropped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ringing<T> {
    No,
    Held,
    Answer(Settings<T>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reading {
    Packets,
    Nothing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Socket {
    Ax25(Ax25),
    Netrom(netrom::Connection),
    Rose(rose::Connection),
    Packet(packet::Packet),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ax25 {
    Connection(ax25::Connection),
    Datagram(ax25::Datagram),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Frames {
    Ax25,
    All,
}

impl Socket {
    pub(crate) fn create(
        domain: i32,
        type_flags: i32,
        protocol: i32,
        privilege: Privilege,
    ) -> Result<Self, Errno> {
        if type_flags & !SOCK_TYPE_MASK & !SOCK_FLAGS != 0 {
            return Err(Errno::INVAL);
        }
        match rax25_wire::owner(domain, type_flags, protocol) {
            Owner::Kernel if domain == libc::AF_PACKET => Err(Errno::PROTONOSUPPORT),
            Owner::Kernel => Err(Errno::AFNOSUPPORT),
            Owner::Ours { .. } if type_flags & SOCK_TYPE_MASK >= SOCK_MAX => Err(Errno::INVAL),
            Owner::Ours { family: Family::Ax25, kind } => ax25(kind, protocol, privilege),
            Owner::Ours { family: Family::Netrom, kind } => {
                let circuit = circuit_of(kind, protocol)?;
                Ok(Socket::Netrom(netrom::Connection::new(circuit)))
            }
            Owner::Ours { family: Family::Rose, kind } => {
                let circuit = circuit_of(kind, protocol)?;
                Ok(Socket::Rose(rose::Connection::new(circuit)))
            }
            Owner::Ours { family: Family::Packet, kind } => packet(kind, protocol, privilege),
        }
    }

    pub(crate) fn family(&self) -> Family {
        match self {
            Self::Ax25(_) => Family::Ax25,
            Self::Netrom(_) => Family::Netrom,
            Self::Rose(_) => Family::Rose,
            Self::Packet(_) => Family::Packet,
        }
    }

    pub(crate) fn kind(&self) -> Kind {
        match self {
            Self::Ax25(Ax25::Connection(connection)) => kind_with(connection.circuit()),
            Self::Netrom(connection) => kind_with(connection.circuit()),
            Self::Rose(connection) => kind_with(connection.circuit()),
            Self::Ax25(Ax25::Datagram(datagram)) => datagram.kind().into(),
            Self::Packet(packet) => packet.kind().into(),
        }
    }
}

fn kind_with(circuit: CircuitKind) -> Kind {
    match circuit {
        CircuitKind::Packet => Kind::Seqpacket,
        CircuitKind::Stream => Kind::Stream,
    }
}

fn stream<T: Setting>(circuit: CircuitKind) -> Option<T> {
    match circuit {
        CircuitKind::Packet => None,
        CircuitKind::Stream => Some(T::STREAM),
    }
}

fn ax25(kind: Option<Kind>, protocol: i32, privilege: Privilege) -> Result<Socket, Errno> {
    let pid = u8::try_from(protocol).map_err(|_| Errno::INVAL)?;
    let kind = kind.ok_or(Errno::SOCKTNOSUPPORT)?;
    if kind == Kind::Raw {
        privilege.require_privileged()?;
    }
    let pid = match (kind, pid) {
        (Kind::Seqpacket | Kind::Stream | Kind::Dgram, 0 | PF_AX25) => AX25_P_TEXT,
        (
            Kind::Seqpacket | Kind::Stream,
            AX25_P_SEGMENT | AX25_P_ARP | AX25_P_IP | AX25_P_NETROM | AX25_P_ROSE,
        ) => return Err(Errno::SOCKTNOSUPPORT),
        _ => pid,
    };
    ax25_of(kind, pid).map(Socket::Ax25)
}

fn ax25_of(kind: Kind, pid: u8) -> Result<Ax25, Errno> {
    match kind {
        Kind::Seqpacket => ax25_connection(CircuitKind::Packet, pid),
        Kind::Stream => ax25_connection(CircuitKind::Stream, pid),
        Kind::Dgram => Ok(Ax25::Datagram(ax25::Datagram::new(ax25::Type::Dgram, pid))),
        Kind::Raw => Ok(Ax25::Datagram(ax25::Datagram::new(ax25::Type::Raw, pid))),
        Kind::Packet => Err(Errno::SOCKTNOSUPPORT),
    }
}

fn ax25_connection(circuit: CircuitKind, pid: u8) -> Result<Ax25, Errno> {
    let pid = ClientPid::try_from(pid).map_err(|_| Errno::SOCKTNOSUPPORT)?;
    Ok(Ax25::Connection(ax25::Connection::new(circuit, pid)))
}

fn circuit_of(kind: Option<Kind>, protocol: i32) -> Result<CircuitKind, Errno> {
    match (kind, protocol) {
        (Some(Kind::Seqpacket), 0) => Ok(CircuitKind::Packet),
        (Some(Kind::Stream), 0) => Ok(CircuitKind::Stream),
        _ => Err(Errno::SOCKTNOSUPPORT),
    }
}

fn packet(kind: Option<Kind>, protocol: i32, privilege: Privilege) -> Result<Socket, Errno> {
    privilege.require_privileged()?;
    let kind = match kind.ok_or(Errno::SOCKTNOSUPPORT)? {
        Kind::Packet => packet::Type::Packet,
        Kind::Raw => packet::Type::Raw,
        Kind::Dgram => packet::Type::Dgram,
        Kind::Seqpacket | Kind::Stream => return Err(Errno::SOCKTNOSUPPORT),
    };
    let all = i32::from(linux::packet::ETH_P_ALL.to_be());
    let frames = if protocol == all { Frames::All } else { Frames::Ax25 };
    Ok(Socket::Packet(packet::Packet::new(kind, frames)))
}

impl SocketLevel {
    pub(crate) fn option(
        self,
        name: i32,
        length: u32,
        error: &mut Option<Errno>,
    ) -> Result<Vec<u8>, Errno> {
        let length = OptionLength::new(length)?;
        let value = match name {
            libc::SO_TYPE => self.kind,
            libc::SO_DOMAIN => self.domain,
            libc::SO_PROTOCOL => self.protocol,
            libc::SO_ACCEPTCONN => i32::from(self.listening),
            libc::SO_ERROR => error.take().map_or(0, Errno::raw_os_error),
            _ => return Err(Errno::NOPROTOOPT),
        };
        Ok(length.encode_int(value))
    }
}

pub(crate) fn set_error(errno: i32, error: &mut Option<Errno>) -> Result<Vec<u8>, Errno> {
    if !(1..=MAX_ERRNO).contains(&errno) {
        return Err(Errno::INVAL);
    }
    *error = Some(Errno::from_raw_os_error(errno));
    Ok(Vec::new())
}

pub(crate) fn refuse<S: Connection>(errno: Errno) -> Decision<S> {
    Decision::Reply(Reply::failed(errno))
}

pub(crate) fn changed(changed: Result<(), Errno>) -> Reply {
    Reply::from_result(changed.map(|()| Vec::new()))
}

pub(crate) fn uid(associated: Option<Uid>) -> Reply {
    match associated {
        Some(uid) => Reply::Done { result: i64::from(uid.as_raw()), data: Vec::new() },
        None => Reply::failed(Errno::NOENT),
    }
}

#[cfg(test)]
mod tests;
