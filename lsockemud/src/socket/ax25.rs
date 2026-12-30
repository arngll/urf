// SPDX-License-Identifier: ISC

use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use rax25_wire::{Call, Monotonic, Reply};
use rustix::io::Errno;
use urf::ax25::wire::{self, Behalf, Caller, ClientPid, Dial, Path, Received, Setting, Under};
use urf::packet;
use urf::packet::calls::{Ax25, Bind, CircuitStatus, Never};
use urf::packet::wire::{Conflict, Kind as CircuitKind, Settings};
use urf::station;
use urf::{interface, port};

use crate::associations::Association;
use crate::config::{self, Address};
use crate::interfaces::{Interface, Interfaces};
use crate::linux::ax25::{
    self, Action, Admin, AdminName, Backoff, CircuitOption, CircuitOptionName, CircuitOptions,
    Control, DataLink, Device, FULL, Iamdigi, Info, InfoForm, Ioctl, IpMode, Pidincl, Running,
    SOL_AX25, Slot, Sockaddr, SockaddrOctets, SocketOption, SocketOptionName, SockoptName,
};
use crate::linux::option::Named;
use crate::linux::proc::{Ax25Socket, NeighborNumbers};
use crate::linux::{self, Backlog, OptionLength, Queue};
use crate::names::{self, Origin, Take};
use crate::pair::{Cookie, Inode};
use crate::routes::Change;
use crate::socket::connection::{self, Filler, Mode, Restart, StillConnecting};
use crate::socket::{
    self, AX25_P_SEGMENT, AX25_P_TEXT, Administered, Answer, Ask, CallDecision, Connection as _,
    Controlled, Decision, Place, Privilege, Reported, Written, refuse,
};

pub(crate) mod datagram;

pub(crate) use datagram::{Datagram, Type};

const LEFT_TO_PACKETD: [CircuitOptionName; 2] =
    [CircuitOptionName::Window, CircuitOptionName::Extseq];
