// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::fmt;

use bytes::Bytes;
use rax25_wire::{Call, Monotonic, Reply};
use rustix::io::Errno;
use urf::packet;
use urf::types::station;
use urf::wire::calls::{self, Bind, CircuitStatus, Never, Rose};
use urf::wire::rose::{self as wire, Caller, Cause, Dial, Setting, Station, UserData};
use urf::wire::station::Identity;
use urf::wire::{Bounded, Conflict, LARGEST_PACKET, Settings};

use crate::config::{self, Address};
use crate::interfaces::Interfaces;
use crate::linux::ax25::Slot;
use crate::linux::proc::{NeighborNumbers, RoseSocket};
use crate::linux::rose::{
    self, Admin, AdminName, CircuitOption, CircuitState, Defer, Ioctl, Qbitincl, SOL_ROSE,
    Sockaddr, Sockopt, SockoptName, cause_struct, l2call,
};
use crate::linux::{Backlog, Queue, Seconds, SocketLength};
use crate::names::{self, Take};
use crate::pair::Cookie;
use crate::routes::Change;
use crate::socket::ax25::route_port_named;
use crate::socket::seqpacket::{self, Mode, Restart, SocketLevel};
use crate::socket::{
    self, Administered, Answer, Ask, CallDecision, ConnectOutcome, Decision, Place, Privilege,
    Reading, Ringing, Written, done, failed, refuse, replied,
};

