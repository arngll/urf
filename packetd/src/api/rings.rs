// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use bytes::Bytes;
use urf::packet::calls::{Ax25, Cause, HandedCall, Netrom, Never, Protocol, Ring, Rose};
use urf::packet::link::Link;
use urf::packet::wire::{self, Bounded, Local, Malformed, Setting, Via};
use urf::rose::codec::facility::Failed;
use urf::rose::codec::packet::{Cause as ClearCause, InterruptData};
use urf::station;
use urf::{ax25, netrom, rose};
use urf_protocol::ax25::{Modulus, Pid};

use super::Refused;
use super::descriptor::Spoken;
use super::names::{Lists, Name};
use crate::listener::{Answer, Incoming, Kind, Through};
use crate::pids::Carries;
use crate::port;
use crate::served::LARGEST_PACKET;
use crate::session;
use crate::switch::{self, Beneath, LinkKey};

pub(crate) trait Rings: Protocol<Setting: session::Tunes> + Spoken {
    const KIND: Kind;
    const ANSWER_TIME: Duration;
    const LIVE: &[<Self::Setting as Setting>::Name];

    fn datagram(_datagram: netrom::wire::Received) -> Option<Self::Packet> {
        None
    }

    fn packet(_packet: ax25::wire::Received) -> Option<Self::Packet> {
        None
    }

