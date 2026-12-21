// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::fmt;

use bytes::Bytes;
use rax25_wire::{Call, Reply};
use rustix::io::Errno;
use urf::packet;
use urf::types::{port, station};
use urf::wire::ax25::{Caller, ClientPid, Dial, Path, Received, Setting};
use urf::wire::calls::{Ax25, Bind, CircuitStatus};
use urf::wire::{self, Conflict, Settings};

use crate::config::{self, Address};
use crate::interfaces::{Interface, Interfaces};
use crate::linux::ax25::{
    self, Backoff, Circuit, CircuitName, DataLink, Device, Given, Info, InfoForm, Own, OwnName,
    Pidincl, Room, SOL_AX25, Slot, Sockaddr, SockoptName, Values,
};
use crate::linux::{self, AX25_MTU, Backlog, Queue, SocketLength};
use crate::names::{self, Take};
use crate::socket::{self, Answer, Decision, Owed, Place, Rang, Reading, Written, failed};

pub(crate) mod datagram;

pub(crate) use datagram::{Datagram, Type};

const LEFT_TO_PACKETD: [CircuitName; 2] = [CircuitName::Window, CircuitName::Extseq];
const SENDING_FLAGS: i32 = libc::MSG_DONTWAIT | libc::MSG_EOR;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Port {
    pub(crate) interface: config::Name,
    pub(crate) name: port::Name,
    pub(crate) id: station::Id,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum On {
    Port(Port),
    EveryPort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hold {
    pub(crate) address: station::Id,
    pub(crate) on: On,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Name {
    pub(crate) address: station::Id,
    pub(crate) ports: Ports,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Ports {
    One(port::Name),
    Every,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seqpacket {
    pid: ClientPid,
    block: ControlBlock<State>,
    error: Option<Errno>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ControlBlock<S> {
    port: On,
    link: Link<S>,
    options: Options,
    pidincl: Pidincl,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Options {
    values: Values,
    set: BTreeSet<CircuitName>,
    backoff: Backoff,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Link<S> {
    Unbound,
    Bound { address: station::Id, state: S },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Set {
    Circuit(Circuit),
    Own,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Identity {
    kind: i32,
    protocol: u8,
    accepting: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sending<'a, S> {
    address: station::Id,
    port: &'a Port,
    state: &'a S,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Unconnected,
    Connecting { peer: Peer, reply: Pending },
    Refused { filler: Filler },
    Established { peer: Peer, filler: Filler },
    Connected { peer: Peer },
    Listening { backlog: Backlog },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Peer {
    destination: station::Id,
    via: Path,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Reply,
    Fill,
    Filled { count: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Filler {
    Awaited,
    Discarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Blocking,
    Nonblocking,
}

#[derive(Debug, Clone, PartialEq)]
enum Restart {
    Answered(Decision<Seqpacket>),
    Place,
}

impl Mode {
    fn new(nonblocking: bool) -> Self {
        if nonblocking { Self::Nonblocking } else { Self::Blocking }
    }
}

impl Port {
    fn of(interface: &Interface) -> Option<Self> {
        match &interface.link {
            config::Link::Ax25 { port, id } => {
                Some(Self { interface: interface.name.clone(), name: port.clone(), id: *id })
            }
            config::Link::Netrom { .. } | config::Link::Rose { .. } => None,
        }
    }
}

impl Hold {
    pub(crate) fn name(&self) -> Name {
        let ports = match &self.on {
            On::Port(port) => Ports::One(port.name.clone()),
            On::EveryPort => Ports::Every,
        };
        Name { address: self.address, ports }
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.ports {
            Ports::One(port) => write!(f, "{} on {port}", self.address),
            Ports::Every => write!(f, "{} on every port", self.address),
        }
    }
}

impl names::Protocol for Ax25 {
    type Key = Name;
    type Receiving = datagram::Receiving;

    fn bind(name: &Name) -> Bind<Ax25> {
        let ports = match &name.ports {
            Ports::One(port) => vec![port.clone()],
            Ports::Every => Vec::new(),
        };
        let name = wire::ax25::Name::new(name.address.into(), ports);
        Bind { name, backlog: None, answer_time: None }
    }

    fn error(why: &packet::Error) -> Errno {
        linux::error(why)
    }

    fn takes(receiving: &datagram::Receiving, packet: &Received) -> Take {
        receiving.takes(packet)
    }
}

impl Seqpacket {
    pub(crate) fn new(pid: ClientPid) -> Self {
        Self { pid, block: ControlBlock::new(), error: None }
    }
}

impl socket::State for Seqpacket {
    type Protocol = Ax25;
    type Hold = Hold;
    type Status = InfoForm;

    fn decide(
        &mut self,
        call: Call,
        association: Option<station::Id>,
        interfaces: &Interfaces,
    ) -> Decision<Self> {
        match call {
            Call::Bind { address } => self.bind(&address, association, interfaces),
            Call::Connect { nonblocking, address } => {
                self.connect(&address, Mode::new(nonblocking))
            }
            Call::Filled { count } => self.filled(count),
            Call::GetSockName | Call::GetPeerName => Decision::Reply(self.getname(&call)),
            Call::SetSockOpt { level, name, value } => {
                self.setsockopt(level, name, &value, interfaces)
            }
            Call::GetSockOpt { level, name, length } => {
                Decision::Reply(replied(self.getsockopt(level, name, length)))
            }
            Call::Listen { backlog } => self.listen(Backlog::new(backlog)),
            Call::Ioctl { request, .. } => self.ioctl(request),
            Call::SendTo { flags, address, payload } => self.send_to(flags, &address, payload),
            Call::Shutdown { .. } => refuse(Errno::OPNOTSUPP),
        }
    }

    fn name(hold: &Hold) -> Name {
        hold.name()
    }

    fn bound(&mut self, hold: Hold) -> Reply {
        self.block.bound(hold, State::Unconnected);
        done(Vec::new())
    }

    fn connected(&mut self) -> Owed {
        let Link::Bound { state, .. } = &mut self.block.link else { return Owed::Nothing };
        match std::mem::replace(state, State::Unconnected) {
            State::Connecting { peer, reply: Pending::Reply } => {
                *state = State::Connected { peer };
                Owed::Reply(done(Vec::new()))
            }
            State::Connecting { peer, reply: Pending::Fill } => {
                *state = State::Established { peer, filler: Filler::Awaited };
                Owed::Nothing
            }
            State::Connecting { peer, reply: Pending::Filled { count } } => {
                *state = State::Established { peer, filler: Filler::Discarded };
                Owed::Discard { count }
            }
            unchanged @ (State::Unconnected
            | State::Refused { .. }
            | State::Established { .. }
            | State::Connected { .. }
            | State::Listening { .. }) => {
                *state = unchanged;
                Owed::Nothing
            }
        }
    }

    fn failed(&mut self, errno: Errno) -> Owed {
        let Link::Bound { state, .. } = &mut self.block.link else { return Owed::Nothing };
        match std::mem::replace(state, State::Unconnected) {
            State::Connecting { reply: Pending::Reply, .. } => {
                self.error = None;
                Owed::Reply(failed(errno))
            }
            State::Connecting { reply: Pending::Fill, .. } => {
                *state = State::Refused { filler: Filler::Awaited };
                self.error = Some(errno);
                Owed::Nothing
            }
            State::Connecting { reply: Pending::Filled { count }, .. } => {
                *state = State::Refused { filler: Filler::Discarded };
                self.error = Some(errno);
                Owed::Discard { count }
            }
            unchanged @ (State::Unconnected
            | State::Refused { .. }
            | State::Established { .. }
            | State::Connected { .. }
            | State::Listening { .. }) => {
                *state = unchanged;
                Owed::Nothing
            }
        }
    }

    fn reading(&self) -> Reading {
        let Link::Bound { state, .. } = &self.block.link else { return Reading::Nothing };
        match state {
            State::Connected { .. } | State::Established { filler: Filler::Discarded, .. } => {
                Reading::Packets
            }
            State::Unconnected
            | State::Connecting { .. }
            | State::Refused { .. }
            | State::Established { filler: Filler::Awaited, .. }
            | State::Listening { .. } => Reading::Nothing,
        }
    }

    fn written(&self, packet: Bytes) -> Written {
        match (self.block.pidincl, packet.first()) {
            (Pidincl::Off, _) => Written::Send(packet),
            (Pidincl::On, Some(&pid)) if pid == u8::from(self.pid) => {
                Written::Send(packet.slice(1..))
            }
            (Pidincl::On, Some(_) | None) => Written::Dropped,
        }
    }

    fn received(&self, packet: Bytes) -> Bytes {
        match self.block.pidincl {
            Pidincl::Off => packet,
            Pidincl::On => Bytes::from([&[u8::from(self.pid)][..], &packet].concat()),
        }
    }

    fn rang(&self, caller: &Caller, waiting: u32, interfaces: &Interfaces) -> Rang<Self> {
        let Some(backlog) = self.backlog() else { return Rang::Refuse };
        let Queue::Room = backlog.queue(waiting) else { return Rang::Refuse };
        let Some(port) = arrived_on(&caller.link.port, interfaces) else { return Rang::Refuse };
        let Ok(settings) = self.block.options.answering(self.pid) else { return Rang::Refuse };
        let socket = self.accepted(caller, port);
        let caller = Sockaddr::peer(caller.remote, &caller.via).write().to_vec();
        Rang::Answer(Box::new(Answer { settings, socket, caller }))
    }

    fn circuit_info(&self, form: InfoForm, status: &CircuitStatus<Ax25>) -> Reply {
        let effective = &status.established.effective;
        let info = Info {
            snd_q: status.figures.unsent,
            paclen: effective.paclen,
            window: effective.window,
            ..Info::new(&self.block.options.values, DataLink::Connected)
        };
        done(info.write(form))
    }

    fn connect_failed(why: &packet::NotConnected<Ax25>) -> Errno {
        ax25::connect_failed(why)
    }
}

impl Seqpacket {
    fn bind(
        &mut self,
        octets: &[u8],
        association: Option<station::Id>,
        interfaces: &Interfaces,
    ) -> Decision<Self> {
        match self.block.hold(octets, association, interfaces) {
            Ok(hold) => Decision::Hold(hold),
            Err(errno) => refuse(errno),
        }
    }

    fn connect(&mut self, octets: &[u8], mode: Mode) -> Decision<Self> {
        let given = match Given::read(octets) {
            Ok(given) => given,
            Err(errno) => return refuse(errno),
        };
        let ControlBlock { port, link, options, .. } = &mut self.block;
        let Link::Bound { address, state } = link else { return refuse(Errno::INVAL) };
        if let Restart::Answered(decision) = restart(state) {
            return decision;
        }
        let place = match place(given, *address, port, self.pid, options) {
            Ok(place) => place,
            Err(errno) => return refuse(errno),
        };
        let peer = Peer { destination: place.dial.destination, via: place.dial.via.clone() };
        match mode {
            Mode::Blocking => {
                *state = State::Connecting { peer, reply: Pending::Reply };
                Decision::Place(place)
            }
            Mode::Nonblocking => {
                *state = State::Connecting { peer, reply: Pending::Fill };
                Decision::ReplyAndPlace { reply: Reply::Fill, place }
            }
        }
    }

    fn filled(&mut self, count: u32) -> Decision<Self> {
        let Link::Bound { state, .. } = &mut self.block.link else { return refuse(Errno::INVAL) };
        match state {
            State::Connecting { reply: reply @ Pending::Fill, .. } => {
                *reply = Pending::Filled { count };
                refuse(Errno::INPROGRESS)
            }
            State::Refused { filler: filler @ Filler::Awaited }
            | State::Established { filler: filler @ Filler::Awaited, .. } => {
                *filler = Filler::Discarded;
                Decision::ReplyAndDiscard { reply: failed(Errno::INPROGRESS), count }
            }
            State::Unconnected
            | State::Connecting { .. }
            | State::Refused { .. }
            | State::Established { .. }
            | State::Connected { .. }
            | State::Listening { .. } => refuse(Errno::INVAL),
        }
    }

    fn listen(&mut self, backlog: Backlog) -> Decision<Self> {
        let Link::Bound { state, .. } = &mut self.block.link else {
            return refuse(Errno::OPNOTSUPP);
        };
        match state {
            State::Unconnected | State::Refused { filler: Filler::Discarded } => {
                *state = State::Listening { backlog };
                Decision::ReplyAndListen { reply: done(Vec::new()) }
            }
            State::Connecting { .. }
            | State::Refused { filler: Filler::Awaited }
            | State::Established { .. }
            | State::Connected { .. }
            | State::Listening { .. } => refuse(Errno::OPNOTSUPP),
        }
    }

    fn backlog(&self) -> Option<Backlog> {
        match &self.block.link {
            Link::Bound { state: State::Listening { backlog }, .. } => Some(*backlog),
            Link::Unbound | Link::Bound { .. } => None,
        }
    }

    fn accepted(&self, caller: &Caller, port: Port) -> Self {
        let peer = Peer { destination: caller.remote, via: caller.via.clone() };
        let block = ControlBlock {
            port: On::Port(port),
            link: Link::Bound { address: caller.local, state: State::Connected { peer } },
            options: self.block.options.clone(),
            pidincl: self.block.pidincl,
        };
        Self { pid: self.pid, block, error: None }
    }

    fn ioctl(&self, request: u64) -> Decision<Self> {
        let form = match InfoForm::read(request) {
            Ok(form) => form,
            Err(errno) => return refuse(errno),
        };
        let data_link = match &self.block.link {
            Link::Bound { state: State::Established { .. } | State::Connected { .. }, .. } => {
                return Decision::Status(form);
            }
            Link::Bound { state: State::Connecting { .. }, .. } => DataLink::AwaitingConnection,
            Link::Unbound | Link::Bound { .. } => DataLink::Disconnected,
        };
        Decision::Reply(done(self.block.info(data_link, form)))
    }

    fn getname(&self, call: &Call) -> Reply {
        if matches!(call, Call::GetSockName) {
            return self.block.getsockname();
        }
        match self.peer() {
            Some(peer) => done(Sockaddr::peer(peer.destination, &peer.via).write().to_vec()),
            None => failed(Errno::NOTCONN),
        }
    }

    fn peer(&self) -> Option<&Peer> {
        match &self.block.link {
            Link::Bound {
                state: State::Established { peer, .. } | State::Connected { peer },
                ..
            } => Some(peer),
            Link::Unbound | Link::Bound { .. } => None,
        }
    }

    fn setsockopt(
        &mut self,
        level: i32,
        name: i32,
        value: &[u8],
        interfaces: &Interfaces,
    ) -> Decision<Self> {
        let reply = done(Vec::new());
        match self.block.setsockopt(level, name, value, interfaces) {
            Ok(Set::Circuit(circuit)) if self.peer().is_some() => {
                Decision::ReplyAndChange { reply, setting: circuit.setting() }
            }
            Ok(Set::Circuit(_) | Set::Own) => Decision::Reply(reply),
            Err(errno) => refuse(errno),
        }
    }

    fn send_to(&self, flags: i32, octets: &[u8], payload: Vec<u8>) -> Decision<Self> {
        match self.sent(flags, octets, payload) {
            Ok(decision) => decision,
            Err(errno) => refuse(errno),
        }
    }

    fn sent(&self, flags: i32, octets: &[u8], payload: Vec<u8>) -> Result<Decision<Self>, Errno> {
        sending_flags(flags)?;
        let Sending { state, .. } = self.block.sending(payload.len())?;
        let destination = Sockaddr::read(octets)?.address();
        let reply = Reply::Done { result: payload.len() as i64, data: Vec::new() };
        match state {
            State::Established { peer, .. } | State::Connected { peer }
                if peer.destination == destination =>
            {
                Ok(match socket::State::written(self, Bytes::from(payload)) {
                    Written::Send(packet) => Decision::ReplyAndWrite { reply, packet },
                    Written::Dropped => Decision::Reply(reply),
                })
            }
            State::Connecting { peer, .. } if peer.destination == destination => {
                Err(Errno::NOTCONN)
            }
            State::Unconnected
            | State::Connecting { .. }
            | State::Refused { .. }
            | State::Established { .. }
            | State::Connected { .. }
            | State::Listening { .. } => Err(Errno::ISCONN),
        }
    }

    fn getsockopt(&mut self, level: i32, name: i32, length: u32) -> Result<Vec<u8>, Errno> {
        let identity = Identity {
            kind: libc::SOCK_SEQPACKET,
            protocol: u8::from(self.pid),
            accepting: self.backlog().is_some(),
        };
        self.block.getsockopt(level, name, length, identity, &mut self.error)
    }
}

impl<S> ControlBlock<S> {
    fn new() -> Self {
        Self {
            port: On::EveryPort,
            link: Link::Unbound,
            options: Options::default(),
            pidincl: Pidincl::default(),
        }
    }

    fn hold(
        &self,
        octets: &[u8],
        association: Option<station::Id>,
        interfaces: &Interfaces,
    ) -> Result<Hold, Errno> {
        let given = Sockaddr::read(octets)?;
        let Link::Unbound = self.link else { return Err(Errno::INVAL) };
        let on = match &self.port {
            On::Port(port) => On::Port(port.clone()),
            On::EveryPort => found(&given, interfaces)?,
        };
        Ok(Hold { address: association.unwrap_or(given.address()), on })
    }

    fn bound(&mut self, hold: Hold, state: S) {
        if let (On::EveryPort, On::Port(_)) = (&self.port, &hold.on) {
            self.options = Options::default();
        }
        self.port = hold.on;
        self.link = Link::Bound { address: hold.address, state };
    }

    fn sending(&self, length: usize) -> Result<Sending<'_, S>, Errno> {
        let Link::Bound { address, state } = &self.link else { return Err(Errno::ADDRNOTAVAIL) };
        let On::Port(port) = &self.port else { return Err(Errno::NETUNREACH) };
        if length > AX25_MTU as usize {
            return Err(Errno::MSGSIZE);
        }
        Ok(Sending { address: *address, port, state })
    }

    fn info(&self, data_link: DataLink, form: InfoForm) -> Vec<u8> {
        Info::new(&self.options.values, data_link).write(form)
    }

    fn getsockname(&self) -> Reply {
        let port = match &self.port {
            On::Port(port) => Slot::Address(port.id),
            On::EveryPort => Slot::Null,
        };
        let name = match &self.link {
            Link::Unbound => ax25::unbound_name(port),
            Link::Bound { address, .. } => Sockaddr::name(*address, port).write(),
        };
        done(name.to_vec())
    }

    fn setsockopt(
        &mut self,
        level: i32,
        name: i32,
        value: &[u8],
        interfaces: &Interfaces,
    ) -> Result<Set, Errno> {
        if level != SOL_AX25 {
            return Err(Errno::NOPROTOOPT);
        }
        match ax25::Sockopt::read(name, value, self.options.values.version())? {
            ax25::Sockopt::Circuit(circuit) => {
                self.options.set(circuit);
                Ok(Set::Circuit(circuit))
            }
            ax25::Sockopt::Own(own) => self.set_own(own, interfaces).map(|()| Set::Own),
        }
    }

    fn set_own(&mut self, own: Own, interfaces: &Interfaces) -> Result<(), Errno> {
        match own {
            Own::Backoff(backoff) => self.options.backoff = backoff,
            Own::Pidincl(pidincl) => self.pidincl = pidincl,
            Own::BindToDevice(device) => self.bind_to_device(&device, interfaces)?,
        }
        Ok(())
    }

    fn bind_to_device(&mut self, device: &Device, interfaces: &Interfaces) -> Result<(), Errno> {
        let Link::Unbound = self.link else { return Err(Errno::ADDRNOTAVAIL) };
        let named =
            str::from_utf8(device.as_bytes()).ok().and_then(|name| interfaces.by_name(name));
        let port = named.and_then(Port::of).ok_or(Errno::NODEV)?;
        if let On::Port(current) = &self.port
            && *current == port
        {
            return Ok(());
        }
        self.options = Options::default();
        self.port = On::Port(port);
        Ok(())
    }

    fn getsockopt(
        &self,
        level: i32,
        name: i32,
        length: u32,
        identity: Identity,
        error: &mut Option<Errno>,
    ) -> Result<Vec<u8>, Errno> {
        match level {
            SOL_AX25 => self.ax25_option(name, length),
            libc::SOL_SOCKET => identity.option(name, length, error),
            _ => Err(Errno::NOPROTOOPT),
        }
    }

    fn ax25_option(&self, name: i32, length: u32) -> Result<Vec<u8>, Errno> {
        let room = Room::new(length)?;
        let option = match SockoptName::read(name)? {
            SockoptName::Circuit(name) => ax25::Sockopt::Circuit(self.options.values.get(name)),
            SockoptName::Own(OwnName::Backoff) => {
                ax25::Sockopt::Own(Own::Backoff(self.options.backoff))
            }
            SockoptName::Own(OwnName::Pidincl) => ax25::Sockopt::Own(Own::Pidincl(self.pidincl)),
            SockoptName::Own(OwnName::BindToDevice) => {
                ax25::Sockopt::Own(Own::BindToDevice(self.device()))
            }
        };
        Ok(option.write(room))
    }

    fn device(&self) -> Device {
        match &self.port {
            On::Port(port) => Device::from(&port.interface),
            On::EveryPort => Device::default(),
        }
    }
}

impl Options {
    fn set(&mut self, circuit: Circuit) {
        self.set.insert(circuit.name());
        self.values.set(circuit);
    }

    fn settings(&self, pid: ClientPid) -> Result<Settings<Setting>, Conflict> {
        let set = self.set.iter().map(|&name| self.values.get(name).setting());
        Settings::new([Setting::Pid(pid)].into_iter().chain(set).collect())
    }

    fn answering(&self, pid: ClientPid) -> Result<Settings<Setting>, Conflict> {
        let set = self.set.iter().filter(|name| !LEFT_TO_PACKETD.contains(name));
        let set = set.map(|&name| self.values.get(name).setting());
        Settings::new([Setting::Pid(pid)].into_iter().chain(set).collect())
    }
}

impl Identity {
    fn option(self, name: i32, length: u32, error: &mut Option<Errno>) -> Result<Vec<u8>, Errno> {
        let length = SocketLength::new(length)?;
        let value = match name {
            libc::SO_TYPE => self.kind,
            libc::SO_DOMAIN => libc::AF_AX25,
            libc::SO_PROTOCOL => i32::from(self.protocol),
            libc::SO_ACCEPTCONN => i32::from(self.accepting),
            libc::SO_ERROR => error.take().map_or(0, Errno::raw_os_error),
            _ => return Err(Errno::NOPROTOOPT),
        };
        Ok(length.int(value))
    }
}

impl Peer {
    fn of(sockaddr: &Sockaddr) -> Result<Self, Errno> {
        Ok(Self { destination: sockaddr.address(), via: sockaddr.path()? })
    }
}

fn sending_flags(flags: i32) -> Result<(), Errno> {
    if flags & !SENDING_FLAGS != 0 {
        return Err(Errno::INVAL);
    }
    Ok(())
}

fn restart(state: &mut State) -> Restart {
    match state {
        State::Connecting { .. } => Restart::Answered(refuse(Errno::INPROGRESS)),
        State::Established { peer, .. } => {
            *state = State::Connected { peer: peer.clone() };
            Restart::Answered(Decision::Reply(done(Vec::new())))
        }
        State::Refused { .. } => {
            *state = State::Unconnected;
            Restart::Answered(refuse(Errno::CONNREFUSED))
        }
        State::Connected { .. } | State::Listening { .. } => {
            Restart::Answered(refuse(Errno::ISCONN))
        }
        State::Unconnected => Restart::Place,
    }
}

fn place(
    given: Given<'_>,
    from: station::Id,
    port: &On,
    pid: ClientPid,
    options: &Options,
) -> Result<Place<Ax25>, Errno> {
    let sockaddr = given.sockaddr()?;
    let via = sockaddr.path()?;
    let On::Port(port) = port else { return Err(Errno::HOSTUNREACH) };
    let options = options.settings(pid).map_err(|_| Errno::INVAL)?;
    let dial = Dial {
        destination: sockaddr.address(),
        ssid: None,
        via,
        port: Some(port.name.clone()),
        mode: None,
        options,
    };
    let from = Name { address: from, ports: Ports::One(port.name.clone()) };
    Ok(Place { from, dial })
}

fn arrived_on(port: &port::Name, interfaces: &Interfaces) -> Option<Port> {
    interfaces.iter().filter_map(Port::of).find(|arrived| arrived.name == *port)
}

fn found(given: &Sockaddr, interfaces: &Interfaces) -> Result<On, Errno> {
    let named = match given.digipeaters() {
        [Slot::Null] => return Ok(On::EveryPort),
        [Slot::Address(port)] => *port,
        _ => given.address(),
    };
    let interface = interfaces.by_address(Address::Ax25(named));
    interface.and_then(Port::of).map(On::Port).ok_or(Errno::ADDRNOTAVAIL)
}

fn done(data: Vec<u8>) -> Reply {
    Reply::Done { result: 0, data }
}

fn refuse(errno: Errno) -> Decision<Seqpacket> {
    Decision::Reply(failed(errno))
}

fn replied(result: Result<Vec<u8>, Errno>) -> Reply {
    match result {
        Ok(data) => done(data),
        Err(errno) => failed(errno),
    }
}

#[cfg(test)]
mod tests;
