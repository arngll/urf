// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use rax25_wire::{Call, Monotonic, Reply};
use rustix::io::Errno;
use urf::packet;
use urf::types::station;
use urf::wire::ax25::NeighborLinked;
use urf::wire::calls::{self, Bind, CircuitStatus, Never, Rose};
use urf::wire::rose::{
    self as wire, CallState, CallStatus, Caller, Cause, DIGIPEATERS, Dial, Digipeaters, Party,
    Requested, Setting, Station, UserData,
};
use urf::wire::station::Identity;
use urf::wire::{Conflict, Settings};

use crate::associations::Association;
use crate::config::{self, Address};
use crate::interfaces::Interfaces;
use crate::linux::ax25::Slot;
use crate::linux::proc::{NeighborNumbers, RoseSocket};
use crate::linux::rose::{
    self, Admin, AdminName, CircuitState, Defer, Ioctl, Qbitincl, SOL_ROSE, Sockaddr, Sockopt,
    SockoptName, cause_struct, l2call,
};
use crate::linux::{Backlog, OptionLength, Queue};
use crate::names::{self, Origin, Take};
use crate::pair::{Cookie, Inode};
use crate::routes::Change;
use crate::socket::ax25::route_port_named;
use crate::socket::seqpacket::{self, Mode, Restart, StillConnecting};
use crate::socket::{
    self, Administered, Answer, Ask, Asker, CallDecision, ConnectOutcome, Decision, Place,
    Privilege, Reading, Reported, Ringing, SocketLevel, Written, refuse,
};