const MAX_DIGIPEATERS: usize = 6;
const QUALIFIED: u8 = 1;
const DATA: u8 = 0;
const NO_CIRCUIT: u32 = 0;
const NO_NEIGHBOR: usize = 0;
const NOTHING_UNSENT: u32 = 0;
const ONE_PACKET_EACH: Bounded<1, LARGEST_PACKET> = Bounded::new(LARGEST_PACKET).unwrap();

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Name {
    Station(Station),
    Address(urf::types::rose::Address),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hold {
    name: Name,
    sockaddr: Sockaddr,
    state: State,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seqpacket {
    binding: Binding,
    options: Options,
    cause: Cause,
    error: Option<Errno>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Binding {
    Unbound(Unbound),
    Bound(Bound),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unbound {
    Unconnected,
    Listening { backlog: Backlog },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Bound {
    sockaddr: Sockaddr,
    stage: Stage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    Plain(State),
    Ringing { peer: Sockaddr },
    Answering { peer: Sockaddr, settings: Settings<Setting> },
}

type State = seqpacket::State<Sockaddr>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum L2Call {
    Get,
    Set(station::Id),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Options {
    circuit: BTreeMap<SockoptName, CircuitOption>,
    holdback: Option<Seconds>,
    defer: Defer,
    qbitincl: Qbitincl,
}

impl Name {
    fn of(sockaddr: &Sockaddr) -> Self {
        match sockaddr.station() {
            Some(station) => Self::Station(station),
            None => Self::Address(sockaddr.address()),
        }
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Station(station) => write!(f, "{} at {}", station.ax25, station.address),
            Self::Address(address) => write!(f, "every callsign at {address}"),
        }
    }
}

impl names::Protocol for Rose {
    type Key = Name;
    type Receiving = Never;

    fn bind(name: &Name) -> Bind<Rose> {
        let name = match *name {
            Name::Station(station) => wire::Name::new(station),
            Name::Address(address) => wire::Name { address, ax25: None, identifiers: None },
        };
        Bind { name, backlog: None, answer_time: None }
    }

    fn takes(never: &Never, _: &Never) -> Take {
        match *never {}
    }

    fn fallback(name: &Name) -> Option<Name> {
        match name {
            Name::Station(station) => Some(Name::Address(station.address)),
            Name::Address(_) => None,
        }
    }
}

impl Seqpacket {
    pub(crate) fn new() -> Self {
        Self {
            binding: Binding::Unbound(Unbound::Unconnected),
            options: Options::default(),
            cause: Cause { cause: 0, diagnostic: 0 },
            error: None,
        }
    }
}

impl socket::Seqpacket for Seqpacket {
    type Protocol = Rose;
    type Hold = Hold;
    type Status = Never;
    type Identity = L2Call;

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
                self.connect(&address, Mode::new(nonblocking), association, interfaces)
            }
            Call::Filled { count } => self.filled(count),
            Call::GetSockName => Decision::Reply(self.getsockname()),
            Call::GetPeerName => Decision::Reply(self.getpeername()),
            Call::SetSockOpt { level, name, value } => self.setsockopt(level, name, &value),
            Call::GetSockOpt { level, name, length } => {
                Decision::Reply(replied(self.getsockopt(level, name, length)))
            }
            Call::Listen { backlog } => self.listen(Backlog::new(backlog)),
            Call::Ioctl { request, argument } => {
                self.ioctl(request, &argument, privilege, interfaces)
            }
            Call::Shutdown { .. } | Call::SendTo { .. } => refuse(Errno::OPNOTSUPP),
        }
    }

    fn name(hold: &Hold) -> Name {
        hold.name.clone()
    }

    fn bound(&mut self, hold: Hold) -> Reply {
        let stage = Stage::Plain(hold.state);
        self.binding = Binding::Bound(Bound { sockaddr: hold.sockaddr, stage });
        done(Vec::new())
    }

    fn connected(&mut self) -> ConnectOutcome {
        let Binding::Bound(bound) = &mut self.binding else { return ConnectOutcome::Nothing };
        match &mut bound.stage {
            Stage::Plain(state) => state.connected(),
            Stage::Answering { peer, .. } => {
                bound.stage = Stage::Plain(State::Connected { peer: peer.clone() });
                ConnectOutcome::Nothing
            }
            Stage::Ringing { .. } => ConnectOutcome::Nothing,
        }
    }

    fn failed(&mut self, errno: Errno) -> ConnectOutcome {
        match &mut self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => {
                state.failed(errno, &mut self.error)
            }
            Binding::Bound(_) | Binding::Unbound(_) => ConnectOutcome::Nothing,
        }
    }

    fn reading(&self) -> Reading {
        match &self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => state.reading(),
            Binding::Bound(_) | Binding::Unbound(_) => Reading::Nothing,
        }
    }

    fn written(&self, packet: Bytes) -> Written<Bytes> {
        match (self.options.qbitincl, packet.first()) {
            (Qbitincl::Off, _) => Written::Send(packet),
            (Qbitincl::On, Some(&DATA)) => Written::Send(packet.slice(1..)),
            (Qbitincl::On, Some(_)) => Written::Qualified(packet.slice(1..)),
            (Qbitincl::On, None) => Written::Dropped,
        }
    }

    fn received(&self, packet: Bytes) -> Bytes {
        self.marked(DATA, packet)
    }

    fn qualified(&self, data: Bytes) -> Bytes {
        self.marked(QUALIFIED, data)
    }

    fn decide_call(&self, caller: &Caller, waiting: u32, _: &Interfaces) -> CallDecision<Self> {
        let Some(backlog) = self.bound_backlog() else { return CallDecision::Refuse };
        let Queue::Room = backlog.queue(waiting) else { return CallDecision::Refuse };
        let Ok(settings) = self.options.settings() else { return CallDecision::Refuse };
        let peer = Sockaddr::peer(caller.remote, &caller.via);
        let written = peer.write();
        let stage = match self.options.defer {
            Defer::Off => Stage::Plain(State::Connected { peer }),
            Defer::On => Stage::Ringing { peer },
        };
        let mut socket = Self::new();
        socket.binding = Binding::Bound(Bound { sockaddr: Sockaddr::name(caller.local), stage });
        socket.options = self.options.clone();
        CallDecision::Answer(Box::new(Answer { settings, socket, caller: written }))
    }

    fn circuit_info(&self, asked: Never, _: &CircuitStatus<Rose>) -> Reply {
        match asked {}
    }

    fn identity_info(&self, asked: L2Call, identity: &Identity) -> Reply {
        let node = identity.rose.as_ref().map(|node| node.ax25);
        match asked {
            L2Call::Get => done(l2call(node).to_vec()),
            L2Call::Set(call) if node == Some(call) => done(Vec::new()),
            L2Call::Set(_) => failed(Errno::PERM),
        }
    }

    fn connect_failed(why: &packet::NotConnected<Rose>) -> Errno {
        rose::connect_failed(why)
    }

    fn line(
        &self,
        _: Cookie,
        status: Option<&CircuitStatus<Rose>>,
        interfaces: &Interfaces,
        neighbors: &NeighborNumbers,
    ) -> Option<String> {
        let Binding::Bound(bound) = &self.binding else { return None };
        let interface = interfaces.by_address(Address::Rose(bound.sockaddr.address()));
        let option = |name| self.options.get(name).int();
        let through = status.map(|status| &status.established.through);
        let neighbor =
            through.and_then(|through| neighbors.of(&through.link.port, through.neighbor));
        let socket = RoseSocket {
            destination: bound.destination(),
            source: &bound.sockaddr,
            device: interface.map(|interface| interface.name.as_str()),
            lci: status.map_or(NO_CIRCUIT, |status| status.established.lci),
            neighbor: neighbor.unwrap_or(NO_NEIGHBOR),
            state: bound.circuit_state(),
            t1: option(SockoptName::T1),
            t2: option(SockoptName::T2),
            t3: option(SockoptName::T3),
            holdback: option(SockoptName::Holdback),
            idle: option(SockoptName::Idle),
            snd_q: status.map_or(NOTHING_UNSENT, |status| status.figures.unsent),
        };
        Some(socket.line())
    }

    fn not_connected(&mut self, why: &packet::NotConnected<Rose>) -> ConnectOutcome {
        if let packet::NotConnected::Failed(urf::wire::calls::Cause::Protocol(cleared)) = why {
            self.cause = cleared.cause;
        }
        self.failed(rose::connect_failed(why))
    }

    fn clear(&self) -> Option<Cause> {
        Some(self.cause)
    }

    fn ended(&mut self, closed: &packet::Closed<Rose>, at: Monotonic) {
        if let Binding::Bound(bound) = &mut self.binding {
            bound.stage = Stage::Plain(State::Ended { at });
        }
        if let packet::Closed::Ended(calls::Cause::Protocol(cleared)) = closed {
            self.cause = cleared.cause;
        }
        self.error = crate::linux::pending_error(closed, |_| None);
    }

    fn empty_read(&mut self, entered: Monotonic) -> Reply {
        match &self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => {
                state.empty_read(entered, &mut self.error)
            }
            Binding::Bound(Bound {
                stage: Stage::Ringing { .. } | Stage::Answering { .. },
                ..
            }) => done(Vec::new()),
            Binding::Unbound(_) => failed(Errno::NOTCONN),
        }
    }

    fn ringing(&self) -> Ringing<Setting> {
        match &self.binding {
            Binding::Bound(Bound { stage: Stage::Ringing { .. }, .. }) => Ringing::Held,
            Binding::Bound(Bound { stage: Stage::Answering { settings, .. }, .. }) => {
                Ringing::Answer(settings.clone())
            }
            Binding::Bound(Bound { stage: Stage::Plain(_), .. }) | Binding::Unbound(_) => {
                Ringing::No
            }
        }
    }
}

