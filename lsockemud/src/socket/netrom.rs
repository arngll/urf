// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::fmt;

use bytes::Bytes;
use rax25_wire::{Call, Monotonic, Reply};
use rustix::io::Errno;
use urf::packet;
use urf::types::netrom::Alias;
use urf::types::netrom::routing::Quality;
use urf::types::station;
use urf::wire::calls::{Bind, CircuitStatus, Netrom, Never};
use urf::wire::netrom::{Advertisement, Called, Caller, Dial, Received, Setting};
use urf::wire::station::Identity;
use urf::wire::{self, Conflict, Settings};

use crate::associations::Association;
use crate::config::{self, Address};
use crate::interfaces::{Interface, Interfaces};
use crate::linux::ax25::Device;
use crate::linux::netrom::{
    self, Admin, AdminName, CircuitState, DEFAULT_WINDOW, Neighbor, Route, SOL_NETROM, Sockaddr,
    Sockopt, SockoptName,
};
use crate::linux::proc::{NeighborNumbers, NetromSocket};
use crate::linux::{self, Backlog, OptionLength, Queue};
use crate::names::{self, Origin, Take};
use crate::pair::{Cookie, Inode};
use crate::routes::Change;
use crate::socket::ax25::route_port_named;
use crate::socket::seqpacket::{self, Mode, Restart, StillConnecting};
use crate::socket::{
    self, Administered, Answer, Asker, CallDecision, ConnectOutcome, Decision, Place, Privilege,
    Reading, Reported, SocketLevel, Written, refuse,
};