const QUALIFIED: u8 = 1;
const DATA: u8 = 0;
const NO_CIRCUIT: u32 = 0;
const NO_NEIGHBOR: usize = 0;
const NOTHING_UNSENT: u32 = 0;
const STILL_CONNECTING: StillConnecting = StillConnecting::Already;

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
    placed: Option<Placed>,
    cause: Cause,
    error: Option<Errno>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Placed {
    t1: Duration,
    asked: Option<Asked>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Asked {
    requested: Requested,
    at: Monotonic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CallShown {
    state: CircuitState,
    timer_left: Duration,
    idle_left: Duration,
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
struct Options(BTreeMap<SockoptName, Sockopt>);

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
    type Filter = Never;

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
            placed: None,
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
        association: Association,
        privilege: Privilege,
        interfaces: &Interfaces,
    ) -> Decision<Self> {
        let decided = match call {
            Call::Bind { address } => self.bind(&address, association, interfaces),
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
            Call::Listen { backlog } => self.listen(Backlog::new(backlog)),
            Call::Ioctl { request, argument } => {
                self.ioctl(request, &argument, privilege, interfaces)
            }
            Call::Shutdown { .. } | Call::SendTo { .. } => Err(Errno::OPNOTSUPP),
        };
        decided.unwrap_or_else(refuse)
    }

    fn names_handle(host: &socket::Host) -> &names::Handle<Rose> {
        &host.rose
    }

    fn name(hold: &Hold) -> Name {
        hold.name.clone()
    }

    fn bound(&mut self, hold: Hold) -> Reply {
        let stage = Stage::Plain(hold.state);
        self.binding = Binding::Bound(Bound { sockaddr: hold.sockaddr, stage });
        Reply::done(Vec::new())
    }

    fn progressed(&mut self, made: &wire::Progress, at: Monotonic) {
        if let wire::Progress::Requested(requested) = made
            && let Some(placed) = &mut self.placed
        {
            placed.asked = Some(Asked { requested: requested.clone(), at });
        }
    }

    fn connected(&mut self, asker: Asker) -> ConnectOutcome {
        self.placed = None;
        let Binding::Bound(bound) = &mut self.binding else { return ConnectOutcome::Nothing };
        match &mut bound.stage {
            Stage::Plain(state) => state.connected(asker),
            Stage::Answering { peer, .. } => {
                bound.stage = Stage::Plain(State::Connected { peer: peer.clone() });
                ConnectOutcome::Nothing
            }
            Stage::Ringing { .. } => ConnectOutcome::Nothing,
        }
    }

    fn failed(&mut self, errno: Errno, asker: Asker) -> ConnectOutcome {
        self.placed = None;
        match &mut self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => {
                state.failed(errno, asker, &mut self.error)
            }
            Binding::Bound(_) | Binding::Unbound(_) => ConnectOutcome::Nothing,
        }
    }

    fn interrupted(&mut self) {
        if let Binding::Bound(Bound { stage: Stage::Plain(state), .. }) = &mut self.binding {
            state.interrupted(STILL_CONNECTING);
        }
    }

    fn closed(&mut self) {
        let Binding::Bound(bound) = &mut self.binding else { return };
        match bound.destination().cloned() {
            Some(peer) => bound.stage = Stage::Plain(State::Closing { peer }),
            None => self.binding = Binding::Unbound(Unbound::Unconnected),
        }
    }

    fn reading(&self) -> Reading {
        match &self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => state.reading(),
            Binding::Bound(_) | Binding::Unbound(_) => Reading::Nothing,
        }
    }

    fn written(&self, packet: Bytes) -> Written<Bytes> {
        match (self.options.qbitincl(), packet.first()) {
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
        let peer = Sockaddr::new(caller.remote, caller.via.iter().rev().copied());
        let written = peer.write();
        let stage = match self.options.defer() {
            Defer::Off => Stage::Plain(State::Connected { peer }),
            Defer::On => Stage::Ringing { peer },
        };
        let sockaddr = Sockaddr::new(caller.local, caller.called_via.iter().copied());
        let mut socket = Self::new();
        socket.binding = Binding::Bound(Bound { sockaddr, stage });
        socket.options = self.options.clone();
        CallDecision::Answer(Box::new(Answer { settings, socket, caller: written }))
    }

    fn circuit_info(&self, asked: Never, _: &CircuitStatus<Rose>) -> Reply {
        match asked {}
    }

    fn identity_info(&self, asked: L2Call, identity: &Identity) -> Reply {
        let node = identity.rose.as_ref().map(|node| node.ax25);
        match asked {
            L2Call::Get => Reply::done(l2call(node).to_vec()),
            L2Call::Set(call) if node == Some(call) => Reply::done(Vec::new()),
            L2Call::Set(_) => Reply::failed(Errno::PERM),
        }
    }

    fn connect_failed(why: &packet::NotConnected<Rose>) -> Errno {
        rose::connect_failed(why)
    }

    fn line(
        &self,
        _: Cookie,
        inode: Inode,
        reported: Reported<'_, Rose>,
        interfaces: &Interfaces,
        neighbors: &NeighborNumbers,
        now: Monotonic,
    ) -> Option<String> {
        let Binding::Bound(bound) = &self.binding else { return None };
        let interface = match bound.stage {
            Stage::Plain(State::Closing { .. }) => None,
            _ => interfaces.by_address(Address::Rose(bound.sockaddr.address())),
        };
        let option = |name| self.options.get(name).int();
        let status = reported.status();
        let (through, lci) = match reported {
            Reported::Nothing => self.requested().unzip(),
            Reported::Caller(caller) => {
                (Some(&caller.through), Some(u32::from(caller.lci.value())))
            }
            Reported::Status(CircuitStatus { established, .. }) => {
                (Some(&established.through), Some(established.lci))
            }
        };
        let neighbor =
            through.and_then(|through| neighbors.of(&through.link.port, through.neighbor));
        let call = status.and_then(|status| status.call).or_else(|| self.call_placed(now));
        let CallShown { state, timer_left, idle_left } = bound.call(call);
        let socket = RoseSocket {
            destination: bound.destination(),
            source: &bound.sockaddr,
            device: interface.map(|interface| interface.name.as_str()),
            lci: lci.unwrap_or(NO_CIRCUIT),
            neighbor: neighbor.unwrap_or(NO_NEIGHBOR),
            state,
            timer_left,
            idle_left,
            t1: option(SockoptName::T1),
            t2: option(SockoptName::T2),
            t3: option(SockoptName::T3),
            holdback: option(SockoptName::Holdback),
            idle: option(SockoptName::Idle),
            snd_q: status.map_or(NOTHING_UNSENT, |status| status.figures.unsent),
            sequence: status.map(|status| status.figures.sequence).unwrap_or_default(),
            inode: inode.number(),
        };
        Some(socket.line())
    }

    fn not_connected(&mut self, why: &packet::NotConnected<Rose>, asker: Asker) -> ConnectOutcome {
        if let packet::NotConnected::Failed(urf::wire::calls::Cause::Protocol(cleared)) = why {
            self.cause = cleared.cause;
        }
        self.failed(rose::connect_failed(why), asker)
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
            }) => Reply::done(Vec::new()),
            Binding::Unbound(_) => Reply::failed(Errno::NOTCONN),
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
    fn requested(&self) -> Option<(&NeighborLinked, u32)> {
        let Asked { requested, .. } = self.placed.as_ref()?.asked.as_ref()?;
        Some((&requested.through, u32::from(requested.lci.value())))
    }

    fn call_placed(&self, now: Monotonic) -> Option<CallStatus> {
        let Placed { t1, asked } = self.placed.as_ref()?;
        let asked = asked.as_ref()?.at;
        let waited = Duration::from_nanos(now.nanoseconds.saturating_sub(asked.nanoseconds));
        Some(CallStatus {
            state: CallState::AwaitingCallAccepted,
            timer_left: Some(t1.saturating_sub(waited)),
            idle_left: None,
        })
    }

    fn bind(
        &mut self,
        octets: &[u8],
        association: Association,
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno> {
        let Binding::Unbound(unbound) = self.binding else { return Err(Errno::INVAL) };
        let sockaddr = bound_to(octets, association, interfaces)?;
        match (Name::of(&sockaddr), unbound) {
            (Name::Address(_), Unbound::Unconnected) => {
                let stage = Stage::Plain(State::Unconnected);
                self.binding = Binding::Bound(Bound { sockaddr, stage });
                Ok(Decision::Reply(Reply::done(Vec::new())))
            }
            (name @ Name::Station(_), Unbound::Unconnected) => {
                Ok(Decision::Hold(Hold { name, sockaddr, state: State::Unconnected }))
            }
            (name, Unbound::Listening { backlog }) => {
                Ok(listen_at(Hold { name, sockaddr, state: State::Listening { backlog } }))
            }
        }
    }

    fn connect(
        &mut self,
        octets: &[u8],
        mode: Mode,
        association: Association,
        interfaces: &Interfaces,
    ) -> Result<Decision<Self>, Errno> {
        let peer = Sockaddr::read(octets)?;
        if self.digipeaters() + peer.digipeaters().len() > DIGIPEATERS {
            return Err(Errno::INVAL);
        }
        if let Restart::Answered(decision) = self.restart() {
            return Ok(decision);
        }
        let sockaddr = self.source(association, interfaces)?;
        let place = self.place(&sockaddr, &peer)?;
        let mut state = State::Unconnected;
        let decision = state.connecting(peer, place, mode);
        let t1 = Duration::from_secs(self.options.get(SockoptName::T1).int().into());
        self.placed = Some(Placed { t1, asked: None });
        self.binding = Binding::Bound(Bound { sockaddr, stage: Stage::Plain(state) });
        Ok(decision)
    }

    fn source(&self, association: Association, interfaces: &Interfaces) -> Result<Sockaddr, Errno> {
        match &self.binding {
            Binding::Bound(bound) => Ok(bound.sockaddr.clone()),
            Binding::Unbound(_) => bind_first_interface(association, interfaces),
        }
    }

    fn place(&self, from: &Sockaddr, peer: &Sockaddr) -> Result<Place<Rose>, Errno> {
        let station = from.station().ok_or(Errno::ADDRNOTAVAIL)?;
        let via = Digipeaters::called_side(peer.path()?)
            .with_calling_side(from.path()?)
            .ok_or(Errno::INVAL)?;
        let options = self.options.settings().map_err(|_| Errno::INVAL)?;
        let destination = peer.address();
        let called = peer.called();
        let dial = Dial { destination, called, via, options, user_data: UserData::default() };
        Ok(Place { from: Origin::Held(Name::Station(station)), dial })
    }

    fn restart(&mut self) -> Restart<Self> {
        match &mut self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => {
                state.restart(STILL_CONNECTING)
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

    fn filled(&mut self, count: u32) -> Result<Decision<Self>, Errno> {
        let Binding::Bound(Bound { stage: Stage::Plain(state), .. }) = &mut self.binding else {
            return Err(Errno::INVAL);
        };
        Ok(state.filled(count))
    }

    fn listen(&mut self, backlog: Backlog) -> Result<Decision<Self>, Errno> {
        match &mut self.binding {
            Binding::Unbound(unbound @ Unbound::Unconnected) => {
                *unbound = Unbound::Listening { backlog };
                Ok(Decision::Reply(Reply::done(Vec::new())))
            }
            Binding::Unbound(Unbound::Listening { .. }) => Err(Errno::OPNOTSUPP),
            Binding::Bound(bound) => bound.listen(backlog),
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
            Ioctl::GetCause => Ok(Decision::Reply(Reply::done(cause_struct(self.cause).to_vec()))),
            Ioctl::SetCause(cause) => {
                self.cause = cause;
                Ok(Decision::Reply(Reply::done(Vec::new())))
            }
            Ioctl::Accept => self.accept(),
            Ioctl::GetL2Call => Ok(Decision::Ask(Ask::Identity(L2Call::Get))),
            Ioctl::SetL2Call(Slot::Address(call)) if privilege == Privilege::Privileged => {
                Ok(Decision::Ask(Ask::Identity(L2Call::Set(call))))
            }
            Ioctl::SetL2Call(_) => Err(Errno::PERM),
            Ioctl::Admin(name) => {
                administered(name, argument, privilege, interfaces).map(Decision::from)
            }
        }
    }

    fn accept(&mut self) -> Result<Decision<Self>, Errno> {
        if let Binding::Bound(bound) = &mut self.binding
            && let Stage::Ringing { peer } = &bound.stage
        {
            let Ok(settings) = self.options.settings() else { return Err(Errno::INVAL) };
            bound.stage = Stage::Answering { peer: peer.clone(), settings };
        }
        Ok(Decision::Reply(Reply::done(Vec::new())))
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
            Binding::Unbound(_) => Reply::done(rose::unbound_name().to_vec()),
            Binding::Bound(bound) => Reply::done(bound.sockaddr.write()),
        }
    }

    fn getpeername(&self) -> Reply {
        match self.peer() {
            Some(peer) => Reply::done(peer.write()),
            None => Reply::failed(Errno::NOTCONN),
        }
    }

    fn setsockopt(&mut self, level: i32, name: i32, value: &[u8]) -> Result<Decision<Self>, Errno> {
        if level != SOL_ROSE {
            return Err(Errno::NOPROTOOPT);
        }
        let option = Sockopt::read(name, value)?;
        self.options.set(option);
        let reply = Reply::done(Vec::new());
        match (option, self.connected_peer()) {
            (Sockopt::Circuit(circuit), Some(_)) => {
                Ok(Decision::ReplyAndChange { reply, setting: circuit.into() })
            }
            (Sockopt::Circuit(_), None) | (Sockopt::Defer(_) | Sockopt::Qbitincl(_), _) => {
                Ok(Decision::Reply(reply))
            }
        }
    }

    fn getsockopt(&mut self, level: i32, name: i32, length: u32) -> Result<Vec<u8>, Errno> {
        match level {
            SOL_ROSE => {
                let length = OptionLength::new(length)?;
                Ok(self.options.get(SockoptName::read(name)?).write(length))
            }
            libc::SOL_SOCKET => {
                let level = SocketLevel {
                    kind: libc::SOCK_SEQPACKET,
                    domain: libc::AF_ROSE,
                    protocol: 0,
                    listening: self.backlog().is_some(),
                };
                level.option(name, length, &mut self.error)
            }
            _ => Err(Errno::NOPROTOOPT),
        }
    }

    fn marked(&self, mark: u8, packet: Bytes) -> Bytes {
        match self.options.qbitincl() {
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

    fn call(&self, call: Option<CallStatus>) -> CallShown {
        let stage = self.circuit_state();
        let no_timers =
            CallShown { state: stage, timer_left: Duration::ZERO, idle_left: Duration::ZERO };
        let Some(CallStatus { state, timer_left, idle_left }) = call else {
            return no_timers;
        };
        let state = CircuitState::from(state);
        if stage == CircuitState::AwaitingClearConfirmation && state != stage {
            return no_timers;
        }
        CallShown {
            state,
            timer_left: timer_left.unwrap_or_default(),
            idle_left: idle_left.unwrap_or_default(),
        }
    }

    fn circuit_state(&self) -> CircuitState {
        match &self.stage {
            Stage::Plain(State::Connecting { .. }) => CircuitState::AwaitingCallAccepted,
            Stage::Plain(State::Established { .. } | State::Connected { .. })
            | Stage::Answering { .. } => CircuitState::DataTransfer,
            Stage::Ringing { .. } => CircuitState::DeferredCallAcceptance,
            Stage::Plain(State::Closing { .. }) => CircuitState::AwaitingClearConfirmation,
            Stage::Plain(
                State::Unconnected
                | State::Refused { .. }
                | State::Listening { .. }
                | State::Ended { .. },
            ) => CircuitState::Ready,
        }
    }

    fn listen(&mut self, backlog: Backlog) -> Result<Decision<Seqpacket>, Errno> {
        match self.stage {
            Stage::Plain(State::Unconnected) => {}
            Stage::Plain(State::Listening { .. }) => return Err(Errno::OPNOTSUPP),
            Stage::Plain(
                State::Connecting { .. }
                | State::Refused { .. }
                | State::Established { .. }
                | State::Connected { .. }
                | State::Closing { .. }
                | State::Ended { .. },
            )
            | Stage::Ringing { .. }
            | Stage::Answering { .. } => return Err(Errno::INVAL),
        }
        if let name @ Name::Address(_) = Name::of(&self.sockaddr) {
            let sockaddr = self.sockaddr.clone();
            return Ok(listen_at(Hold { name, sockaddr, state: State::Listening { backlog } }));
        }
        self.stage = Stage::Plain(State::Listening { backlog });
        let reply = Reply::done(Vec::new());
        match self.sockaddr.digipeaters() {
            [] => Ok(Decision::ReplyAndListen { reply }),
            [_, ..] => Ok(Decision::Reply(reply)),
        }
    }
}

impl Options {
    fn set(&mut self, option: Sockopt) {
        self.0.insert(option.name(), option);
    }

    fn get(&self, name: SockoptName) -> Sockopt {
        self.0.get(&name).copied().unwrap_or(Sockopt::default_of(name))
    }

    fn defer(&self) -> Defer {
        Defer::of(self.get(SockoptName::Defer).int())
    }

    fn qbitincl(&self) -> Qbitincl {
        Qbitincl::of(self.get(SockoptName::Qbitincl).int())
    }

    fn settings(&self) -> Result<Settings<Setting>, Conflict> {
        let circuit = self.0.values().filter_map(|option| match option {
            Sockopt::Circuit(circuit) => Some(Setting::from(*circuit)),
            Sockopt::Defer(_) | Sockopt::Qbitincl(_) => None,
        });
        Settings::new(circuit.collect())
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
    association: Association,
    interfaces: &Interfaces,
) -> Result<Sockaddr, Errno> {
    let sockaddr = Sockaddr::read(octets)?;
    interfaces.by_address(Address::Rose(sockaddr.address())).ok_or(Errno::ADDRNOTAVAIL)?;
    match association {
        Association::Address(call) => Ok(sockaddr.with_call(call)),
        Association::AnyAddress => Ok(sockaddr),
        Association::Refused => Err(Errno::ACCESS),
    }
}

fn bind_first_interface(
    association: Association,
    interfaces: &Interfaces,
) -> Result<Sockaddr, Errno> {
    let address = interfaces.iter().find_map(|interface| match &interface.addressing {
        config::Addressing::Rose { address } => Some(*address),
        config::Addressing::Ax25 { .. } | config::Addressing::Netrom { .. } => None,
    });
    let address = address.ok_or(Errno::NETUNREACH)?;
    let Association::Address(ax25) = association else { return Err(Errno::INVAL) };
    Ok(Sockaddr::new(Party { address, ax25: Some(ax25) }, []))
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