impl Seqpacket {
    fn bind(
        &mut self,
        octets: &[u8],
        association: Option<station::Id>,
        interfaces: &Interfaces,
    ) -> Decision<Self> {
        let Binding::Unbound(unbound) = self.binding else { return refuse(Errno::INVAL) };
        let sockaddr = match bound_to(octets, association, interfaces) {
            Ok(sockaddr) => sockaddr,
            Err(errno) => return refuse(errno),
        };
        match (Name::of(&sockaddr), unbound) {
            (Name::Address(_), Unbound::Unconnected) => {
                let stage = Stage::Plain(State::Unconnected);
                self.binding = Binding::Bound(Bound { sockaddr, stage });
                Decision::Reply(done(Vec::new()))
            }
            (name @ Name::Station(_), Unbound::Unconnected) => {
                Decision::Hold(Hold { name, sockaddr, state: State::Unconnected })
            }
            (name, Unbound::Listening { backlog }) => {
                listen_at(Hold { name, sockaddr, state: State::Listening { backlog } })
            }
        }
    }

    fn connect(
        &mut self,
        octets: &[u8],
        mode: Mode,
        association: Option<station::Id>,
        interfaces: &Interfaces,
    ) -> Decision<Self> {
        let peer = match Sockaddr::read(octets) {
            Ok(peer) => peer,
            Err(errno) => return refuse(errno),
        };
        if self.digipeaters() + peer.digipeaters().len() > MAX_DIGIPEATERS {
            return refuse(Errno::INVAL);
        }
        if let Restart::Answered(decision) = self.restart() {
            return decision;
        }
        let sockaddr = match self.source(association, interfaces) {
            Ok(sockaddr) => sockaddr,
            Err(errno) => return refuse(errno),
        };
        let place = match self.place(&sockaddr, &peer) {
            Ok(place) => place,
            Err(errno) => return refuse(errno),
        };
        let mut state = State::Unconnected;
        let decision = state.connecting(peer, place, mode);
        self.binding = Binding::Bound(Bound { sockaddr, stage: Stage::Plain(state) });
        decision
    }