const SENDING_FLAGS: i32 = libc::MSG_DONTWAIT | libc::MSG_EOR;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Port {
    pub(crate) interface: interface::Name,
    pub(crate) name: port::Name,
    pub(crate) id: station::Id,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hold {
    pub(crate) address: station::Id,
    pub(crate) on: Ports<Port>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Holding {
    Station(Hold),
    Listener { hold: Hold, iamdigi: Iamdigi, backlog: Backlog },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Name {
    pub(crate) address: station::Id,
    pub(crate) ports: Ports<port::Name>,
    pub(crate) role: Role,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Role {
    Station,
    Digipeater,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Ports<P> {
    One(P),
    Every,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Connection {
    circuit: CircuitKind,
    pid: ClientPid,
    carries: Carries,
    block: ControlBlock<State>,
    error: Option<Errno>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Carries {
    OwnPid,
    EveryPid(Role),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ControlBlock<S> {
    ports: Ports<Port>,
    binding: Binding<S>,
    options: Options,
    pidincl: Pidincl,
    iamdigi: Iamdigi,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Options {
    circuit: CircuitOptions,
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
    Iamdigi(Iamdigi),
    Socket,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sending<'a, S> {
    address: station::Id,
    port: &'a Port,
    state: &'a S,
    mtu: u32,
}

type State = connection::State<Peer>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Peer {
    destination: station::Id,
    via: Path,
    repeated: usize,
    sockaddr: Box<[u8; FULL]>,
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
        Name { address: self.address, ports: self.on.names(), role }
    }
}

impl Ports<Port> {
    fn names(&self) -> Ports<port::Name> {
        match self {
            Self::One(port) => Ports::One(port.name.clone()),
            Self::Every => Ports::Every,
        }
    }
}

impl From<Iamdigi> for Role {
    fn from(iamdigi: Iamdigi) -> Self {
        match iamdigi {
            Iamdigi::Off => Self::Station,
            Iamdigi::On => Self::Digipeater,
        }
    }
}

impl Role {
    fn keeps(self, pid: u8) -> bool {
        match self {
            Self::Station => ClientPid::try_from(pid).is_err(),
            Self::Digipeater => pid == AX25_P_SEGMENT,
        }
    }
}

impl Carries {
    fn asked(pidincl: Pidincl, role: Role) -> Self {
        match pidincl {
            Pidincl::Off => Self::OwnPid,
            Pidincl::On => Self::EveryPid(role),
        }
    }

    fn setting(self, own: ClientPid) -> Setting {
        match self {
            Self::OwnPid => Setting::Pid(own),
            Self::EveryPid(_) => Setting::EveryPid(true),
        }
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
    type Filter = datagram::Filter;

    fn bind(name: &Name) -> Bind<Ax25> {
        let ports = match &name.ports {
            Ports::One(port) => vec![port.clone()],
            Ports::Every => Vec::new(),
        };
        let name = match name.role {
            Role::Station => wire::Name::new(name.address.into(), ports),
            Role::Digipeater => wire::Name::digipeater(name.address, ports),
        };
        Bind { name, backlog: None, answer_time: None }
    }

    fn takes(filter: &datagram::Filter, packet: &Received) -> Take {
        filter.takes(packet)
    }

    fn fallback(_: &Name) -> Option<Name> {
        None
    }
}

impl Connection {
    pub(crate) fn new(circuit: CircuitKind, pid: ClientPid) -> Self {
        Self { circuit, pid, carries: Carries::OwnPid, block: ControlBlock::new(), error: None }
    }
}

impl socket::Connection for Connection {
    type Protocol = Ax25;
    type Peer = Peer;
    type Hold = Holding;
    type Status = InfoForm;
    type Identity = Never;

    const LEVEL: i32 = SOL_AX25;
    const DOMAIN: i32 = libc::AF_AX25;
    const STILL_CONNECTING: StillConnecting = StillConnecting::InProgress;

    fn circuit(&self) -> CircuitKind {
        self.circuit
    }

    fn decide(
        &mut self,
        call: Call,
        association: Association,
        privilege: Privilege,
        interfaces: &Interfaces,
    ) -> Decision<Self> {
        match call {
            Call::SendTo { flags, address, payload } => {
                self.send_to(flags, &address, payload, interfaces).unwrap_or_else(refuse)
            }
            call => connection::decide(self, call, association, privilege, interfaces),
        }
    }

    fn bind(
        &mut self,
        octets: &[u8],
        association: Association,
        _: Privilege,
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno> {
        let hold = self.block.hold(octets, association, interfaces)?;
        Ok(Decision::Hold(Holding::Station(hold)))
    }

    fn connect(
        &mut self,
        octets: &[u8],
        mode: Mode,
        _: Association,
        _: &Interfaces,
    ) -> Result<Decision<Self>, Errno> {
        let given = SockaddrOctets::read(octets)?;
        let ControlBlock { ports, binding, options, pidincl, iamdigi } = &mut self.block;
        let Binding::Bound { address, state } = binding else { return Err(Errno::INVAL) };
        if let Restart::Answered(decision) = state.restart(Self::STILL_CONNECTING) {
            return Ok(decision);
        }
        let peer = Peer::called(given, *iamdigi)?;
        let carries = Carries::asked(*pidincl, peer.placed_from());
        let place = place(&peer, *address, ports, self.circuit, carries, self.pid, options)?;
        self.carries = carries;
        Ok(state.connecting(peer, place, mode))
    }

    fn listen(&mut self, backlog: Backlog, _: &Interfaces) -> Result<Decision<Self>, Errno> {
        let Binding::Bound { address, state } = &self.block.binding else {
            return Err(Errno::OPNOTSUPP);
        };
        match state {
            State::Unconnected | State::Refused { filler: Filler::Discarded } => {
                Ok(self.listening_at(*address, self.block.iamdigi, backlog))
            }
            State::Connecting { .. }
            | State::Refused { filler: Filler::Awaited { .. } }
            | State::Established { .. }
            | State::Connected { .. }
            | State::Closing { .. }
            | State::Listening { .. }
            | State::Ended { .. } => Err(Errno::OPNOTSUPP),
        }
    }

    fn getsockname(&self) -> Reply {
        self.block.getsockname()
    }

    fn getpeername(&self) -> Option<Vec<u8>> {
        self.peer().map(|peer| peer.sockaddr.to_vec())
    }

    fn setsockopt(
        &mut self,
        level: i32,
        name: i32,
        value: &[u8],
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno> {
        self.check_option(name)?;
        let set = self.block.setsockopt(level, name, value, interfaces)?;
        let reply = Reply::done(Vec::new());
        match set {
            Set::Circuit(circuit) if self.peer().is_some() => {
                Ok(Decision::ReplyAndChange { reply, setting: circuit.setting() })
            }
            Set::Iamdigi(iamdigi) => Ok(self.set_iamdigi(iamdigi)),
            Set::Circuit(_) | Set::Socket => Ok(Decision::Reply(reply)),
        }
    }

    fn ioctl(
        &mut self,
        request: u64,
        argument: &[u8],
        privilege: Privilege,
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno> {
        match Ioctl::read(request, argument)? {
            Ioctl::Info(form) => Ok(self.info(form)),
            Ioctl::Uid(id) => Ok(Decision::Ask(Ask::Uid(id))),
            Ioctl::Admin(name) => {
                administered(name, argument, privilege, interfaces).map(Decision::from)
            }
        }
    }

    fn backlog(&self) -> Option<Backlog> {
        self.state()?.backlog()
    }

    fn option(&self, name: i32, length: u32) -> Result<Vec<u8>, Errno> {
        self.check_option(name)?;
        self.block.ax25_option(name, length)
    }

    fn protocol(&self) -> i32 {
        i32::from(u8::from(self.pid))
    }

    fn error(&mut self) -> &mut Option<Errno> {
        &mut self.error
    }

    fn state(&self) -> Option<&State> {
        match &self.block.binding {
            Binding::Bound { state, .. } => Some(state),
            Binding::Unbound => None,
        }
    }

    fn state_and_error(&mut self) -> Option<(&mut State, &mut Option<Errno>)> {
        match &mut self.block.binding {
            Binding::Bound { state, .. } => Some((state, &mut self.error)),
            Binding::Unbound => None,
        }
    }

    fn names_handle(host: &socket::Host) -> &names::Handle<Ax25> {
        &host.ax25
    }

    fn name(holding: &Holding) -> Name {
        match holding {
            Holding::Station(hold) => hold.name(Role::Station),
            Holding::Listener { hold, iamdigi, .. } => hold.name(Role::from(*iamdigi)),
        }
    }

    fn bound(&mut self, holding: Holding) -> Reply {
        match holding {
            Holding::Station(hold) => self.block.bound(hold, State::Unconnected),
            Holding::Listener { hold, iamdigi, backlog } => {
                self.block.bound(hold, State::Listening { backlog });
                self.block.iamdigi = iamdigi;
            }
        }
        Reply::done(Vec::new())
    }

    fn closed(&mut self) {
        let Binding::Bound { state, .. } = &mut self.block.binding else { return };
        match state.peer().cloned() {
            Some(peer) => *state = State::Closing { peer },
            None => self.block.binding = Binding::Unbound,
        }
    }

    fn written(&self, packet: Bytes) -> Written<Ax25> {
        let own = u8::from(self.pid);
        let (pid, data) = match (self.block.pidincl, packet.first()) {
            (Pidincl::Off, _) => (own, packet),
            (Pidincl::On, Some(&pid)) => (pid, packet.slice(1..)),
            (Pidincl::On, None) => return Written::Dropped,
        };
        match self.carries {
            Carries::OwnPid if pid == own => Written::Send(data),
            Carries::OwnPid => Written::Dropped,
            Carries::EveryPid(_) if pid == AX25_P_TEXT => Written::Send(data),
            Carries::EveryPid(role) if role.keeps(pid) => Written::Dropped,
            Carries::EveryPid(_) => Written::Under(Under { pid, data }),
        }
    }

    fn received(&self, packet: Bytes) -> Bytes {
        match self.block.pidincl {
            Pidincl::Off => packet,
            Pidincl::On => with_pid(self.pid.into(), &packet),
        }
    }

    fn received_under(&self, Under { pid, data }: Under) -> Option<Bytes> {
        match self.block.pidincl {
            Pidincl::On => Some(with_pid(pid, &data)),
            Pidincl::Off => (pid == u8::from(self.pid)).then_some(data),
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
        let carries = self.carries_when_answered();
        let carries = carries.setting(self.pid);
        let Ok(settings) = self.block.options.answering(self.circuit, carries) else {
            return CallDecision::Refuse;
        };
        let Some(peer) = self.peer_of(caller) else { return CallDecision::Refuse };
        let called = caller.local;
        let caller = peer.sockaddr.to_vec();
        let socket = self.accepted(called, peer, port);
        CallDecision::Answer(Box::new(Answer { settings, socket, caller }))
    }

    fn circuit_info(&self, form: InfoForm, status: &CircuitStatus<Ax25>) -> Reply {
        Reply::done(self.connected_info(status).write(form))
    }

    fn identity_info(&self, asked: Never, _: &station::wire::Identity) -> Reply {
        match asked {}
    }

    fn connect_failed(why: &packet::NotConnected<Ax25>) -> Errno {
        ax25::connect_failed(why)
    }

    fn line(
        &self,
        cookie: Cookie,
        inode: Inode,
        reported: Reported<'_, Ax25>,
        _: &Interfaces,
        _: &NeighborNumbers,
        _: Monotonic,
    ) -> Option<String> {
        let Binding::Bound { address, state } = &self.block.binding else { return None };
        let status = reported.status();
        let info = match status {
            Some(status) => self.connected_info(status),
            None => Info::new(&self.block.options.circuit, self.data_link()),
        };
        let round_trip = status.and_then(|status| status.figures.round_trip);
        Some(self.block.line(cookie, inode, *address, state.destination(), info, round_trip))
    }

    fn ended(&mut self, closed: &packet::Closed<Ax25>, at: Monotonic) {
        self.end(at, linux::pending_error(closed, |ended| ax25::ended(*ended)));
    }

    fn controlled(&mut self, control: &Control, at: Monotonic) -> Controlled<Setting> {
        if !self.block.holds(control) {
            return Controlled::Elsewhere;
        }
        let Action::Set { name, value } = control.action else {
            self.end(at, Some(Errno::NETRESET));
            return Controlled::Kill;
        };
        match CircuitOption::new(name, value, self.block.options.circuit.version()) {
            Ok(circuit) => {
                self.block.options.set(circuit);
                Controlled::Change(circuit.setting())
            }
            Err(errno) => Controlled::Refused(errno),
        }
    }
}

impl Connection {
    fn end(&mut self, at: Monotonic, pending: Option<Errno>) {
        if let Binding::Bound { state, .. } = &mut self.block.binding {
            *state = State::Ended { at };
        }
        self.error = pending;
    }

    fn listening_at(
        &self,
        address: station::Id,
        iamdigi: Iamdigi,
        backlog: Backlog,
    ) -> Decision<Self> {
        let hold = Hold { address, on: self.block.ports.clone() };
        Decision::HoldAndListen(Holding::Listener { hold, iamdigi, backlog })
    }

    fn peer_of(&self, caller: &Caller) -> Option<Peer> {
        let Binding::Bound { address, .. } = &self.block.binding else { return None };
        match Role::from(self.block.iamdigi) {
            Role::Station => Some(Peer::calling(caller.remote, caller.via.clone(), 0)),
            Role::Digipeater => {
                let repeated = [&caller.behind[..], &[*address]].concat();
                let via = Path::new([&repeated[..], &caller.via[..]].concat()).ok()?;
                Some(Peer::calling(caller.remote, via, repeated.len()))
            }
        }
    }

    fn carries_when_answered(&self) -> Carries {
        Carries::asked(self.block.pidincl, self.block.iamdigi.into())
    }

    fn accepted(&self, called: station::Id, peer: Peer, port: Port) -> Self {
        let block = ControlBlock {
            ports: Ports::One(port),
            binding: Binding::Bound { address: called, state: State::Connected { peer } },
            options: self.block.options.clone(),
            pidincl: self.block.pidincl,
            iamdigi: self.block.iamdigi,
        };
        Self {
            circuit: self.circuit,
            pid: self.pid,
            carries: self.carries_when_answered(),
            block,
            error: None,
        }
    }

    fn check_option(&self, name: i32) -> Result<(), Errno> {
        const PIDINCL: SockoptName = SockoptName::Socket(SocketOptionName::Pidincl);
        match self.circuit {
            CircuitKind::Stream if SockoptName::read(name) == Ok(PIDINCL) => Err(Errno::NOPROTOOPT),
            CircuitKind::Packet | CircuitKind::Stream => Ok(()),
        }
    }

    fn info(&self, form: InfoForm) -> Decision<Self> {
        match self.data_link() {
            DataLink::Connected => Decision::Ask(Ask::Status(form)),
            data_link => Decision::Reply(Reply::done(self.block.info(data_link, form))),
        }
    }

    fn data_link(&self) -> DataLink {
        match &self.block.binding {
            Binding::Bound {
                state: State::Established { .. } | State::Connected { .. }, ..
            } => DataLink::Connected,
            Binding::Bound { state: State::Connecting { .. }, .. } => DataLink::AwaitingConnection,
            Binding::Bound { state: State::Closing { .. }, .. } => DataLink::AwaitingRelease,
            Binding::Unbound | Binding::Bound { .. } => DataLink::Disconnected,
        }
    }

    fn connected_info(&self, status: &CircuitStatus<Ax25>) -> Info {
        let effective = &status.established.effective;
        Info {
            snd_q: status.figures.unsent,
            sequence: status.figures.sequence,
            paclen: effective.paclen,
            window: effective.window,
            running: status.call.map(Running::from).unwrap_or_default(),
            ..Info::new(&self.block.options.circuit, self.data_link())
        }
    }

    fn peer(&self) -> Option<&Peer> {
        self.state()?.peer()
    }

    fn set_iamdigi(&mut self, iamdigi: Iamdigi) -> Decision<Self> {
        if let Binding::Bound { address, state: State::Listening { backlog } } = self.block.binding
            && iamdigi != self.block.iamdigi
        {
            return self.listening_at(address, iamdigi, backlog);
        }
        self.block.iamdigi = iamdigi;
        Decision::Reply(Reply::done(Vec::new()))
    }

    fn send_to(
        &self,
        flags: i32,
        octets: &[u8],
        payload: Vec<u8>,
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno> {
        sending_flags(flags)?;
        let sending = self.block.sending(interfaces)?;
        if self.circuit == CircuitKind::Packet {
            sending.check_length(payload.len())?;
        }
        let destination = Sockaddr::read(octets)?.address();
        let reply = Reply::Done { result: payload.len() as i64, data: Vec::new() };
        match sending.state {
            State::Established { peer, .. } | State::Connected { peer }
                if peer.destination == destination =>
            {
                Ok(match socket::Connection::written(self, Bytes::from(payload)) {
                    Written::Send(packet) => Decision::ReplyAndWrite { reply, packet },
                    Written::Under(packet) => Decision::ReplyAndWriteUnder { reply, packet },
                    Written::Dropped => Decision::Reply(reply),
                })
            }
            State::Connecting { peer, .. } if peer.destination == destination => {
                Err(Errno::NOTCONN)
            }
            State::Closing { .. } | State::Ended { .. } => Err(Errno::PIPE),
            State::Unconnected
            | State::Connecting { .. }
            | State::Refused { .. }
            | State::Established { .. }
            | State::Connected { .. }
            | State::Listening { .. } => Err(Errno::ISCONN),
        }
    }
}

impl<S> Sending<'_, S> {
    fn check_length(&self, length: usize) -> Result<(), Errno> {
        if length > self.mtu as usize { Err(Errno::MSGSIZE) } else { Ok(()) }
    }
}

impl<S> ControlBlock<S> {
    fn new() -> Self {
        Self {
            ports: Ports::Every,
            binding: Binding::Unbound,
            options: Options::default(),
            pidincl: Pidincl::default(),
            iamdigi: Iamdigi::default(),
        }
    }

    fn hold(
        &self,
        octets: &[u8],
        association: Association,
        interfaces: &Interfaces,
    ) -> Result<Hold, Errno> {
        let given = Sockaddr::read(octets)?;
        let address = association.address_for(given.address(), Errno::ACCESS)?;
        let Binding::Unbound = self.binding else { return Err(Errno::INVAL) };
        let on = match &self.ports {
            Ports::One(port) => Ports::One(port.clone()),
            Ports::Every => port_for_bind(&given, interfaces)?,
        };
        Ok(Hold { address, on })
    }

    fn bound(&mut self, hold: Hold, state: S) {
        if let (Ports::Every, Ports::One(_)) = (&self.ports, &hold.on) {
            self.options = Options::default();
        }
        self.ports = hold.on;
        self.binding = Binding::Bound { address: hold.address, state };
    }

    fn sending(&self, interfaces: &Interfaces) -> Result<Sending<'_, S>, Errno> {
        let Binding::Bound { address, state } = &self.binding else {
            return Err(Errno::ADDRNOTAVAIL);
        };
        let Ports::One(port) = &self.ports else { return Err(Errno::NETUNREACH) };
        let interface = interfaces.by_name(port.interface.as_str()).ok_or(Errno::NETUNREACH)?;
        Ok(Sending { address: *address, port, state, mtu: interface.mtu })
    }

    fn info(&self, data_link: DataLink, form: InfoForm) -> Vec<u8> {
        Info::new(&self.options.circuit, data_link).write(form)
    }

    fn line(
        &self,
        cookie: Cookie,
        inode: Inode,
        source: station::Id,
        peer: Option<&Peer>,
        info: Info,
        round_trip: Option<Duration>,
    ) -> String {
        let device = match &self.ports {
            Ports::One(port) => Some(port.interface.as_str()),
            Ports::Every => None,
        };
        let socket = Ax25Socket {
            magic: cookie.number(),
            device,
            source,
            destination: peer.map(|peer| peer.destination),
            via: peer.map_or(&[][..], |peer| &peer.via[..]),
            repeated: peer.map_or(0, |peer| peer.repeated),
            iamdigi: self.iamdigi,
            info,
            round_trip: info.round_trip(round_trip),
            inode: Some(inode.number()),
        };
        socket.line()
    }

    fn getsockname(&self) -> Reply {
        let port = match &self.ports {
            Ports::One(port) => Slot::Address(port.id),
            Ports::Every => Slot::Null,
        };
        let name = match &self.binding {
            Binding::Unbound => ax25::unbound_name(port),
            Binding::Bound { address, .. } => Sockaddr::name(*address, port).write(),
        };
        Reply::done(name.to_vec())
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
        match ax25::Sockopt::read(name, value, self.options.circuit.version())? {
            ax25::Sockopt::Circuit(circuit) => {
                self.options.set(circuit);
                Ok(Set::Circuit(circuit))
            }
            ax25::Sockopt::Socket(option) => self.set_socket_option(option, interfaces),
        }
    }

    fn set_socket_option(
        &mut self,
        option: SocketOption,
        interfaces: &Interfaces,
    ) -> Result<Set, Errno> {
        match option {
            SocketOption::Backoff(backoff) => self.options.backoff = backoff,
            SocketOption::Pidincl(pidincl) => self.pidincl = pidincl,
            SocketOption::Iamdigi(iamdigi) => return Ok(Set::Iamdigi(iamdigi)),
            SocketOption::BindToDevice(device) => self.bind_to_device(&device, interfaces)?,
        }
        Ok(Set::Socket)
    }

    fn bind_to_device(&mut self, device: &Device, interfaces: &Interfaces) -> Result<(), Errno> {
        let Binding::Unbound = self.binding else { return Err(Errno::ADDRNOTAVAIL) };
        let port = port_named(device, interfaces).ok_or(Errno::NODEV)?;
        if let Ports::One(current) = &self.ports
            && *current == port
        {
            return Ok(());
        }
        self.options = Options::default();
        self.ports = Ports::One(port);
        Ok(())
    }

    fn ax25_option(&self, name: i32, length: u32) -> Result<Vec<u8>, Errno> {
        let length = OptionLength::ax25(length)?;
        let option = match SockoptName::read(name)? {
            SockoptName::Circuit(name) => ax25::Sockopt::Circuit(self.options.circuit.get(name)),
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
        Ok(option.write(length))
    }

    fn device(&self) -> Device {
        match &self.ports {
            Ports::One(port) => Device::from(&port.interface),
            Ports::Every => Device::default(),
        }
    }
}

impl ControlBlock<State> {
    fn holds(&self, control: &Control) -> bool {
        let Ports::One(port) = &self.ports else { return false };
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
        self.circuit.set(circuit);
    }

    fn settings(
        &self,
        circuit: CircuitKind,
        carries: Option<Setting>,
    ) -> Result<Settings<Setting>, Conflict> {
        let set = self.circuit.iter().map(CircuitOption::setting);
        Settings::new(carries.into_iter().chain(socket::stream(circuit)).chain(set).collect())
    }

    fn answering(
        &self,
        circuit: CircuitKind,
        carries: Setting,
    ) -> Result<Settings<Setting>, Conflict> {
        let set = self.circuit.iter().filter(|option| !LEFT_TO_PACKETD.contains(&option.name()));
        let set = set.map(CircuitOption::setting);
        Settings::new([carries].into_iter().chain(socket::stream(circuit)).chain(set).collect())
    }
}

impl Peer {
    fn called(given: SockaddrOctets<'_>, iamdigi: Iamdigi) -> Result<Self, Errno> {
        let sockaddr = given.sockaddr()?;
        let repeated = match iamdigi {
            Iamdigi::Off => 0,
            Iamdigi::On => sockaddr.repeated(),
        };
        let (destination, via) = (sockaddr.address(), sockaddr.path()?);
        Ok(Self { destination, via, repeated, sockaddr: Box::new(given.full()?) })
    }

    fn calling(destination: station::Id, via: Path, repeated: usize) -> Self {
        let sockaddr = Box::new(Sockaddr::peer(destination, &via, repeated).write());
        Self { destination, via, repeated, sockaddr }
    }

    fn placed_from(&self) -> Role {
        match self.repeated {
            0 => Role::Station,
            _ => Role::Digipeater,
        }
    }
}

fn with_pid(pid: u8, data: &[u8]) -> Bytes {
    Bytes::from([&[pid][..], data].concat())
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
    port: &Ports<Port>,
    circuit: CircuitKind,
    carries: Carries,
    pid: ClientPid,
    options: &Options,
) -> Result<Place<Ax25>, Errno> {
    let Ports::One(port) = port else { return Err(Errno::HOSTUNREACH) };
    let ports = Ports::One(port.name.clone());
    let Some((&digipeater, behind)) = peer.via[..peer.repeated].split_last() else {
        let options = options.settings(circuit, Some(carries.setting(pid)));
        let options = options.map_err(|_| Errno::INVAL)?;
        let dial = Dial {
            destination: peer.destination,
            ssid: None,
            via: peer.via.clone(),
            port: Some(port.name.clone()),
            mode: None,
            options,
            behalf: None,
        };
        return Ok(Place {
            from: Origin::Held(Name { address: source, ports, role: Role::Station }),
            dial,
        });
    };
    let every_pid = match carries {
        Carries::OwnPid if pid != ClientPid::TEXT => return Err(Errno::INVAL),
        Carries::OwnPid => None,
        Carries::EveryPid(_) => Some(carries.setting(pid)),
    };
    let options = options.settings(circuit, every_pid).map_err(|_| Errno::INVAL)?;
    let dial = Dial {
        destination: peer.destination,
        ssid: None,
        via: Path::new(peer.via[peer.repeated..].to_vec()).map_err(|_| Errno::INVAL)?,
        port: Some(port.name.clone()),
        mode: None,
        options,
        behalf: Some(Behalf { source, behind: behind.to_vec() }),
    };
    Ok(Place {
        from: Origin::Held(Name { address: digipeater, ports, role: Role::Digipeater }),
        dial,
    })
}

fn arrived_on(port: &port::Name, interfaces: &Interfaces) -> Option<Port> {
    interfaces.iter().filter_map(Port::of).find(|arrived| arrived.name == *port)
}

fn port_for_bind(given: &Sockaddr, interfaces: &Interfaces) -> Result<Ports<Port>, Errno> {
    let named = match given.digipeaters() {
        [Slot::Null] => return Ok(Ports::Every),
        [Slot::Address(port)] => *port,
        _ => given.address(),
    };
    port_at(named, interfaces).map(Ports::One).ok_or(Errno::ADDRNOTAVAIL)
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
    privilege.require_privileged()?;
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
        Admin::Associations(change) => Ok(Administered::Associations(change)),
        Admin::Control(control) => {
            port_at(control.port, interfaces).ok_or(Errno::NODEV)?;
            Ok(Administered::Control(control))
        }
        Admin::RouteOption { port, mode, .. } => ip_mode_set(port, mode, interfaces),
    }
}

fn ip_mode_set(
    port: station::Id,
    mode: IpMode,
    interfaces: &Interfaces,
) -> Result<Administered, Errno> {
    route_port_at(port, interfaces)?;
    match mode {
        IpMode::Default => Ok(Administered::Done),
        IpMode::Datagram | IpMode::VirtualCircuit => Err(Errno::OPNOTSUPP),
    }
}

#[cfg(test)]
mod tests;