    fn caller(
        call: Incoming,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<(Self::Caller, Answer<Self::Setting>)>;

    fn handed(ring: Ring<Self>) -> HandedCall;

    fn rides_layer3(_caller: &Self::Caller) -> bool {
        false
    }

    fn answering_as(
        _endpoint: &Self::Name,
        _caller: &Self::Caller,
        _settings: &[Self::Setting],
        _port: impl Fn(&port::Name) -> Option<port::Num>,
    ) -> Option<Name> {
        None
    }

    fn rang_with(_caller: &Self::Caller, _setting: &Self::Setting) -> bool {
        false
    }

    fn takes(caller: &Self::Caller, settings: &[Self::Setting]) -> Result<(), Refused> {
        if Self::rides_layer3(caller) { Self::may_join(caller, settings) } else { Ok(()) }
    }

    fn may_join(caller: &Self::Caller, settings: &[Self::Setting]) -> Result<(), Refused> {
        let taken = |setting: &Self::Setting| {
            Self::LIVE.contains(&setting.name()) || Self::rang_with(caller, setting)
        };
        if settings.iter().all(taken) { Ok(()) } else { Err(Refused::NotLive) }
    }

    fn established(
        caller: &Self::Caller,
        up: &session::Established,
        settings: &[Self::Setting],
        link: impl Fn(Beneath) -> Link,
    ) -> Self::Established;

    fn ended(reason: Reason) -> Self::Ended;

    fn current(
        established: &Self::Established,
        _figures: &session::Figures,
        _link: impl Fn(Beneath) -> Link,
    ) -> Self::Established {
        established.clone()
    }

    fn moved(_told: &Self::Established, _now: &Self::Established) -> Option<Self::Through> {
        None
    }

    fn largest_packet(established: &Self::Established, figures: &session::Figures) -> u32;

    fn may_be_given(_endpoint: &Self::Name, _settings: &[Self::Setting]) -> Result<(), Malformed> {
        Ok(())
    }

    fn carries(
        _endpoint: &Self::Name,
        _caller: &Self::Caller,
        _settings: &[Self::Setting],
        _switch: &switch::Handle,
    ) -> Carries {
        Carries::OnePid
    }

    fn own(_established: &Self::Established, _carries: &Carries) -> Vec<Self::Setting> {
        Vec::new()
    }

    fn pid(_own: &[Self::Setting]) -> Pid {
        Pid::NoLayer3
    }

    fn named(packet: Self::Under) -> (Pid, Bytes);

    fn under(_pid: Pid, _data: Bytes) -> Option<Self::Under> {
        None
    }

    fn qualified(data: Self::Qualified) -> Bytes;

    fn qualify(_data: Bytes) -> Option<Self::Qualified> {
        None
    }

    fn interrupt(data: Self::Interrupt) -> InterruptData;

    fn interruption(_data: InterruptData) -> Option<Self::Interrupt> {
        None
    }

    fn interrupted(_answer: Result<(), rose::wire::InterruptRefused>) -> Option<Self::Interrupted> {
        None
    }

    fn reset(why: session::Reset) -> Option<Self::Reset>;

    fn may_reset(own: &[Self::Setting]) -> bool;

    fn lost(why: session::Loss) -> Self::Lost;

    fn dropped(_count: u64) -> Option<Self::Drops> {
        None
    }

    fn call_status(call: session::Call, now: Instant) -> Option<Self::CallStatus>;

    fn not_connected(ended: Self::Ended) -> Cause<Self::NotConnected>;

    fn clear(clear: Self::Clear) -> session::Clear;
}

fn left(deadline: Option<Instant>, now: Instant) -> Option<Duration> {
    deadline.map(|at| at.saturating_duration_since(now))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ended {
    pub(crate) why: session::Closed,
    pub(crate) asked: bool,
    pub(crate) owed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    Disconnected,
    AllAcknowledged,
    Reset,
    FrameReject,
    TimedOut,
    Shutdown,
    ShutdownUnacknowledged,
    Cleared { cause: ClearCause, diagnostic: u8, failed_at: Option<Failed>, local: bool },
}

impl From<session::Closed> for Ended {
    fn from(why: session::Closed) -> Self {
        Self { why, asked: false, owed: false }
    }
}

impl Ended {
    pub(crate) fn cause(self) -> Cause<Reason> {
        use session::Closed;
        let Self { why, asked, owed } = self;
        Cause::Protocol(match why {
            Closed::LinkFailure => return Cause::Local(Local::PortDown),
            Closed::Idle => return Cause::Local(Local::Idle),
            Closed::DaemonShutdown => return Cause::Local(Local::Stopping),
            Closed::NoRoute => return Cause::Local(Local::NoRoute),
            Closed::NoRoom => return Cause::Local(Local::NoRoom),
            Closed::AlreadyLinked | Closed::InternodeLink => {
                return Cause::Local(Local::AlreadyLinked);
            }
            Closed::Local => Reason::Shutdown,
            Closed::Normal | Closed::NoLink if asked && !owed => Reason::Shutdown,
            Closed::Normal | Closed::Busy => Reason::Disconnected,
            Closed::NoLink if owed => Reason::Reset,
            Closed::NoLink => Reason::AllAcknowledged,
            Closed::Timeout if asked => Reason::ShutdownUnacknowledged,
            Closed::Timeout => Reason::TimedOut,
            Closed::Reset => Reason::Reset,
            Closed::FrameReject => Reason::FrameReject,
            Closed::Cleared { cause, diagnostic, failed_at, local } => {
                Reason::Cleared { cause, diagnostic, failed_at, local }
            }
        })
    }

    pub(crate) fn told<P: Rings>(self) -> Cause<P::Ended> {
        match self.cause() {
            Cause::Local(why) => Cause::Local(why),
            Cause::Protocol(reason) => Cause::Protocol(P::ended(reason)),
        }
    }
}

pub(crate) fn effective(
    up: &session::Effective,
    pid: impl Into<u8>,
    settings: &[ax25::wire::Setting],
) -> ax25::wire::Effective {
    let effective = ax25::wire::Effective {
        version: Some(version(up.modulus)),
        modulus: Some(up.modulus),
        window: u32::from(up.window),
        n1: up.n1.into(),
        paclen: up.paclen.into(),
        pid: pid.into(),
        compression: up.compression,
    };
    with_ours(effective, settings)
}

fn with_ours(
    mut effective: ax25::wire::Effective,
    settings: &[ax25::wire::Setting],
) -> ax25::wire::Effective {
    for setting in settings {
        match setting {
            ax25::wire::Setting::Paclen(asked) => effective.paclen = asked.get().min(effective.n1),
            ax25::wire::Setting::Pid(pid) => effective.pid = (*pid).into(),
            ax25::wire::Setting::Window(asked) => {
                effective.window = asked.get().min(effective.window)
            }
            _ => {}
        }
    }
    effective
}

pub(crate) fn path<const MOST: usize>(mut hops: Vec<station::Id>) -> Via<MOST> {
    hops.truncate(MOST);
    Via::new(hops).unwrap_or(Via::DIRECT)
}

pub(super) fn neighbor_linked(
    through: LinkKey,
    link: impl Fn(Beneath) -> Link,
) -> ax25::wire::NeighborLinked {
    ax25::wire::NeighborLinked {
        neighbor: through.remote,
        link: link(Beneath::Neighbor(through)),
        local: through.local,
    }
}

fn behind(through: Option<Through>) -> Vec<station::Id> {
    through.map(|through| through.behind).unwrap_or_default()
}

fn version(modulus: Modulus) -> ax25::wire::Version {
    match modulus {
        Modulus::Mod8 => ax25::wire::Version::V2_0,
        Modulus::Mod128 => ax25::wire::Version::V2_2,
    }
}

pub(crate) fn pid_given(settings: &[ax25::wire::Setting]) -> Option<ax25::wire::ClientPid> {
    settings.iter().find_map(|setting| match setting {
        ax25::wire::Setting::Pid(pid) => Some(*pid),
        _ => None,
    })
}

impl Rings for Ax25 {
    const KIND: Kind = Kind::Ax25;
    const ANSWER_TIME: Duration = Duration::from_secs(5);
    const LIVE: &[ax25::wire::OptionName] = &[
        ax25::wire::OptionName::Paclen,
        ax25::wire::OptionName::Window,
        ax25::wire::OptionName::N2,
        ax25::wire::OptionName::T1,
        ax25::wire::OptionName::T2,
        ax25::wire::OptionName::T3,
        ax25::wire::OptionName::Idle,
    ];

    fn packet(packet: ax25::wire::Received) -> Option<ax25::wire::Received> {
        Some(packet)
    }

    fn handed(ring: Ring<Ax25>) -> HandedCall {
        HandedCall::Ax25(ring)
    }

    fn caller(
        call: Incoming,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<(ax25::wire::Caller, Answer<ax25::wire::Setting>)> {
        let text = ax25::wire::ClientPid::TEXT;
        let (key, beneath, (via, behind), modulus, (rides_link, pid), session) = match call {
            Incoming::Held { key, mode, via, modulus, held, through } => {
                let ring = (false, text);
                let sides = (via, behind(through));
                (key, Beneath::Port(key.port, mode), sides, modulus, ring, Answer::Held(held))
            }
            Incoming::Link { key, mode, via, modulus, session, rides_link, pid } => (
                key,
                Beneath::Port(key.port, mode),
                (via, vec![]),
                modulus,
                (rides_link, pid),
                Answer::Up(session),
            ),
            Incoming::Circuit { .. } | Incoming::Rose { .. } => return None,
        };
        let caller = ax25::wire::Caller {
            remote: key.remote,
            local: key.local,
            via: path(via),
            link: link(beneath),
            version: Some(version(modulus)),
            rides_link,
            pid,
            behind: path(behind),
        };
        Some((caller, session))
    }

    fn rides_layer3(caller: &ax25::wire::Caller) -> bool {
        caller.rides_link
    }

    fn rang_with(caller: &ax25::wire::Caller, setting: &ax25::wire::Setting) -> bool {
        match setting {
            ax25::wire::Setting::Pid(pid) => *pid == caller.pid,
            ax25::wire::Setting::EveryPid(_) => caller.pid == ax25::wire::ClientPid::TEXT,
            ax25::wire::Setting::Stream(_) => true,
            _ => false,
        }
    }

    fn established(
        caller: &ax25::wire::Caller,
        up: &session::Established,
        settings: &[ax25::wire::Setting],
        _link: impl Fn(Beneath) -> Link,
    ) -> ax25::wire::Established {
        let (effective, largest_packet) = match up {
            session::Established::Ax25(up) => {
                (effective(up, caller.pid, settings), largest_packet(up))
            }
            session::Established::Netrom { .. }
            | session::Established::Rose { .. }
            | session::Established::Loopback => {
                let effective = ax25::wire::Effective {
                    version: None,
                    modulus: None,
                    window: 0,
                    n1: LARGEST_PACKET,
                    paclen: LARGEST_PACKET,
                    pid: ax25::wire::ClientPid::TEXT.into(),
                    compression: false,
                };
                (with_ours(effective, settings), LARGEST_PACKET)
            }
        };
        ax25::wire::Established {
            remote: caller.remote,
            local: caller.local,
            via: caller.via.clone(),
            effective,
            largest_packet,
            link: caller.link.clone(),
        }
    }

    fn current(
        established: &ax25::wire::Established,
        figures: &session::Figures,
        _link: impl Fn(Beneath) -> Link,
    ) -> ax25::wire::Established {
        let connected = &established.effective;
        let settled = figures.link.map(|up| effective(&up, ax25::wire::ClientPid::TEXT, &[]));
        let settled = settled.unwrap_or_else(|| connected.clone());
        let window = figures.sending.window.map(|window| window.get().into());
        let effective = ax25::wire::Effective {
            window: window.unwrap_or(connected.window),
            paclen: figures.paclen.map_or(connected.paclen, Bounded::get),
            pid: connected.pid,
            ..settled
        };
        let largest_packet = Self::largest_packet(established, figures);
        ax25::wire::Established { effective, largest_packet, ..established.clone() }
    }

    fn call_status(call: session::Call, now: Instant) -> Option<ax25::wire::CallStatus> {
        let session::Call::Ax25(call) = call else { return None };
        Some(ax25::wire::CallStatus {
            t1_left: left(call.t1, now),
            t2_left: left(call.t2, now),
            t3_left: left(call.t3, now),
            idle_left: left(call.idle, now),
            tries: call.tries,
        })
    }

    fn not_connected(ended: ax25::wire::Ended) -> Cause<ax25::wire::NotConnected> {
        match ended {
            ax25::wire::Ended::TimedOut => Cause::Protocol(ax25::wire::NotConnected::TimedOut),
            ax25::wire::Ended::FrameReject => {
                Cause::Protocol(ax25::wire::NotConnected::FrameReject)
            }
            ax25::wire::Ended::Disconnected
            | ax25::wire::Ended::DmAllAcknowledged
            | ax25::wire::Ended::Reset
            | ax25::wire::Ended::Shutdown
            | ax25::wire::Ended::ShutdownUnacknowledged
            | ax25::wire::Ended::Unknown => Cause::Local(Local::Abandoned),
        }
    }

    fn clear(clear: Never) -> session::Clear {
        match clear {}
    }

    fn ended(reason: Reason) -> ax25::wire::Ended {
        match reason {
            Reason::Disconnected | Reason::Cleared { .. } => ax25::wire::Ended::Disconnected,
            Reason::AllAcknowledged => ax25::wire::Ended::DmAllAcknowledged,
            Reason::Reset => ax25::wire::Ended::Reset,
            Reason::FrameReject => ax25::wire::Ended::FrameReject,
            Reason::TimedOut => ax25::wire::Ended::TimedOut,
            Reason::Shutdown => ax25::wire::Ended::Shutdown,
            Reason::ShutdownUnacknowledged => ax25::wire::Ended::ShutdownUnacknowledged,
        }
    }

    fn largest_packet(established: &ax25::wire::Established, figures: &session::Figures) -> u32 {
        figures.link.as_ref().map_or(established.largest_packet, largest_packet)
    }

    fn answering_as(
        endpoint: &ax25::wire::Name,
        caller: &ax25::wire::Caller,
        settings: &[ax25::wire::Setting],
        port: impl Fn(&port::Name) -> Option<port::Num>,
    ) -> Option<Name> {
        let lists = Lists::Pid(pid_given(settings)?.into());
        let station = match endpoint.role {
            ax25::wire::Role::Station { .. } => caller.local,
            ax25::wire::Role::Digipeater(id) | ax25::wire::Role::CallsOnly(id) => id,
        };
        Some(Name::Ax25 { port: port(&caller.link.port)?, station: station.into(), lists })
    }

    fn may_be_given(
        endpoint: &ax25::wire::Name,
        settings: &[ax25::wire::Setting],
    ) -> Result<(), Malformed> {
        let lists = matches!(endpoint.role, ax25::wire::Role::Station { lists: Some(_), .. });
        if lists && settings.iter().any(|s| matches!(s, ax25::wire::Setting::EveryPid(_))) {
            return Err(Malformed::new(
                "options",
                "each circuit of an endpoint that lists PIDs is under one of them",
            ));
        }
        Ok(())
    }

    fn carries(
        endpoint: &ax25::wire::Name,
        caller: &ax25::wire::Caller,
        settings: &[ax25::wire::Setting],
        switch: &switch::Handle,
    ) -> Carries {
        switch::carries(settings, || match endpoint.role {
            ax25::wire::Role::Digipeater(_) => Carries::Digipeated,
            ax25::wire::Role::Station { .. } | ax25::wire::Role::CallsOnly(_) => {
                let port = switch.port_named(caller.link.port.as_ref()).unwrap_or(port::LOCAL);
                switch.every_pid_of(&LinkKey { port, remote: caller.remote, local: caller.local })
            }
        })
    }

    fn own(established: &ax25::wire::Established, carries: &Carries) -> Vec<ax25::wire::Setting> {
        let pid = ax25::wire::ClientPid::try_from(established.effective.pid).ok();
        let every_pid = ax25::wire::Setting::EveryPid(carries.every_pid());
        let stream = ax25::wire::Setting::Stream(carries.is_stream());
        pid.map(ax25::wire::Setting::Pid).into_iter().chain([every_pid, stream]).collect()
    }

    fn pid(own: &[ax25::wire::Setting]) -> Pid {
        pid_given(own).map_or(Pid::NoLayer3, Into::into)
    }

    fn named(ax25::wire::Under { pid, data }: ax25::wire::Under) -> (Pid, Bytes) {
        (pid.into(), data)
    }

    fn under(pid: Pid, data: Bytes) -> Option<ax25::wire::Under> {
        Some(ax25::wire::Under { pid: pid.into(), data })
    }

    fn qualified(data: Never) -> Bytes {
        match data {}
    }

    fn interrupt(data: Never) -> InterruptData {
        match data {}
    }

    fn may_reset(own: &[ax25::wire::Setting]) -> bool {
        Self::pid(own) == Pid::NoLayer3
    }

    fn reset(why: session::Reset) -> Option<ax25::wire::Restarted> {
        match why {
            session::Reset::Remote => Some(ax25::wire::Restarted::Remote),
            session::Reset::FrameReject => Some(ax25::wire::Restarted::FrameReject),
            session::Reset::Rose { .. } => None,
        }
    }

    fn dropped(count: u64) -> Option<u64> {
        Some(count)
    }

    fn lost(why: session::Loss) -> ax25::wire::Lost {
        match why {
            session::Loss::Decompression => ax25::wire::Lost::Decompression,
            session::Loss::BoundExceeded => ax25::wire::Lost::BoundExceeded,
            session::Loss::Interleaved => ax25::wire::Lost::Interleaved,
            session::Loss::Reassembly => ax25::wire::Lost::Reassembly,
        }
    }
}

impl Rings for Netrom {
    const KIND: Kind = Kind::Netrom;
    const ANSWER_TIME: Duration = Duration::from_secs(30);
    const LIVE: &[netrom::wire::OptionName] = &[
        netrom::wire::OptionName::Window,
        netrom::wire::OptionName::T1,
        netrom::wire::OptionName::N2,
        netrom::wire::OptionName::Busy,
        netrom::wire::OptionName::Idle,
        netrom::wire::OptionName::Paclen,
    ];

    fn datagram(datagram: netrom::wire::Received) -> Option<netrom::wire::Received> {
        Some(datagram)
    }

    fn handed(ring: Ring<Netrom>) -> HandedCall {
        HandedCall::Netrom(ring)
    }

    fn caller(
        call: Incoming,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<(netrom::wire::Caller, Answer<netrom::wire::Setting>)> {
        let Incoming::Circuit { node, user, dialled, window, through, held } = call else {
            return None;
        };
        let caller = netrom::wire::Caller {
            remote: netrom::wire::Address { node, user },
            local: dialled,
            window: u32::from(window),
            through: neighbor_linked(through, link),
        };
        Some((caller, Answer::Held(held)))
    }

    fn established(
        caller: &netrom::wire::Caller,
        up: &session::Established,
        _settings: &[netrom::wire::Setting],
        link: impl Fn(Beneath) -> Link,
    ) -> netrom::wire::Established {
        let (window, through) = match up {
            session::Established::Netrom { window, through } => (u32::from(window.get()), *through),
            session::Established::Ax25(_)
            | session::Established::Rose { .. }
            | session::Established::Loopback => (caller.window, None),
        };
        netrom::wire::Established {
            remote: caller.remote,
            local: netrom::wire::Address { node: caller.local, user: caller.local },
            window,
            largest_packet: LARGEST_PACKET,
            through: through
                .map_or_else(|| caller.through.clone(), |through| neighbor_linked(through, link)),
        }
    }

    fn current(
        established: &netrom::wire::Established,
        figures: &session::Figures,
        link: impl Fn(Beneath) -> Link,
    ) -> netrom::wire::Established {
        let window = figures.sending.window.map(|window| window.get().into());
        let through = figures.through.map(|through| neighbor_linked(through, link));
        netrom::wire::Established {
            window: window.unwrap_or(established.window),
            through: through.unwrap_or_else(|| established.through.clone()),
            ..established.clone()
        }
    }

    fn moved(
        told: &netrom::wire::Established,
        now: &netrom::wire::Established,
    ) -> Option<ax25::wire::NeighborLinked> {
        (told.through != now.through).then(|| now.through.clone())
    }

    fn carries(
        _endpoint: &netrom::wire::Name,
        _caller: &netrom::wire::Caller,
        settings: &[netrom::wire::Setting],
        _switch: &switch::Handle,
    ) -> Carries {
        wire::Kind::of(settings).into()
    }

    fn own(
        _established: &netrom::wire::Established,
        carries: &Carries,
    ) -> Vec<netrom::wire::Setting> {
        vec![netrom::wire::Setting::Stream(carries.is_stream())]
    }

    fn call_status(call: session::Call, now: Instant) -> Option<netrom::wire::CallStatus> {
        let session::Call::Netrom(call) = call else { return None };
        Some(netrom::wire::CallStatus {
            t1_left: left(call.t1, now),
            t2_left: left(call.t2, now),
            busy_left: left(call.busy, now),
            idle_left: left(call.idle, now),
            tries: call.tries,
        })
    }

    fn not_connected(ended: netrom::wire::Ended) -> Cause<netrom::wire::NotConnected> {
        match ended {
            netrom::wire::Ended::TimedOut => Cause::Protocol(netrom::wire::NotConnected::TimedOut),
            netrom::wire::Ended::Disconnected
            | netrom::wire::Ended::Reset
            | netrom::wire::Ended::Shutdown
            | netrom::wire::Ended::ShutdownUnacknowledged
            | netrom::wire::Ended::Unknown => Cause::Local(Local::Abandoned),
        }
    }

    fn clear(clear: Never) -> session::Clear {
        match clear {}
    }

    fn ended(reason: Reason) -> netrom::wire::Ended {
        match reason {
            Reason::Disconnected | Reason::AllAcknowledged | Reason::Cleared { .. } => {
                netrom::wire::Ended::Disconnected
            }
            Reason::Reset | Reason::FrameReject => netrom::wire::Ended::Reset,
            Reason::TimedOut => netrom::wire::Ended::TimedOut,
            Reason::Shutdown => netrom::wire::Ended::Shutdown,
            Reason::ShutdownUnacknowledged => netrom::wire::Ended::ShutdownUnacknowledged,
        }
    }

    fn largest_packet(established: &netrom::wire::Established, _figures: &session::Figures) -> u32 {
        established.largest_packet
    }

    fn named(packet: Never) -> (Pid, Bytes) {
        match packet {}
    }

    fn qualified(data: Never) -> Bytes {
        match data {}
    }

    fn interrupt(data: Never) -> InterruptData {
        match data {}
    }

    fn may_reset(_own: &[netrom::wire::Setting]) -> bool {
        false
    }

    fn reset(_why: session::Reset) -> Option<Never> {
        None
    }

    fn lost(_why: session::Loss) -> netrom::wire::Lost {
        netrom::wire::Lost::Reassembly
    }
}

impl Rings for Rose {
    const KIND: Kind = Kind::Rose;
    const ANSWER_TIME: Duration = Duration::from_secs(60);
    const LIVE: &[rose::wire::OptionName] = &[
        rose::wire::OptionName::T2,
        rose::wire::OptionName::T3,
        rose::wire::OptionName::Idle,
        rose::wire::OptionName::Paclen,
        rose::wire::OptionName::HoldBack,
    ];

    fn handed(ring: Ring<Rose>) -> HandedCall {
        HandedCall::Rose(ring)
    }

    fn caller(
        call: Incoming,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<(rose::wire::Caller, Answer<rose::wire::Setting>)> {
        let Incoming::Rose {
            called,
            ax25,
            calling,
            user,
            via,
            called_via,
            through,
            lci,
            random_number,
            held,
            user_data,
        } = call
        else {
            return None;
        };
        let caller = rose::wire::Caller {
            remote: rose::wire::Party { address: calling, ax25: user },
            local: rose::wire::Party { address: called, ax25 },
            via: path(via),
            called_via: path(called_via),
            lci,
            random_number,
            user_data,
            through: neighbor_linked(through, link),
        };
        Some((caller, Answer::Held(held)))
    }

    fn established(
        caller: &rose::wire::Caller,
        up: &session::Established,
        _settings: &[rose::wire::Setting],
        link: impl Fn(Beneath) -> Link,
    ) -> rose::wire::Established {
        let (lci, through, largest_packet) = match up {
            session::Established::Rose { lci, through, largest_packet } => {
                (u32::from(lci.value()), neighbor_linked(*through, link), *largest_packet)
            }
            session::Established::Ax25(_)
            | session::Established::Netrom { .. }
            | session::Established::Loopback => (0, caller.through.clone(), LARGEST_PACKET),
        };
        rose::wire::Established {
            remote: caller.remote,
            local: caller.local,
            lci,
            largest_packet,
            through,
        }
    }

    fn call_status(call: session::Call, now: Instant) -> Option<rose::wire::CallStatus> {
        let session::Call::Rose(call) = call else { return None };
        Some(rose::wire::CallStatus {
            state: call.state,
            timer_left: left(call.timer, now),
            idle_left: left(call.idle, now),
        })
    }

    fn not_connected(ended: rose::wire::Cleared) -> Cause<rose::wire::Cleared> {
        Cause::Protocol(ended)
    }

    fn largest_packet(established: &rose::wire::Established, _figures: &session::Figures) -> u32 {
        established.largest_packet
    }

    fn named(packet: Never) -> (Pid, Bytes) {
        match packet {}
    }

    fn qualified(data: Bytes) -> Bytes {
        data
    }

    fn qualify(data: Bytes) -> Option<Bytes> {
        Some(data)
    }

    fn interrupt(data: InterruptData) -> InterruptData {
        data
    }

    fn interruption(data: InterruptData) -> Option<InterruptData> {
        Some(data)
    }

    fn interrupted(
        answer: Result<(), rose::wire::InterruptRefused>,
    ) -> Option<Result<(), rose::wire::InterruptRefused>> {
        Some(answer)
    }

    fn may_reset(_own: &[rose::wire::Setting]) -> bool {
        true
    }

    fn reset(why: session::Reset) -> Option<rose::wire::Cause> {
        match why {
            session::Reset::Rose { cause, diagnostic } => {
                Some(rose::wire::Cause { cause: cause.into(), diagnostic })
            }
            session::Reset::Remote | session::Reset::FrameReject => None,
        }
    }

    fn lost(_why: session::Loss) -> rose::wire::Lost {
        rose::wire::Lost::Reassembly
    }

    fn clear(rose::wire::Cause { cause, diagnostic }: rose::wire::Cause) -> session::Clear {
        session::Clear { cause: cause.into(), diagnostic }
    }

    fn ended(reason: Reason) -> rose::wire::Cleared {
        let unexplained = |local| rose::wire::Cleared {
            cause: rose::wire::Cause { cause: 0, diagnostic: 0 },
            local,
            failed_at: None,
        };
        match reason {
            Reason::Cleared { cause, diagnostic, failed_at, local } => rose::wire::Cleared {
                cause: rose::wire::Cause { cause: cause.into(), diagnostic },
                local,
                failed_at: failed_at
                    .map(|at| rose::wire::Station { address: at.address, ax25: at.call }),
            },
            Reason::TimedOut | Reason::Shutdown | Reason::ShutdownUnacknowledged => {
                unexplained(true)
            }
            Reason::Disconnected
            | Reason::AllAcknowledged
            | Reason::Reset
            | Reason::FrameReject => unexplained(false),
        }
    }
}

#[cfg(test)]
mod tests;

fn largest_packet(up: &session::Effective) -> u32 {
    u32::try_from(up.largest_packet).unwrap_or(u32::MAX)
}