    fn source(
        &self,
        association: Option<station::Id>,
        interfaces: &Interfaces,
    ) -> Result<Sockaddr, Errno> {
        match &self.binding {
            Binding::Bound(bound) => Ok(bound.sockaddr.clone()),
            Binding::Unbound(_) => bind_first_interface(association, interfaces),
        }
    }

    fn place(&self, from: &Sockaddr, peer: &Sockaddr) -> Result<Place<Rose>, Errno> {
        let station = from.station().ok_or(Errno::ADDRNOTAVAIL)?;
        let via = peer.path()?;
        let options = self.options.settings().map_err(|_| Errno::INVAL)?;
        let destination = peer.address();
        let called = peer.called();
        let dial = Dial { destination, called, via, options, user_data: UserData::default() };
        Ok(Place { from: Name::Station(station), dial })
    }

    fn restart(&mut self) -> Restart<Self> {
        match &mut self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => {
                state.restart(Errno::ALREADY)
            }
            Binding::Bound(Bound {
                stage: Stage::Ringing { .. } | Stage::Answering { .. },
                ..
            })
            | Binding::Unbound(Unbound::Listening { .. }) => {
                Restart::Answered(refuse(Errno::ISCONN))
            }
            Binding::Unbound(Unbound::Unconnected) => Restart::Place,
        }
    }

    fn filled(&mut self, count: u32) -> Decision<Self> {
        match self.state() {
            Some(state) => state.filled(count),
            None => refuse(Errno::INVAL),
        }
    }

    fn listen(&mut self, backlog: Backlog) -> Decision<Self> {
        match &mut self.binding {
            Binding::Unbound(unbound @ Unbound::Unconnected) => {
                *unbound = Unbound::Listening { backlog };
                Decision::Reply(done(Vec::new()))
            }
            Binding::Unbound(Unbound::Listening { .. }) => refuse(Errno::OPNOTSUPP),
            Binding::Bound(bound) => bound.listen(backlog),
        }
    }

    fn ioctl(
        &mut self,
        request: u64,
        argument: &[u8],
        privilege: Privilege,
        interfaces: &Interfaces,
    ) -> Decision<Self> {
        let ioctl = match Ioctl::read(request, argument) {
            Ok(ioctl) => ioctl,
            Err(errno) => return refuse(errno),
        };
        match ioctl {
            Ioctl::GetCause => Decision::Reply(done(cause_struct(self.cause).to_vec())),
            Ioctl::SetCause(cause) => {
                self.cause = cause;
                Decision::Reply(done(Vec::new()))
            }
            Ioctl::Accept => self.accept(),
            Ioctl::GetL2Call => Decision::Ask(Ask::Identity(L2Call::Get)),
            Ioctl::SetL2Call(Slot::Address(call)) if privilege == Privilege::Privileged => {
                Decision::Ask(Ask::Identity(L2Call::Set(call)))
            }
            Ioctl::SetL2Call(_) => refuse(Errno::PERM),
            Ioctl::Admin(name) => administered(name, argument, privilege, interfaces)
                .map_or_else(refuse, Decision::from),
        }
    }

    fn accept(&mut self) -> Decision<Self> {
        if let Binding::Bound(bound) = &mut self.binding
            && let Stage::Ringing { peer } = &bound.stage
        {
            let Ok(settings) = self.options.settings() else { return refuse(Errno::INVAL) };
            bound.stage = Stage::Answering { peer: peer.clone(), settings };
        }
        Decision::Reply(done(Vec::new()))
    }

    fn state(&mut self) -> Option<&mut State> {
        match &mut self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => Some(state),
            Binding::Bound(_) | Binding::Unbound(_) => None,
        }
    }

    fn digipeaters(&self) -> usize {
        match &self.binding {
            Binding::Bound(bound) => bound.sockaddr.digipeaters().len(),
            Binding::Unbound(_) => 0,
        }
    }

    fn bound_backlog(&self) -> Option<Backlog> {
        match &self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => state.backlog(),
            Binding::Bound(_) | Binding::Unbound(_) => None,
        }
    }

    fn backlog(&self) -> Option<Backlog> {
        match &self.binding {
            Binding::Unbound(Unbound::Listening { backlog }) => Some(*backlog),
            Binding::Unbound(Unbound::Unconnected) => None,
            Binding::Bound(_) => self.bound_backlog(),
        }
    }

    fn peer(&self) -> Option<&Sockaddr> {
        let Binding::Bound(bound) = &self.binding else { return None };
        match &bound.stage {
            Stage::Plain(state) => state.peer(),
            Stage::Ringing { peer } | Stage::Answering { peer, .. } => Some(peer),
        }
    }

    fn connected_peer(&self) -> Option<&Sockaddr> {
        match &self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => state.peer(),
            Binding::Bound(_) | Binding::Unbound(_) => None,
        }
    }

    fn getsockname(&self) -> Reply {
        match &self.binding {
            Binding::Unbound(_) => done(rose::unbound_name().to_vec()),
            Binding::Bound(bound) => done(bound.sockaddr.write()),
        }
    }

    fn getpeername(&self) -> Reply {
        match self.peer() {
            Some(peer) => done(peer.write()),
            None => failed(Errno::NOTCONN),
        }
    }

    fn setsockopt(&mut self, level: i32, name: i32, value: &[u8]) -> Decision<Self> {
        if level != SOL_ROSE {
            return refuse(Errno::NOPROTOOPT);
        }
        let option = match Sockopt::read(name, value) {
            Ok(option) => option,
            Err(errno) => return refuse(errno),
        };
        self.options.set(option);
        let reply = done(Vec::new());
        match (option, self.connected_peer()) {
            (Sockopt::Circuit(circuit), Some(_)) => {
                Decision::ReplyAndChange { reply, setting: circuit.into() }
            }
            (Sockopt::Circuit(_), None)
            | (Sockopt::Holdback(_) | Sockopt::Defer(_) | Sockopt::Qbitincl(_), _) => {
                Decision::Reply(reply)
            }
        }
    }

    fn getsockopt(&mut self, level: i32, name: i32, length: u32) -> Result<Vec<u8>, Errno> {
        match level {
            SOL_ROSE => {
                let length = SocketLength::new(length)?;
                Ok(self.options.get(SockoptName::read(name)?).write(length))
            }
            libc::SOL_SOCKET => {
                let acceptconn = self.backlog().is_some();
                let level = SocketLevel { domain: libc::AF_ROSE, protocol: 0, acceptconn };
                seqpacket::socket_option(name, length, level, &mut self.error)
            }
            _ => Err(Errno::NOPROTOOPT),
        }
    }

    fn marked(&self, mark: u8, packet: Bytes) -> Bytes {
        match self.options.qbitincl {
            Qbitincl::Off => packet,
            Qbitincl::On => Bytes::from([&[mark][..], &packet].concat()),
        }
    }
}

