// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use rax25_wire::{Call, Monotonic, Reply};
use rustix::io::Errno;
use urf::packet;
use urf::types::{port, station};
use urf::wire::ax25::{Behalf, Caller, ClientPid, Dial, Path, Received, Setting};
use urf::wire::calls::{Ax25, Bind, CircuitStatus, Never};
use urf::wire::{self, Conflict, Settings};

use crate::config::{self, Address};
use crate::interfaces::{Interface, Interfaces};
use crate::linux::ax25::{
    self, Action, Admin, AdminName, Backoff, CircuitOption, CircuitOptionName, CircuitOptions,
    Control, DataLink, Device, Iamdigi, Info, InfoForm, Ioctl, IpMode, Pidincl, Room, SOL_AX25,
    Slot, Sockaddr, SockaddrOctets, SocketOption, SocketOptionName, SockoptName,
};
use crate::linux::proc::{Ax25Socket, NeighborNumbers};
use crate::linux::{self, AX25_MTU, Backlog, Queue, SocketLength};
use crate::names::{self, Take};
use crate::pair::Cookie;
use crate::routes::Change;
use crate::socket::seqpacket::{self, Filler, Mode, Restart, SocketLevel};
use crate::socket::{
    self, Administered, Answer, Ask, CallDecision, ConnectOutcome, Controlled, Decision, Place,
    Privilege, Reading, Written, done, failed, refuse, replied,
};

pub(crate) mod datagram;

pub(crate) use datagram::{Datagram, Type};

const LEFT_TO_PACKETD: [CircuitOptionName; 2] =
    [CircuitOptionName::Window, CircuitOptionName::Extseq];
