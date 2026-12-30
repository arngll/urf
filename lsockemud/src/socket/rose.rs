// SPDX-License-Identifier: ISC

use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use rax25_wire::{Monotonic, Reply};
use rustix::io::Errno;
use urf::ax25::wire::NeighborLinked;
use urf::packet;
use urf::packet::calls::{self, Bind, CircuitStatus, Never, Rose};
use urf::packet::wire::{Conflict, Kind as CircuitKind, Settings};
use urf::rose::wire::{
    self, CallState, CallStatus, Caller, Cause, Cleared, DIGIPEATERS, Dial, Digipeaters, Party,
    Requested, Setting, Station, UserData,
};
use urf::station;
use urf::station::wire::Identity;

use crate::associations::Association;
use crate::config::{self, Address};
use crate::interfaces::Interfaces;
use crate::linux::ax25::Slot;
use crate::linux::proc::{NeighborNumbers, RoseSocket};
use crate::linux::rose::{
    self, Admin, AdminName, CircuitState, Defer, Facilities, Ioctl, Qbitincl, SOL_ROSE, Sockaddr,
    Sockopt, SockoptName, cause_struct, l2call,
};
use crate::linux::{Backlog, OptionLength, Queue, option};
use crate::names::{self, Origin, Take};
use crate::pair::{Cookie, Inode};
use crate::routes::Change;
use crate::socket::ax25::route_port_named;
use crate::socket::connection::{self, Mode, Restart, StillConnecting};
use crate::socket::{
    self, Administered, Answer, Ask, Asker, CallDecision, ConnectOutcome, Connection as _,
    Decision, Place, Privilege, Reported, Ringing, Written, refuse,
};