impl Bound {
    fn destination(&self) -> Option<&Sockaddr> {
        match &self.stage {
            Stage::Plain(state) => state.destination(),
            Stage::Ringing { peer } | Stage::Answering { peer, .. } => Some(peer),
        }
    }

    fn circuit_state(&self) -> CircuitState {
        match &self.stage {
            Stage::Plain(State::Connecting { .. }) => CircuitState::AwaitingCallAccepted,
            Stage::Plain(State::Established { .. } | State::Connected { .. })
            | Stage::Answering { .. } => CircuitState::DataTransfer,
            Stage::Ringing { .. } => CircuitState::DeferredCallAcceptance,
            Stage::Plain(
                State::Unconnected
                | State::Refused { .. }
                | State::Listening { .. }
                | State::Ended { .. },
            ) => CircuitState::Ready,
        }
    }

    fn listen(&mut self, backlog: Backlog) -> Decision<Seqpacket> {
        match self.stage {
            Stage::Plain(State::Unconnected) => {}
            Stage::Plain(State::Listening { .. }) => return refuse(Errno::OPNOTSUPP),
            Stage::Plain(
                State::Connecting { .. }
                | State::Refused { .. }
                | State::Established { .. }
                | State::Connected { .. }
                | State::Ended { .. },
            )
            | Stage::Ringing { .. }
            | Stage::Answering { .. } => return refuse(Errno::INVAL),
        }
        if let name @ Name::Address(_) = Name::of(&self.sockaddr) {
            let sockaddr = self.sockaddr.clone();
            return listen_at(Hold { name, sockaddr, state: State::Listening { backlog } });
        }
        self.stage = Stage::Plain(State::Listening { backlog });
        let reply = done(Vec::new());
        match self.sockaddr.digipeaters() {
            [] => Decision::ReplyAndListen { reply },
            [_, ..] => Decision::Reply(reply),
        }
    }
}