const SENDING_FLAGS: i32 = libc::MSG_DONTWAIT | libc::MSG_EOR;
const ROUND_TRIPS_PER_T1: u32 = 2;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Holding {
    Station(Hold),
    Digipeater { hold: Hold, backlog: Backlog },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Name {
    pub(crate) address: station::Id,
    pub(crate) ports: Ports,
    pub(crate) role: Role,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Role {
    Station,
    Digipeater,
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
    role: Role,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ControlBlock<S> {
    port: On,
    binding: Binding<S>,
    options: Options,
    pidincl: Pidincl,
    iamdigi: Iamdigi,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Options {
    values: CircuitOptions,
    set: BTreeSet<CircuitOptionName>,
    backoff: Backoff,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Binding<S> {
    Unbound,
    Bound { address: station::Id, state: S },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Set {
    Circuit(CircuitOption),
    Socket,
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

type State = seqpacket::State<Peer>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Peer {
    destination: station::Id,
    via: Path,
    repeated: usize,
}

impl Port {
    fn of(interface: &Interface) -> Option<Self> {
        match &interface.addressing {
            config::Addressing::Ax25 { port, id } => {
                Some(Self { interface: interface.name.clone(), name: port.clone(), id: *id })
            }
            config::Addressing::Netrom { .. } | config::Addressing::Rose { .. } => None,
        }
    }
}

impl Hold {
    pub(crate) fn name(&self, role: Role) -> Name {
        let ports = match &self.on {
            On::Port(port) => Ports::One(port.name.clone()),
            On::EveryPort => Ports::Every,
        };
        Name { address: self.address, ports, role }
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let role = match self.role {
            Role::Station => "",
            Role::Digipeater => " as a digipeater",
        };
        match &self.ports {
            Ports::One(port) => write!(f, "{}{role} on {port}", self.address),
            Ports::Every => write!(f, "{}{role} on every port", self.address),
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
        let name = match name.role {
            Role::Station => wire::ax25::Name::new(name.address.into(), ports),
            Role::Digipeater => wire::ax25::Name::digipeater(name.address, ports),
        };
        Bind { name, backlog: None, answer_time: None }
    }

    fn takes(receiving: &datagram::Receiving, packet: &Received) -> Take {
        receiving.takes(packet)
    }

    fn fallback(_: &Name) -> Option<Name> {
        None
    }
}

impl Seqpacket {
    pub(crate) fn new(pid: ClientPid) -> Self {
        Self { pid, block: ControlBlock::new(), error: None, role: Role::Station }
    }
}

impl socket::Seqpacket for Seqpacket {
    type Protocol = Ax25;
    type Hold = Holding;
    type Status = InfoForm;
    type Identity = Never;

    fn decide(
        &mut self,
        call: Call,
        association: Option<station::Id>,
        privilege: Privilege,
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
            Call::Ioctl { request, argument } => {
                self.ioctl(request, &argument, privilege, interfaces)
            }
            Call::SendTo { flags, address, payload } => self.send_to(flags, &address, payload),
            Call::Shutdown { .. } => refuse(Errno::OPNOTSUPP),
        }
    }

    fn name(holding: &Holding) -> Name {
        match holding {
            Holding::Station(hold) => hold.name(Role::Station),
            Holding::Digipeater { hold, .. } => hold.name(Role::Digipeater),
        }
    }

    fn bound(&mut self, holding: Holding) -> Reply {
        match holding {
            Holding::Station(hold) => {
                self.block.bound(hold, State::Unconnected);
                self.role = Role::Station;
            }
            Holding::Digipeater { hold, backlog } => {
                self.block.bound(hold, State::Listening { backlog });
                self.role = Role::Digipeater;
            }
        }
        done(Vec::new())
    }

    fn connected(&mut self) -> ConnectOutcome {
        let Binding::Bound { state, .. } = &mut self.block.binding else {
            return ConnectOutcome::Nothing;
        };
        state.connected()
    }

    fn failed(&mut self, errno: Errno) -> ConnectOutcome {
        let Binding::Bound { state, .. } = &mut self.block.binding else {
            return ConnectOutcome::Nothing;
        };
        state.failed(errno, &mut self.error)
    }

    fn reading(&self) -> Reading {
        let Binding::Bound { state, .. } = &self.block.binding else { return Reading::Nothing };
        state.reading()
    }

    fn written(&self, packet: Bytes) -> Written<Never> {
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

    fn qualified(&self, data: Never) -> Bytes {
        match data {}
    }

    fn decide_call(
        &self,
        caller: &Caller,
        waiting: u32,
        interfaces: &Interfaces,
    ) -> CallDecision<Self> {
        let Some(backlog) = self.backlog() else { return CallDecision::Refuse };
        let Queue::Room = backlog.queue(waiting) else { return CallDecision::Refuse };
        let Some(port) = arrived_on(&caller.link.port, interfaces) else {
            return CallDecision::Refuse;
        };
        let Ok(settings) = self.block.options.answering(self.pid) else {
            return CallDecision::Refuse;
        };
        let Some(peer) = self.peer_of(caller) else { return CallDecision::Refuse };
        let called = caller.local;
        let caller = peer.sockaddr().write().to_vec();
        let socket = self.accepted(called, peer, port);
        CallDecision::Answer(Box::new(Answer { settings, socket, caller }))
    }

    fn circuit_info(&self, form: InfoForm, status: &CircuitStatus<Ax25>) -> Reply {
        done(self.connected_info(status).write(form))
    }

    fn identity_info(&self, asked: Never, _: &wire::station::Identity) -> Reply {
        match asked {}
    }

    fn connect_failed(why: &packet::NotConnected<Ax25>) -> Errno {
        ax25::connect_failed(why)
    }

    fn line(
        &self,
        cookie: Cookie,
        status: Option<&CircuitStatus<Ax25>>,
        _: &Interfaces,
        _: &NeighborNumbers,
    ) -> Option<String> {
        let Binding::Bound { address, state } = &self.block.binding else { return None };
        let info = match status {
            Some(status) => self.connected_info(status),
            None => Info::new(&self.block.options.values, self.data_link()),
        };
        let round_trip = status.and_then(|status| status.figures.round_trip);
        Some(self.block.line(cookie, *address, state.destination(), info, round_trip))
    }

    fn ended(&mut self, closed: &packet::Closed<Ax25>, at: Monotonic) {
        self.end(at, linux::pending_error(closed, |ended| ax25::ended(*ended)));
    }

    fn empty_read(&mut self, entered: Monotonic) -> Reply {
        match &self.block.binding {
            Binding::Bound { state, .. } => state.empty_read(entered, &mut self.error),
            Binding::Unbound => failed(Errno::NOTCONN),
        }
    }

    fn controlled(&mut self, control: &Control, at: Monotonic) -> Controlled<Setting> {
        if !self.block.holds(control) {
            return Controlled::Elsewhere;
        }
        let Action::Set { name, value } = control.action else {
            self.end(at, Some(Errno::NETRESET));
            return Controlled::Kill;
        };
        match CircuitOption::new(name, value, self.block.options.values.version()) {
            Ok(circuit) => {
                self.block.options.set(circuit);
                Controlled::Change(circuit.setting())
            }
            Err(errno) => Controlled::Refused(errno),
        }
    }
}

impl Seqpacket {
    fn end(&mut self, at: Monotonic, pending: Option<Errno>) {
        if let Binding::Bound { state, .. } = &mut self.block.binding {
            *state = State::Ended { at };
        }
        self.error = pending;
    }

    fn bind(
        &mut self,
        octets: &[u8],
        association: Option<station::Id>,
        interfaces: &Interfaces,
    ) -> Decision<Self> {
        match self.block.hold(octets, association, interfaces) {
            Ok(hold) => Decision::Hold(Holding::Station(hold)),
            Err(errno) => refuse(errno),
        }
    }

    fn connect(&mut self, octets: &[u8], mode: Mode) -> Decision<Self> {
        let given = match SockaddrOctets::read(octets) {
            Ok(given) => given,
            Err(errno) => return refuse(errno),
        };
        let ControlBlock { port, binding, options, iamdigi, .. } = &mut self.block;
        let Binding::Bound { address, state } = binding else { return refuse(Errno::INVAL) };
        if let Restart::Answered(decision) = state.restart(Errno::INPROGRESS) {
            return decision;
        }
        let peer = match given.sockaddr().and_then(|sockaddr| Peer::called(&sockaddr, *iamdigi)) {
            Ok(peer) => peer,
            Err(errno) => return refuse(errno),
        };
        let place = match place(&peer, *address, port, self.pid, options) {
            Ok(place) => place,
            Err(errno) => return refuse(errno),
        };
        state.connecting(peer, place, mode)
    }

    fn filled(&mut self, count: u32) -> Decision<Self> {
        let Binding::Bound { state, .. } = &mut self.block.binding else {
            return refuse(Errno::INVAL);
        };
        state.filled(count)
    }

    fn listen(&mut self, backlog: Backlog) -> Decision<Self> {
        let ControlBlock { port, binding, iamdigi, .. } = &mut self.block;
        let Binding::Bound { address, state } = binding else {
            return refuse(Errno::OPNOTSUPP);
        };
        match state {
            State::Unconnected | State::Refused { filler: Filler::Discarded } => match iamdigi {
                Iamdigi::Off => {
                    *state = State::Listening { backlog };
                    Decision::ReplyAndListen { reply: done(Vec::new()) }
                }
                Iamdigi::On => {
                    let hold = Hold { address: *address, on: port.clone() };
                    Decision::HoldAndListen(Holding::Digipeater { hold, backlog })
                }
            },
            State::Connecting { .. }
            | State::Refused { filler: Filler::Awaited }
            | State::Established { .. }
            | State::Connected { .. }
            | State::Listening { .. }
            | State::Ended { .. } => refuse(Errno::OPNOTSUPP),
        }
    }

    fn backlog(&self) -> Option<Backlog> {
        match &self.block.binding {
            Binding::Bound { state, .. } => state.backlog(),
            Binding::Unbound => None,
        }
    }

    fn peer_of(&self, caller: &Caller) -> Option<Peer> {
        let Binding::Bound { address, .. } = &self.block.binding else { return None };
        match self.role {
            Role::Station => {
                Some(Peer { destination: caller.remote, via: caller.via.clone(), repeated: 0 })
            }
            Role::Digipeater => {
                let repeated = [&caller.behind[..], &[*address]].concat();
                let via = Path::new([&repeated[..], &caller.via[..]].concat()).ok()?;
                Some(Peer { destination: caller.remote, via, repeated: repeated.len() })
            }
        }
    }

    fn accepted(&self, called: station::Id, peer: Peer, port: Port) -> Self {
        let block = ControlBlock {
            port: On::Port(port),
            binding: Binding::Bound { address: called, state: State::Connected { peer } },
            options: self.block.options.clone(),
            pidincl: self.block.pidincl,
            iamdigi: self.block.iamdigi,
        };
        Self { pid: self.pid, block, error: None, role: self.role }
    }

    fn ioctl(
        &self,
        request: u64,
        argument: &[u8],
        privilege: Privilege,
        interfaces: &Interfaces,
    ) -> Decision<Self> {
        match Ioctl::read(request, argument) {
            Ok(Ioctl::Info(form)) => self.info(form),
            Ok(Ioctl::Uid(id)) => Decision::Ask(Ask::Uid(id)),
            Ok(Ioctl::ChangeAssociations) => refuse(Errno::PERM),
            Ok(Ioctl::Admin(name)) => administered(name, argument, privilege, interfaces)
                .map_or_else(refuse, Decision::from),
            Err(errno) => refuse(errno),
        }
    }

    fn info(&self, form: InfoForm) -> Decision<Self> {
        match self.data_link() {
            DataLink::Connected => Decision::Ask(Ask::Status(form)),
            data_link => Decision::Reply(done(self.block.info(data_link, form))),
        }
    }

    fn data_link(&self) -> DataLink {
        match &self.block.binding {
            Binding::Bound {
                state: State::Established { .. } | State::Connected { .. }, ..
            } => DataLink::Connected,
            Binding::Bound { state: State::Connecting { .. }, .. } => DataLink::AwaitingConnection,
            Binding::Unbound | Binding::Bound { .. } => DataLink::Disconnected,
        }
    }

    fn connected_info(&self, status: &CircuitStatus<Ax25>) -> Info {
        let effective = &status.established.effective;
        Info {
            snd_q: status.figures.unsent,
            paclen: effective.paclen,
            window: effective.window,
            ..Info::new(&self.block.options.values, DataLink::Connected)
        }
    }

    fn getname(&self, call: &Call) -> Reply {
        if matches!(call, Call::GetSockName) {
            return self.block.getsockname();
        }
        match self.peer() {
            Some(peer) => done(peer.sockaddr().write().to_vec()),
            None => failed(Errno::NOTCONN),
        }
    }

    fn peer(&self) -> Option<&Peer> {
        match &self.block.binding {
            Binding::Bound { state, .. } => state.peer(),
            Binding::Unbound => None,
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
            Ok(Set::Circuit(_) | Set::Socket) => Decision::Reply(reply),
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
                Ok(match socket::Seqpacket::written(self, Bytes::from(payload)) {
                    Written::Send(packet) => Decision::ReplyAndWrite { reply, packet },
                    Written::Dropped => Decision::Reply(reply),
                })
            }
            State::Connecting { peer, .. } if peer.destination == destination => {
                Err(Errno::NOTCONN)
            }
            State::Ended { .. } => Err(Errno::PIPE),
            State::Unconnected
            | State::Connecting { .. }
            | State::Refused { .. }
            | State::Established { .. }
            | State::Connected { .. }
            | State::Listening { .. } => Err(Errno::ISCONN),
        }
    }

    fn getsockopt(&mut self, level: i32, name: i32, length: u32) -> Result<Vec<u8>, Errno> {
        match level {
            SOL_AX25 => self.block.ax25_option(name, length),
            libc::SOL_SOCKET => {
                let level = SocketLevel {
                    domain: libc::AF_AX25,
                    protocol: i32::from(u8::from(self.pid)),
                    acceptconn: self.backlog().is_some(),
                };
                seqpacket::socket_option(name, length, level, &mut self.error)
            }
            _ => Err(Errno::NOPROTOOPT),
        }
    }
}

impl<S> ControlBlock<S> {
    fn new() -> Self {
        Self {
            port: On::EveryPort,
            binding: Binding::Unbound,
            options: Options::default(),
            pidincl: Pidincl::default(),
            iamdigi: Iamdigi::default(),
        }
    }

    fn hold(
        &self,
        octets: &[u8],
        association: Option<station::Id>,
        interfaces: &Interfaces,
    ) -> Result<Hold, Errno> {
        let given = Sockaddr::read(octets)?;
        let Binding::Unbound = self.binding else { return Err(Errno::INVAL) };
        let on = match &self.port {
            On::Port(port) => On::Port(port.clone()),
            On::EveryPort => port_for_bind(&given, interfaces)?,
        };
        Ok(Hold { address: association.unwrap_or(given.address()), on })
    }

    fn bound(&mut self, hold: Hold, state: S) {
        if let (On::EveryPort, On::Port(_)) = (&self.port, &hold.on) {
            self.options = Options::default();
        }
        self.port = hold.on;
        self.binding = Binding::Bound { address: hold.address, state };
    }

    fn sending(&self, length: usize) -> Result<Sending<'_, S>, Errno> {
        let Binding::Bound { address, state } = &self.binding else {
            return Err(Errno::ADDRNOTAVAIL);
        };
        let On::Port(port) = &self.port else { return Err(Errno::NETUNREACH) };
        if length > AX25_MTU as usize {
            return Err(Errno::MSGSIZE);
        }
        Ok(Sending { address: *address, port, state })
    }

    fn info(&self, data_link: DataLink, form: InfoForm) -> Vec<u8> {
        Info::new(&self.options.values, data_link).write(form)
    }

    fn line(
        &self,
        cookie: Cookie,
        source: station::Id,
        peer: Option<&Peer>,
        info: Info,
        round_trip: Option<Duration>,
    ) -> String {
        let device = match &self.port {
            On::Port(port) => Some(port.interface.as_str()),
            On::EveryPort => None,
        };
        let round_trip = round_trip.map_or(info.t1 / ROUND_TRIPS_PER_T1, |round_trip| {
            u32::try_from(round_trip.as_secs()).unwrap_or(u32::MAX)
        });
        let socket = Ax25Socket {
            magic: cookie.number(),
            device,
            source,
            destination: peer.map(|peer| peer.destination),
            via: peer.map_or(&[][..], |peer| &peer.via[..]),
            repeated: peer.map_or(0, |peer| peer.repeated),
            iamdigi: self.iamdigi,
            info,
            round_trip,
        };
        socket.line()
    }

    fn getsockname(&self) -> Reply {
        let port = match &self.port {
            On::Port(port) => Slot::Address(port.id),
            On::EveryPort => Slot::Null,
        };
        let name = match &self.binding {
            Binding::Unbound => ax25::unbound_name(port),
            Binding::Bound { address, .. } => Sockaddr::name(*address, port).write(),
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
            ax25::Sockopt::Socket(option) => {
                self.set_socket_option(option, interfaces).map(|()| Set::Socket)
            }
        }
    }

    fn set_socket_option(
        &mut self,
        option: SocketOption,
        interfaces: &Interfaces,
    ) -> Result<(), Errno> {
        match option {
            SocketOption::Backoff(backoff) => self.options.backoff = backoff,
            SocketOption::Pidincl(pidincl) => self.pidincl = pidincl,
            SocketOption::Iamdigi(iamdigi) => self.iamdigi = iamdigi,
            SocketOption::BindToDevice(device) => self.bind_to_device(&device, interfaces)?,
        }
        Ok(())
    }

    fn bind_to_device(&mut self, device: &Device, interfaces: &Interfaces) -> Result<(), Errno> {
        let Binding::Unbound = self.binding else { return Err(Errno::ADDRNOTAVAIL) };
        let port = port_named(device, interfaces).ok_or(Errno::NODEV)?;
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
            SockoptName::Socket(SocketOptionName::Backoff) => {
                ax25::Sockopt::Socket(SocketOption::Backoff(self.options.backoff))
            }
            SockoptName::Socket(SocketOptionName::Pidincl) => {
                ax25::Sockopt::Socket(SocketOption::Pidincl(self.pidincl))
            }
            SockoptName::Socket(SocketOptionName::Iamdigi) => {
                ax25::Sockopt::Socket(SocketOption::Iamdigi(self.iamdigi))
            }
            SockoptName::Socket(SocketOptionName::BindToDevice) => {
                ax25::Sockopt::Socket(SocketOption::BindToDevice(self.device()))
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

impl ControlBlock<State> {
    fn holds(&self, control: &Control) -> bool {
        let On::Port(port) = &self.port else { return false };
        let Binding::Bound { address, state } = &self.binding else { return false };
        let Some(peer) = state.peer() else { return false };
        port.id == control.port
            && *address == control.source
            && peer.destination == control.destination
            && peer.via == control.digipeaters
    }
}

impl Options {
    fn set(&mut self, circuit: CircuitOption) {
        self.set.insert(circuit.name());
        self.values.set(circuit);
    }

    fn settings(&self, pid: ClientPid) -> Result<Settings<Setting>, Conflict> {
        let set = self.set.iter().map(|&name| self.values.get(name).setting());
        Settings::new([Setting::Pid(pid)].into_iter().chain(set).collect())
    }

    fn through_digipeater(&self) -> Result<Settings<Setting>, Conflict> {
        Settings::new(self.set.iter().map(|&name| self.values.get(name).setting()).collect())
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
        Ok(Self { destination: sockaddr.address(), via: sockaddr.path()?, repeated: 0 })
    }

    fn called(sockaddr: &Sockaddr, iamdigi: Iamdigi) -> Result<Self, Errno> {
        let repeated = match iamdigi {
            Iamdigi::Off => 0,
            Iamdigi::On => sockaddr.repeated(),
        };
        Ok(Self { repeated, ..Self::of(sockaddr)? })
    }

    fn sockaddr(&self) -> Sockaddr {
        Sockaddr::peer(self.destination, &self.via, self.repeated)
    }
}

fn sending_flags(flags: i32) -> Result<(), Errno> {
    if flags & !SENDING_FLAGS != 0 {
        return Err(Errno::INVAL);
    }
    Ok(())
}

fn place(
    peer: &Peer,
    source: station::Id,
    port: &On,
    pid: ClientPid,
    options: &Options,
) -> Result<Place<Ax25>, Errno> {
    let On::Port(port) = port else { return Err(Errno::HOSTUNREACH) };
    let ports = Ports::One(port.name.clone());
    let Some((&digipeater, behind)) = peer.via[..peer.repeated].split_last() else {
        let options = options.settings(pid).map_err(|_| Errno::INVAL)?;
        let dial = Dial {
            destination: peer.destination,
            ssid: None,
            via: peer.via.clone(),
            port: Some(port.name.clone()),
            mode: None,
            options,
            behalf: None,
        };
        return Ok(Place { from: Name { address: source, ports, role: Role::Station }, dial });
    };
    if pid != ClientPid::TEXT {
        return Err(Errno::INVAL);
    }
    let options = options.through_digipeater().map_err(|_| Errno::INVAL)?;
    let dial = Dial {
        destination: peer.destination,
        ssid: None,
        via: Path::new(peer.via[peer.repeated..].to_vec()).map_err(|_| Errno::INVAL)?,
        port: Some(port.name.clone()),
        mode: None,
        options,
        behalf: Some(Behalf { source, behind: behind.to_vec() }),
    };
    Ok(Place { from: Name { address: digipeater, ports, role: Role::Digipeater }, dial })
}

fn arrived_on(port: &port::Name, interfaces: &Interfaces) -> Option<Port> {
    interfaces.iter().filter_map(Port::of).find(|arrived| arrived.name == *port)
}

fn port_for_bind(given: &Sockaddr, interfaces: &Interfaces) -> Result<On, Errno> {
    let named = match given.digipeaters() {
        [Slot::Null] => return Ok(On::EveryPort),
        [Slot::Address(port)] => *port,
        _ => given.address(),
    };
    port_at(named, interfaces).map(On::Port).ok_or(Errno::ADDRNOTAVAIL)
}

fn port_at(address: station::Id, interfaces: &Interfaces) -> Option<Port> {
    interfaces.by_address(Address::Ax25(address)).and_then(Port::of)
}

fn port_named(device: &Device, interfaces: &Interfaces) -> Option<Port> {
    let named = str::from_utf8(device.as_bytes()).ok().and_then(|name| interfaces.by_name(name));
    named.and_then(Port::of)
}

pub(crate) fn route_port_named(
    device: &Device,
    interfaces: &Interfaces,
) -> Result<port::Name, Errno> {
    port_named(device, interfaces).map(|port| port.name).ok_or(Errno::INVAL)
}

fn route_port_at(address: station::Id, interfaces: &Interfaces) -> Result<port::Name, Errno> {
    port_at(address, interfaces).map(|port| port.name).ok_or(Errno::INVAL)
}

fn administered(
    name: AdminName,
    argument: &[u8],
    privilege: Privilege,
    interfaces: &Interfaces,
) -> Result<Administered, Errno> {
    privilege.admitted()?;
    match Admin::read(name, argument)? {
        Admin::AddRoute(route) => {
            let port = route_port_at(route.port, interfaces)?;
            let address = route.destination;
            Ok(Administered::Route(Change::AddAx25 { port, address, via: route.digipeaters }))
        }
        Admin::DeleteRoute { port, destination } => {
            let port = route_port_at(port, interfaces)?;
            Ok(Administered::Route(Change::RemoveAx25 { port, address: destination }))
        }
        Admin::Control(control) => {
            port_at(control.port, interfaces).ok_or(Errno::NODEV)?;
            Ok(Administered::Control(control))
        }
        Admin::RouteOption { port, mode, .. } => {
            route_port_at(port, interfaces)?;
            ip_mode_taken(mode)
        }
    }
}

fn ip_mode_taken(mode: IpMode) -> Result<Administered, Errno> {
    match mode {
        IpMode::Default => Ok(Administered::Done),
        IpMode::Datagram | IpMode::VirtualCircuit => Err(Errno::OPNOTSUPP),
    }
}

#[cfg(test)]
mod tests;