const QUALIFIED: u8 = 1;
const DATA: u8 = 0;
const NO_CIRCUIT: u32 = 0;
const NO_NEIGHBOR: usize = 0;
const NOTHING_UNSENT: u32 = 0;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Name {
    Station(Station),
    Address(urf::rose::Address),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hold {
    name: Name,
    sockaddr: Sockaddr,
    state: State,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Connection {
    circuit: CircuitKind,
    binding: Binding,
    options: Options,
    placed: Option<Placed>,
    facilities: Option<Facilities>,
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

type State = connection::State<Sockaddr>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum L2Call {
    Get,
    Set(station::Id),
}

type Options = option::Options<Sockopt>;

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
            Name::Address(address) => {
                wire::Name::Station { address, ax25: None, identifiers: None }
            }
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

impl Connection {
    pub(crate) fn new(circuit: CircuitKind) -> Self {
        Self {
            circuit,
            binding: Binding::Unbound(Unbound::Unconnected),
            options: Options::default(),
            placed: None,
            facilities: None,
            cause: Cause { cause: 0, diagnostic: 0 },
            error: None,
        }
    }
}

impl socket::Connection for Connection {
    type Protocol = Rose;
    type Peer = Sockaddr;
    type Hold = Hold;
    type Status = Never;
    type Identity = L2Call;

    const LEVEL: i32 = SOL_ROSE;
    const DOMAIN: i32 = libc::AF_ROSE;
    const STILL_CONNECTING: StillConnecting = StillConnecting::Already;

    fn circuit(&self) -> CircuitKind {
        self.circuit
    }

    fn bind(
        &mut self,
        octets: &[u8],
        association: Association,
        _: Privilege,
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
        self.facilities = Some(Facilities {
            local: sockaddr.clone(),
            remote: peer.clone(),
            random_number: None,
            failed_at: None,
        });
        let mut state = State::Unconnected;
        let decision = state.connecting(peer, place, mode);
        let t1 = Duration::from_secs(self.options.get(SockoptName::T1).int().into());
        self.placed = Some(Placed { t1, asked: None });
        self.binding = Binding::Bound(Bound { sockaddr, stage: Stage::Plain(state) });
        Ok(decision)
    }

    fn listen(&mut self, backlog: Backlog, _: &Interfaces) -> Result<Decision<Self>, Errno> {
        match &mut self.binding {
            Binding::Unbound(unbound @ Unbound::Unconnected) => {
                *unbound = Unbound::Listening { backlog };
                Ok(Decision::Reply(Reply::done(Vec::new())))
            }
            Binding::Unbound(Unbound::Listening { .. }) => Err(Errno::OPNOTSUPP),
            Binding::Bound(bound) => bound.listen(backlog),
        }
    }

    fn getsockname(&self) -> Reply {
        match &self.binding {
            Binding::Unbound(_) => Reply::done(rose::unbound_name().to_vec()),
            Binding::Bound(bound) => Reply::done(bound.sockaddr.write()),
        }
    }

    fn getpeername(&self) -> Option<Vec<u8>> {
        self.peer().map(|peer| peer.write())
    }

    fn setsockopt(
        &mut self,
        level: i32,
        name: i32,
        value: &[u8],
        _: &Interfaces,
    ) -> Result<Decision<Self>, Errno> {
        if level != SOL_ROSE {
            return Err(Errno::NOPROTOOPT);
        }
        self.check_option(name)?;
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
            Ioctl::GetFacilities => {
                let facilities = self.facilities.as_ref().ok_or(Errno::INVAL)?;
                Ok(Decision::Reply(Reply::done(facilities.write().to_vec())))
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

    fn backlog(&self) -> Option<Backlog> {
        match &self.binding {
            Binding::Unbound(Unbound::Listening { backlog }) => Some(*backlog),
            Binding::Unbound(Unbound::Unconnected) => None,
            Binding::Bound(_) => self.bound_backlog(),
        }
    }

    fn option(&self, name: i32, length: u32) -> Result<Vec<u8>, Errno> {
        self.check_option(name)?;
        let length = OptionLength::new(length)?;
        Ok(self.options.get(SockoptName::read(name)?).write(length))
    }

    fn error(&mut self) -> &mut Option<Errno> {
        &mut self.error
    }

    fn state(&self) -> Option<&State> {
        match &self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => Some(state),
            Binding::Bound(_) | Binding::Unbound(_) => None,
        }
    }

    fn state_and_error(&mut self) -> Option<(&mut State, &mut Option<Errno>)> {
        match &mut self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => {
                Some((state, &mut self.error))
            }
            Binding::Bound(_) | Binding::Unbound(_) => None,
        }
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
        let wire::Progress::Requested(requested) = made else { return };
        if let Some(placed) = &mut self.placed {
            placed.asked = Some(Asked { requested: requested.clone(), at });
        }
        if let Some(facilities) = &mut self.facilities {
            facilities.random_number = requested.random_number;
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
        let Some((state, error)) = self.state_and_error() else { return ConnectOutcome::Nothing };
        state.failed(errno, asker, error)
    }

    fn closed(&mut self) {
        let Binding::Bound(bound) = &mut self.binding else { return };
        match bound.destination().cloned() {
            Some(peer) => bound.stage = Stage::Plain(State::Closing { peer }),
            None => self.binding = Binding::Unbound(Unbound::Unconnected),
        }
    }

    fn written(&self, packet: Bytes) -> Written<Rose> {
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

    fn received_under(&self, packet: Never) -> Option<Bytes> {
        match packet {}
    }

    fn qualified(&self, data: Bytes) -> Bytes {
        self.marked(QUALIFIED, data)
    }

    fn decide_call(&self, caller: &Caller, waiting: u32, _: &Interfaces) -> CallDecision<Self> {
        let Some(backlog) = self.bound_backlog() else { return CallDecision::Refuse };
        let Queue::Room = backlog.queue(waiting) else { return CallDecision::Refuse };
        let Ok(settings) = self.options.settings(self.circuit) else { return CallDecision::Refuse };
        let peer = Sockaddr::new(caller.remote, caller.via.iter().rev().copied());
        let written = peer.write();
        let stage = match self.options.defer() {
            Defer::Off => Stage::Plain(State::Connected { peer: peer.clone() }),
            Defer::On => Stage::Ringing { peer: peer.clone() },
        };
        let sockaddr = Sockaddr::new(caller.local, caller.called_via.iter().copied());
        let mut socket = Self::new(self.circuit);
        socket.facilities = Some(Facilities {
            local: sockaddr.clone(),
            remote: peer,
            random_number: caller.random_number,
            failed_at: None,
        });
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
        if let packet::NotConnected::Failed(urf::packet::calls::Cause::Protocol(cleared)) = why
            && !cleared.neighbor_out_of_order()
        {
            self.cleared(cleared);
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
            self.cleared(cleared);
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

impl Connection {
    fn check_option(&self, name: i32) -> Result<(), Errno> {
        match self.circuit {
            CircuitKind::Stream if SockoptName::read(name) == Ok(SockoptName::Qbitincl) => {
                Err(Errno::NOPROTOOPT)
            }
            CircuitKind::Packet | CircuitKind::Stream => Ok(()),
        }
    }

    fn cleared(&mut self, cleared: &Cleared) {
        self.cause = cleared.cause;
        if let Some(facilities) = &mut self.facilities {
            facilities.failed_at = cleared.failed_at;
        }
    }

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
        let options = self.options.settings(self.circuit).map_err(|_| Errno::INVAL)?;
        let destination = peer.address();
        let called = peer.called();
        let dial = Dial { destination, called, via, options, user_data: UserData::default() };
        Ok(Place { from: Origin::Held(Name::Station(station)), dial })
    }

    fn restart(&mut self) -> Restart<Self> {
        match &mut self.binding {
            Binding::Bound(Bound { stage: Stage::Plain(state), .. }) => {
                state.restart(Self::STILL_CONNECTING)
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

    fn accept(&mut self) -> Result<Decision<Self>, Errno> {
        if let Binding::Bound(bound) = &mut self.binding
            && let Stage::Ringing { peer } = &bound.stage
        {
            let Ok(settings) = self.options.settings(self.circuit) else {
                return Err(Errno::INVAL);
            };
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
        self.state()?.backlog()
    }

    fn peer(&self) -> Option<&Sockaddr> {
        let Binding::Bound(bound) = &self.binding else { return None };
        match &bound.stage {
            Stage::Plain(state) => state.peer(),
            Stage::Ringing { peer } | Stage::Answering { peer, .. } => Some(peer),
        }
    }

    fn connected_peer(&self) -> Option<&Sockaddr> {
        self.state()?.peer()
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

    fn listen(&mut self, backlog: Backlog) -> Result<Decision<Connection>, Errno> {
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
    fn defer(&self) -> Defer {
        Defer::of(self.get(SockoptName::Defer).int())
    }

    fn qbitincl(&self) -> Qbitincl {
        Qbitincl::of(self.get(SockoptName::Qbitincl).int())
    }

    fn settings(&self, circuit: CircuitKind) -> Result<Settings<Setting>, Conflict> {
        let set = self.iter().filter_map(|option| match option {
            Sockopt::Circuit(circuit) => Some(Setting::from(circuit)),
            Sockopt::Defer(_) | Sockopt::Qbitincl(_) => None,
        });
        Settings::new(socket::stream(circuit).into_iter().chain(set).collect())
    }
}

fn listen_at(hold: Hold) -> Decision<Connection> {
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
    privilege.require_privileged()?;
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