const NOTHING_UNSENT: u32 = 0;
const STILL_CONNECTING: StillConnecting = StillConnecting::Already;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Name {
    pub(crate) address: station::Id,
    pub(crate) alias: Option<Alias>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hold {
    name: Name,
    user: station::Id,
    listed_user: Option<station::Id>,
    backlog: Backlog,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seqpacket {
    binding: Binding,
    options: Options,
    error: Option<Errno>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Binding {
    Unbound(Unbound),
    Bound(Bound),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Bound {
    address: station::Id,
    user: station::Id,
    listed_user: Option<station::Id>,
    state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unbound {
    Unconnected,
    Listening { backlog: Backlog },
}

type State = seqpacket::State<station::Id>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Options(BTreeMap<SockoptName, Sockopt>);

impl Name {
    fn of(interface: &Interface) -> Option<Self> {
        match &interface.addressing {
            config::Addressing::Netrom { id, alias } => Some(Self { address: *id, alias: *alias }),
            config::Addressing::Ax25 { .. } | config::Addressing::Rose { .. } => None,
        }
    }

    fn at(address: station::Id, interfaces: &Interfaces) -> Self {
        let interface = interfaces.by_address(Address::Netrom(address)).and_then(Self::of);
        interface.unwrap_or(Self { address, alias: None })
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.alias {
            Some(alias) => write!(f, "{} advertising {alias}", self.address),
            None => write!(f, "{}", self.address),
        }
    }
}

impl names::Protocol for Netrom {
    type Key = Name;
    type Filter = Never;

    fn bind(name: &Name) -> Bind<Netrom> {
        let advertise = name.alias.map(|alias| Advertisement { alias, quality: Quality::MAX });
        let name = wire::netrom::Name::Station {
            id: name.address,
            advertise: advertise.into_iter().collect(),
        };
        Bind { name, backlog: None, answer_time: None }
    }

    fn takes(never: &Never, _: &Received) -> Take {
        match *never {}
    }

    fn fallback(_: &Name) -> Option<Name> {
        None
    }
}

impl Seqpacket {
    pub(crate) fn new() -> Self {
        Self {
            binding: Binding::Unbound(Unbound::Unconnected),
            options: Options::default(),
            error: None,
        }
    }
}

impl socket::Seqpacket for Seqpacket {
    type Protocol = Netrom;
    type Hold = Hold;
    type Status = Never;
    type Identity = Never;

    fn decide(
        &mut self,
        call: Call,
        association: Association,
        privilege: Privilege,
        interfaces: &Interfaces,
    ) -> Decision<Self> {
        let decided = match call {
            Call::Bind { address } => self.bind(&address, association, privilege, interfaces),
            Call::Connect { nonblocking, address } => {
                self.connect(&address, Mode::new(nonblocking), association, interfaces)
            }
            Call::Filled { count } => self.filled(count),
            Call::GetSockName => Ok(Decision::Reply(self.getsockname())),
            Call::GetPeerName => Ok(Decision::Reply(self.getpeername())),
            Call::SetSockOpt { level, name, value } => self.setsockopt(level, name, &value),
            Call::GetSockOpt { level, name, length } => {
                Ok(Decision::Reply(Reply::from_result(self.getsockopt(level, name, length))))
            }
            Call::Listen { backlog } => self.listen(Backlog::new(backlog), interfaces),
            Call::Ioctl { request, argument } => {
                administered(request, &argument, privilege, interfaces).map(Decision::from)
            }
            Call::Shutdown { .. } | Call::SendTo { .. } => Err(Errno::OPNOTSUPP),
        };
        decided.unwrap_or_else(refuse)
    }

    fn names_handle(host: &socket::Host) -> &names::Handle<Netrom> {
        &host.netrom
    }

    fn name(hold: &Hold) -> Name {
        hold.name.clone()
    }

    fn bound(&mut self, hold: Hold) -> Reply {
        let Hold { name, user, listed_user, backlog } = hold;
        let state = State::Listening { backlog };
        self.binding = Binding::Bound(Bound { address: name.address, user, listed_user, state });
        Reply::done(Vec::new())
    }

    fn connected(&mut self, asker: Asker) -> ConnectOutcome {
        let Binding::Bound(bound) = &mut self.binding else { return ConnectOutcome::Nothing };
        bound.state.connected(asker)
    }

    fn failed(&mut self, errno: Errno, asker: Asker) -> ConnectOutcome {
        let Binding::Bound(bound) = &mut self.binding else { return ConnectOutcome::Nothing };
        bound.state.failed(errno, asker, &mut self.error)
    }

    fn interrupted(&mut self) {
        if let Binding::Bound(bound) = &mut self.binding {
            bound.state.interrupted(STILL_CONNECTING);
        }
    }

    fn closed(&mut self) {
        let Binding::Bound(bound) = &mut self.binding else { return };
        match bound.state.peer().cloned() {
            Some(peer) => bound.state = State::Closing { peer },
            None => self.binding = Binding::Unbound(Unbound::Unconnected),
        }
    }

    fn reading(&self) -> Reading {
        let Binding::Bound(bound) = &self.binding else { return Reading::Nothing };
        bound.state.reading()
    }

    fn written(&self, packet: Bytes) -> Written<Never> {
        Written::Send(packet)
    }

    fn received(&self, packet: Bytes) -> Bytes {
        packet
    }

    fn qualified(&self, data: Never) -> Bytes {
        match data {}
    }

    fn decide_call(&self, caller: &Caller, waiting: u32, _: &Interfaces) -> CallDecision<Self> {
        let Binding::Bound(Bound { address, state: State::Listening { backlog }, .. }) =
            self.binding
        else {
            return CallDecision::Refuse;
        };
        let Queue::Room = backlog.queue(waiting) else { return CallDecision::Refuse };
        let Ok(settings) = self.options.settings() else { return CallDecision::Refuse };
        let state = State::Connected { peer: caller.remote.node };
        let socket = Self {
            binding: Binding::Bound(Bound::new(address, caller.remote.user, state)),
            options: self.options.clone(),
            error: None,
        };
        let caller = Sockaddr::peer(caller.remote.user, caller.remote.node).write();
        CallDecision::Answer(Box::new(Answer { settings, socket, caller }))
    }

    fn circuit_info(&self, asked: Never, _: &CircuitStatus<Netrom>) -> Reply {
        match asked {}
    }

    fn identity_info(&self, asked: Never, _: &Identity) -> Reply {
        match asked {}
    }

    fn connect_failed(why: &packet::NotConnected<Netrom>) -> Errno {
        netrom::connect_failed(why)
    }

    fn ended(&mut self, closed: &packet::Closed<Netrom>, at: Monotonic) {
        if let Binding::Bound(bound) = &mut self.binding {
            bound.state = State::Ended { at };
        }
        self.error = linux::pending_error(closed, |ended| netrom::ended(*ended));
    }

    fn empty_read(&mut self, entered: Monotonic) -> Reply {
        match &self.binding {
            Binding::Bound(bound) => bound.state.empty_read(entered, &mut self.error),
            Binding::Unbound(_) => Reply::failed(Errno::NOTCONN),
        }
    }

    fn line(
        &self,
        _: Cookie,
        inode: Inode,
        reported: Reported<'_, Netrom>,
        interfaces: &Interfaces,
        _: &NeighborNumbers,
        _: Monotonic,
    ) -> Option<String> {
        let Binding::Bound(bound) = &self.binding else { return None };
        let interface = interfaces.by_address(Address::Netrom(bound.address));
        let option = |name| self.options.get(name).int();
        let status = reported.status();
        let socket = NetromSocket {
            user: bound.listed_user,
            destination: bound.state.destination().copied(),
            source: bound.address,
            device: interface.map(|interface| interface.name.as_str()),
            state: circuit_state(&bound.state),
            t1: option(SockoptName::T1),
            t2: option(SockoptName::T2),
            t4: option(SockoptName::T4),
            idle: option(SockoptName::Idle),
            n2: option(SockoptName::N2),
            window: status.map_or(DEFAULT_WINDOW, |status| status.established.window),
            snd_q: status.map_or(NOTHING_UNSENT, |status| status.figures.unsent),
            sequence: status.map(|status| status.figures.sequence).unwrap_or_default(),
            inode: inode.number(),
        };
        Some(socket.line())
    }
}

impl Seqpacket {
    fn bind(
        &mut self,
        octets: &[u8],
        association: Association,
        privilege: Privilege,
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno> {
        let Binding::Unbound(unbound) = self.binding else { return Err(Errno::INVAL) };
        let bound = bound_to(octets, association, privilege, interfaces)?;
        match unbound {
            Unbound::Unconnected => {
                self.binding = Binding::Bound(bound);
                Ok(Decision::Reply(Reply::done(Vec::new())))
            }
            Unbound::Listening { backlog } => Ok(Decision::HoldAndListen(Hold {
                name: Name::at(bound.address, interfaces),
                user: bound.user,
                listed_user: bound.listed_user,
                backlog,
            })),
        }
    }

    fn connect(
        &mut self,
        octets: &[u8],
        mode: Mode,
        association: Association,
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno> {
        if let Restart::Answered(decision) = self.restart() {
            return Ok(decision);
        }
        let called = Sockaddr::called(octets)?;
        let mut bound = match self.binding {
            Binding::Bound(bound) => bound,
            Binding::Unbound(_) => bind_first_interface(association, interfaces)?,
        };
        let Ok(options) = self.options.settings() else { return Err(Errno::INVAL) };
        let destination = Called::Node(called);
        let dial = Dial { destination, user: bound.user, through: None, options };
        let place = Place { from: Origin::OwnEndpoint(wire::netrom::Name::CallsOnly), dial };
        let decision = bound.state.connecting(called, place, mode);
        self.binding = Binding::Bound(bound);
        Ok(decision)
    }

    fn restart(&mut self) -> Restart<Self> {
        match &mut self.binding {
            Binding::Bound(bound) => bound.state.restart(STILL_CONNECTING),
            Binding::Unbound(Unbound::Listening { .. }) => Restart::Answered(refuse(Errno::ISCONN)),
            Binding::Unbound(Unbound::Unconnected) => Restart::Place,
        }
    }

    fn filled(&mut self, count: u32) -> Result<Decision<Self>, Errno> {
        let Binding::Bound(bound) = &mut self.binding else { return Err(Errno::INVAL) };
        Ok(bound.state.filled(count))
    }

    fn listen(
        &mut self,
        backlog: Backlog,
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno> {
        let bound = match &mut self.binding {
            Binding::Unbound(unbound @ Unbound::Unconnected) => {
                *unbound = Unbound::Listening { backlog };
                return Ok(Decision::Reply(Reply::done(Vec::new())));
            }
            Binding::Unbound(Unbound::Listening { .. }) => return Err(Errno::OPNOTSUPP),
            Binding::Bound(bound) => bound,
        };
        match bound.state {
            State::Unconnected => {
                let name = Name::at(bound.address, interfaces);
                Ok(Decision::HoldAndListen(Hold {
                    name,
                    user: bound.user,
                    listed_user: None,
                    backlog,
                }))
            }
            State::Listening { .. } => Err(Errno::OPNOTSUPP),
            State::Connecting { .. }
            | State::Refused { .. }
            | State::Established { .. }
            | State::Connected { .. }
            | State::Closing { .. }
            | State::Ended { .. } => Err(Errno::INVAL),
        }
    }

    fn backlog(&self) -> Option<Backlog> {
        match &self.binding {
            Binding::Unbound(Unbound::Listening { backlog }) => Some(*backlog),
            Binding::Unbound(Unbound::Unconnected) => None,
            Binding::Bound(bound) => bound.state.backlog(),
        }
    }

    fn peer(&self) -> Option<Sockaddr> {
        let Binding::Bound(bound) = &self.binding else { return None };
        bound.state.peer().map(|node| Sockaddr::peer(bound.user, *node))
    }

    fn getsockname(&self) -> Reply {
        match &self.binding {
            Binding::Unbound(_) => Reply::done(netrom::unbound_name().to_vec()),
            Binding::Bound(bound) => Reply::done(Sockaddr::name(bound.address).write()),
        }
    }

    fn getpeername(&self) -> Reply {
        match self.peer() {
            Some(peer) => Reply::done(peer.write()),
            None => Reply::failed(Errno::NOTCONN),
        }
    }

    fn setsockopt(&mut self, level: i32, name: i32, value: &[u8]) -> Result<Decision<Self>, Errno> {
        if level != SOL_NETROM {
            return Err(Errno::NOPROTOOPT);
        }
        let option = Sockopt::read(name, value)?;
        self.options.set(option);
        let reply = Reply::done(Vec::new());
        match (option, self.peer()) {
            (Sockopt::Circuit(circuit), Some(_)) => {
                Ok(Decision::ReplyAndChange { reply, setting: circuit.setting() })
            }
            (Sockopt::Circuit(_), None) | (Sockopt::T2(_), _) => Ok(Decision::Reply(reply)),
        }
    }

    fn getsockopt(&mut self, level: i32, name: i32, length: u32) -> Result<Vec<u8>, Errno> {
        match level {
            SOL_NETROM => {
                let length = OptionLength::new(length)?;
                Ok(self.options.get(SockoptName::read(name)?).write(length))
            }
            libc::SOL_SOCKET => {
                let level = SocketLevel {
                    kind: libc::SOCK_SEQPACKET,
                    domain: libc::AF_NETROM,
                    protocol: 0,
                    listening: self.backlog().is_some(),
                };
                level.option(name, length, &mut self.error)
            }
            _ => Err(Errno::NOPROTOOPT),
        }
    }
}

impl Bound {
    fn new(address: station::Id, user: station::Id, state: State) -> Self {
        Self { address, user, listed_user: Some(user), state }
    }
}

impl Options {
    fn set(&mut self, option: Sockopt) {
        self.0.insert(option.name(), option);
    }

    fn get(&self, name: SockoptName) -> Sockopt {
        self.0.get(&name).copied().unwrap_or(Sockopt::default_of(name))
    }

    fn settings(&self) -> Result<Settings<Setting>, Conflict> {
        let circuit = self.0.values().filter_map(|option| match option {
            Sockopt::Circuit(circuit) => Some(circuit.setting()),
            Sockopt::T2(_) => None,
        });
        Settings::new(circuit.collect())
    }
}

fn bound_to(
    octets: &[u8],
    association: Association,
    privilege: Privilege,
    interfaces: &Interfaces,
) -> Result<Bound, Errno> {
    let sockaddr = Sockaddr::read(octets)?;
    let address = sockaddr.call();
    interfaces.by_address(Address::Netrom(address)).ok_or(Errno::ADDRNOTAVAIL)?;
    let user = match (sockaddr.digipeater(), privilege) {
        (Some(user), Privilege::Privileged) => user,
        (Some(_), Privilege::Unprivileged) => return Err(Errno::PERM),
        (None, _) => association.address_for(address, Errno::PERM)?,
    };
    Ok(Bound::new(address, user, State::Unconnected))
}

fn circuit_state(state: &State) -> CircuitState {
    match state {
        State::Connecting { .. } => CircuitState::AwaitingConnection,
        State::Established { .. } | State::Connected { .. } => CircuitState::Connected,
        State::Closing { .. } => CircuitState::AwaitingRelease,
        State::Unconnected
        | State::Refused { .. }
        | State::Listening { .. }
        | State::Ended { .. } => CircuitState::Disconnected,
    }
}

fn bind_first_interface(association: Association, interfaces: &Interfaces) -> Result<Bound, Errno> {
    let interface = interfaces.iter().find_map(Name::of).ok_or(Errno::NETUNREACH)?;
    let user = association.address_for(interface.address, Errno::PERM)?;
    Ok(Bound::new(interface.address, user, State::Unconnected))
}

fn administered(
    request: u64,
    argument: &[u8],
    privilege: Privilege,
    interfaces: &Interfaces,
) -> Result<Administered, Errno> {
    let name = AdminName::read(request)?;
    privilege.admitted()?;
    match Admin::read(name, argument)? {
        Admin::AddRoute { device, route } => added(&device, route, interfaces),
        Admin::DeleteRoute { device, route } => deleted(&device, &route, interfaces),
        Admin::DecrementObsolescence => Ok(Administered::Done),
    }
}

fn added(
    device: &Device,
    route: Route<Neighbor>,
    interfaces: &Interfaces,
) -> Result<Administered, Errno> {
    let port = route_port_named(device, interfaces)?;
    let Route::Neighbor(neighbor) = route else { return Err(Errno::OPNOTSUPP) };
    let Neighbor { callsign: address, quality, digipeaters: via } = neighbor;
    Ok(Administered::Route(Change::AddNetrom { port, address, via, quality }))
}

fn deleted(
    device: &Device,
    route: &Route<station::Id>,
    interfaces: &Interfaces,
) -> Result<Administered, Errno> {
    let port = route_port_named(device, interfaces)?;
    let &Route::Neighbor(address) = route else { return Err(Errno::OPNOTSUPP) };
    Ok(Administered::Route(Change::RemoveNetrom { port, address }))
}

#[cfg(test)]
mod tests;