impl Options {
    fn set(&mut self, option: Sockopt) {
        match option {
            Sockopt::Circuit(circuit) => {
                self.circuit.insert(option.name(), circuit);
            }
            Sockopt::Holdback(seconds) => self.holdback = Some(seconds),
            Sockopt::Defer(defer) => self.defer = defer,
            Sockopt::Qbitincl(qbitincl) => self.qbitincl = qbitincl,
        }
    }

    fn get(&self, name: SockoptName) -> Sockopt {
        let set = match name {
            SockoptName::Defer => Some(Sockopt::Defer(self.defer)),
            SockoptName::Qbitincl => Some(Sockopt::Qbitincl(self.qbitincl)),
            SockoptName::Holdback => self.holdback.map(Sockopt::Holdback),
            SockoptName::T1 | SockoptName::T2 | SockoptName::T3 | SockoptName::Idle => {
                self.circuit.get(&name).copied().map(Sockopt::Circuit)
            }
        };
        set.unwrap_or(Sockopt::default_of(name))
    }

    fn settings(&self) -> Result<Settings<Setting>, Conflict> {
        let circuit = self.circuit.values().copied().map(Setting::from);
        Settings::new(circuit.chain([Setting::Paclen(ONE_PACKET_EACH)]).collect())
    }
}

fn listen_at(hold: Hold) -> Decision<Seqpacket> {
    match (&hold.name, hold.sockaddr.digipeaters()) {
        (Name::Station(_), [_, ..]) => Decision::Hold(hold),
        (Name::Station(_), []) | (Name::Address(_), _) => Decision::HoldAndListen(hold),
    }
}

fn bound_to(
    octets: &[u8],
    association: Option<station::Id>,
    interfaces: &Interfaces,
) -> Result<Sockaddr, Errno> {
    let sockaddr = Sockaddr::read(octets)?;
    interfaces.by_address(Address::Rose(sockaddr.address())).ok_or(Errno::ADDRNOTAVAIL)?;
    Ok(match association {
        Some(call) => sockaddr.with_call(call),
        None => sockaddr,
    })
}

fn bind_first_interface(
    association: Option<station::Id>,
    interfaces: &Interfaces,
) -> Result<Sockaddr, Errno> {
    let address = interfaces.iter().find_map(|interface| match &interface.addressing {
        config::Addressing::Rose { address } => Some(*address),
        config::Addressing::Ax25 { .. } | config::Addressing::Netrom { .. } => None,
    });
    let address = address.ok_or(Errno::NETUNREACH)?;
    let ax25 = association.ok_or(Errno::INVAL)?;
    Ok(Sockaddr::name(Station { address, ax25 }))
}

fn administered(
    name: AdminName,
    argument: &[u8],
    privilege: Privilege,
    interfaces: &Interfaces,
) -> Result<Administered, Errno> {
    privilege.admitted()?;
    let change = match Admin::read(name, argument)? {
        Admin::AddRoute { route, digipeaters: via } => {
            if interfaces.by_address(Address::Rose(route.address)).is_some() {
                return Err(Errno::INVAL);
            }
            Change::AddRose { route: packetd_route(&route, interfaces)?, via }
        }
        Admin::DeleteRoute(route) => Change::RemoveRose(packetd_route(&route, interfaces)?),
        Admin::ClearRoutes => Change::ClearRose,
    };
    Ok(Administered::Route(change))
}

fn packetd_route(route: &rose::Route, interfaces: &Interfaces) -> Result<wire::Route, Errno> {
    Ok(wire::Route {
        prefix: route.address,
        digits: route.digits,
        neighbor: route.neighbor,
        port: route_port_named(&route.device, interfaces)?,
    })
}

#[cfg(test)]
mod tests;
