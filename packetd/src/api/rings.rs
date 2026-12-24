// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use bytes::Bytes;
use urf::codec::rose::packet::InterruptData;
use urf::types::station;
use urf::wire::calls::{Ax25, Cause, HandedCall, Netrom, Never, Protocol, Ring, Rose};
use urf::wire::link::Link;
use urf::wire::{Bounded, Local, Setting, Via, ax25, netrom, rose};
use urf_protocol::ax25::{Modulus, Pid};

use super::Refused;
use super::descriptor::Spoken;
use super::names::{Lists, Name};
use crate::listener::{Answer, Incoming, Kind, Through};
use crate::port;
use crate::served::LARGEST_PACKET;
use crate::session;
use crate::switch::{Beneath, LinkKey};

pub(crate) trait Rings: Protocol<Setting: session::Tunes> + Spoken {
    const KIND: Kind;
    const ANSWER_TIME: Duration;
    const LIVE: &[<Self::Setting as Setting>::Name];

    fn datagram(_datagram: netrom::Received) -> Option<Self::Packet> {
        None
    }

    fn packet(_packet: ax25::Received) -> Option<Self::Packet> {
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
        let taken = |setting: &Self::Setting| {
            Self::LIVE.contains(&setting.name()) || Self::rang_with(caller, setting)
        };
        if Self::rides_layer3(caller) && !settings.iter().all(taken) {
            return Err(Refused::NotLive);
        }
        Ok(())
    }

    fn established(
        caller: &Self::Caller,
        up: &session::Established,
        settings: &[Self::Setting],
        link: impl Fn(Beneath) -> Link,
    ) -> Self::Established;

    fn ended(why: session::Closed) -> Cause<Self::Ended>;

    fn shut(why: session::Closed) -> Cause<Self::Ended> {
        Self::ended(why)
    }

    fn current(
        established: &Self::Established,
        _figures: &session::Figures,
        _link: impl Fn(Beneath) -> Link,
    ) -> Self::Established {
        established.clone()
    }

    fn largest_packet(established: &Self::Established, figures: &session::Figures) -> u32;

    fn own(_established: &Self::Established) -> Option<Self::Setting> {
        None
    }

    fn pid(_own: Option<&Self::Setting>) -> Pid {
        Pid::NoLayer3
    }

    fn qualified(data: Self::Qualified) -> Bytes;

    fn qualify(_data: Bytes) -> Option<Self::Qualified> {
        None
    }

    fn interrupt(data: Self::Interrupt) -> InterruptData;

    fn interruption(_data: InterruptData) -> Option<Self::Interrupt> {
        None
    }

    fn interrupted(_answer: Result<(), rose::InterruptRefused>) -> Option<Self::Interrupted> {
        None
    }

    fn reset(why: session::Reset) -> Option<Self::Reset>;

    fn lost(why: session::Loss) -> Self::Lost;

    fn dropped(_count: u64) -> Option<Self::Drops> {
        None
    }

    fn call_status(_call: session::RoseCall, _now: Instant) -> Option<Self::CallStatus> {
        None
    }

    fn not_connected(ended: Self::Ended) -> Cause<Self::NotConnected>;

    fn clear(clear: Self::Clear) -> session::Clear;
}

pub(crate) fn local(why: session::Closed) -> Option<Local> {
    match why {
        session::Closed::LinkFailure => Some(Local::PortDown),
        session::Closed::Idle => Some(Local::Idle),
        session::Closed::DaemonShutdown => Some(Local::Stopping),
        session::Closed::NoRoute => Some(Local::NoRoute),
        session::Closed::AlreadyLinked | session::Closed::InternodeLink => {
            Some(Local::AlreadyLinked)
        }
        session::Closed::Normal
        | session::Closed::DmAllAcknowledged
        | session::Closed::Reset
        | session::Closed::FrameReject
        | session::Closed::Timeout
        | session::Closed::Busy
        | session::Closed::Cleared { .. } => None,
    }
}

pub(crate) fn effective(
    up: &session::Effective,
    pid: impl Into<u8>,
    settings: &[ax25::Setting],
) -> ax25::Effective {
    let n1 = u32::from(up.n1);
    let effective = ax25::Effective {
        version: Some(version(up.modulus)),
        modulus: Some(up.modulus),
        window: u32::from(up.window),
        n1,
        paclen: n1,
        pid: pid.into(),
        compression: up.compression,
    };
    with_ours(effective, settings)
}

fn with_ours(mut effective: ax25::Effective, settings: &[ax25::Setting]) -> ax25::Effective {
    for setting in settings {
        match setting {
            ax25::Setting::Paclen(asked) => effective.paclen = asked.get().min(effective.n1),
            ax25::Setting::Pid(pid) => effective.pid = (*pid).into(),
            ax25::Setting::Window(asked) => effective.window = asked.get().min(effective.window),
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
) -> ax25::NeighborLinked {
    ax25::NeighborLinked { neighbor: through.remote, link: link(Beneath::Neighbor(through)) }
}

fn behind(through: Option<Through>) -> Vec<station::Id> {
    through.map(|through| through.behind).unwrap_or_default()
}

fn version(modulus: Modulus) -> ax25::Version {
    match modulus {
        Modulus::Mod8 => ax25::Version::V2_0,
        Modulus::Mod128 => ax25::Version::V2_2,
    }
}

pub(crate) fn pid_given(settings: &[ax25::Setting]) -> Option<ax25::ClientPid> {
    settings.iter().find_map(|setting| match setting {
        ax25::Setting::Pid(pid) => Some(*pid),
        _ => None,
    })
}

impl Rings for Ax25 {
    const KIND: Kind = Kind::Ax25;
    const ANSWER_TIME: Duration = Duration::from_secs(5);
    const LIVE: &[ax25::OptionName] = &[
        ax25::OptionName::Paclen,
        ax25::OptionName::Window,
        ax25::OptionName::N2,
        ax25::OptionName::T1,
        ax25::OptionName::T2,
        ax25::OptionName::T3,
        ax25::OptionName::Idle,
    ];

    fn packet(packet: ax25::Received) -> Option<ax25::Received> {
        Some(packet)
    }

    fn handed(ring: Ring<Ax25>) -> HandedCall {
        HandedCall::Ax25(ring)
    }

    fn caller(
        call: Incoming,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<(ax25::Caller, Answer<ax25::Setting>)> {
        let text = ax25::ClientPid::TEXT;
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
        let caller = ax25::Caller {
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

    fn rides_layer3(caller: &ax25::Caller) -> bool {
        caller.rides_link
    }

    fn rang_with(caller: &ax25::Caller, setting: &ax25::Setting) -> bool {
        *setting == ax25::Setting::Pid(caller.pid)
    }

    fn established(
        caller: &ax25::Caller,
        up: &session::Established,
        settings: &[ax25::Setting],
        _link: impl Fn(Beneath) -> Link,
    ) -> ax25::Established {
        let (effective, largest_packet) = match up {
            session::Established::Ax25(up) => {
                (effective(up, caller.pid, settings), largest_packet(up))
            }
            session::Established::Netrom { .. }
            | session::Established::Rose { .. }
            | session::Established::Loopback => {
                let effective = ax25::Effective {
                    version: None,
                    modulus: None,
                    window: 0,
                    n1: LARGEST_PACKET,
                    paclen: LARGEST_PACKET,
                    pid: ax25::ClientPid::TEXT.into(),
                    compression: false,
                };
                (with_ours(effective, settings), LARGEST_PACKET)
            }
        };
        ax25::Established {
            remote: caller.remote,
            local: caller.local,
            via: caller.via.clone(),
            effective,
            largest_packet,
            link: caller.link.clone(),
        }
    }

    fn current(
        established: &ax25::Established,
        figures: &session::Figures,
        _link: impl Fn(Beneath) -> Link,
    ) -> ax25::Established {
        let connected = &established.effective;
        let settled = figures.link.map(|up| effective(&up, ax25::ClientPid::TEXT, &[]));
        let settled = settled.unwrap_or_else(|| connected.clone());
        let window = figures.sending.window.map(|window| window.get().into());
        let effective = ax25::Effective {
            window: window.unwrap_or(connected.window),
            paclen: figures.paclen.map_or(connected.paclen, Bounded::get),
            pid: connected.pid,
            ..settled
        };
        let largest_packet = Self::largest_packet(established, figures);
        ax25::Established { effective, largest_packet, ..established.clone() }
    }

    fn not_connected(ended: ax25::Ended) -> Cause<ax25::NotConnected> {
        match ended {
            ax25::Ended::TimedOut => Cause::Protocol(ax25::NotConnected::TimedOut),
            ax25::Ended::FrameReject => Cause::Protocol(ax25::NotConnected::FrameReject),
            ax25::Ended::Disconnected
            | ax25::Ended::DmAllAcknowledged
            | ax25::Ended::Reset
            | ax25::Ended::Shutdown
            | ax25::Ended::ShutdownUnacknowledged
            | ax25::Ended::Unknown => Cause::Local(Local::Abandoned),
        }
    }

    fn clear(clear: Never) -> session::Clear {
        match clear {}
    }

    fn ended(why: session::Closed) -> Cause<ax25::Ended> {
        local(why).map_or_else(|| Cause::Protocol(ended_on_the_link(why)), Cause::Local)
    }

    fn shut(why: session::Closed) -> Cause<ax25::Ended> {
        match why {
            session::Closed::Normal | session::Closed::DmAllAcknowledged => {
                Cause::Protocol(ax25::Ended::Shutdown)
            }
            session::Closed::Timeout => Cause::Protocol(ax25::Ended::ShutdownUnacknowledged),
            why => Self::ended(why),
        }
    }

    fn largest_packet(established: &ax25::Established, figures: &session::Figures) -> u32 {
        figures.link.as_ref().map_or(established.largest_packet, largest_packet)
    }

    fn answering_as(
        endpoint: &ax25::Name,
        caller: &ax25::Caller,
        settings: &[ax25::Setting],
        port: impl Fn(&port::Name) -> Option<port::Num>,
    ) -> Option<Name> {
        let lists = Lists::Pid(pid_given(settings)?.into());
        let station = match endpoint.role {
            ax25::Role::Station { .. } => caller.local,
            ax25::Role::Digipeater(id) => id,
        };
        Some(Name::Ax25 { port: port(&caller.link.port)?, station: station.into(), lists })
    }

    fn own(established: &ax25::Established) -> Option<ax25::Setting> {
        ax25::ClientPid::try_from(established.effective.pid).ok().map(ax25::Setting::Pid)
    }

    fn pid(own: Option<&ax25::Setting>) -> Pid {
        match own {
            Some(ax25::Setting::Pid(pid)) => (*pid).into(),
            _ => Pid::NoLayer3,
        }
    }

    fn qualified(data: Never) -> Bytes {
        match data {}
    }

    fn interrupt(data: Never) -> InterruptData {
        match data {}
    }

    fn reset(why: session::Reset) -> Option<ax25::Restarted> {
        match why {
            session::Reset::Remote => Some(ax25::Restarted::Remote),
            session::Reset::FrameReject => Some(ax25::Restarted::FrameReject),
            session::Reset::Rose(_) => None,
        }
    }

    fn dropped(count: u64) -> Option<u64> {
        Some(count)
    }

    fn lost(why: session::Loss) -> ax25::Lost {
        match why {
            session::Loss::Decompression => ax25::Lost::Decompression,
            session::Loss::BoundExceeded => ax25::Lost::BoundExceeded,
            session::Loss::Interleaved => ax25::Lost::Interleaved,
            session::Loss::Reassembly => ax25::Lost::Reassembly,
        }
    }
}

impl Rings for Netrom {
    const KIND: Kind = Kind::Netrom;
    const ANSWER_TIME: Duration = Duration::from_secs(30);
    const LIVE: &[netrom::OptionName] = &[
        netrom::OptionName::Window,
        netrom::OptionName::T1,
        netrom::OptionName::N2,
        netrom::OptionName::Busy,
        netrom::OptionName::Idle,
        netrom::OptionName::Paclen,
    ];

    fn datagram(datagram: netrom::Received) -> Option<netrom::Received> {
        Some(datagram)
    }

    fn handed(ring: Ring<Netrom>) -> HandedCall {
        HandedCall::Netrom(ring)
    }

    fn caller(
        call: Incoming,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<(netrom::Caller, Answer<netrom::Setting>)> {
        let Incoming::Circuit { node, user, dialled, window, through, held } = call else {
            return None;
        };
        let caller = netrom::Caller {
            remote: netrom::Address { node, user },
            local: dialled,
            window: u32::from(window),
            through: neighbor_linked(through, link),
        };
        Some((caller, Answer::Held(held)))
    }

    fn established(
        caller: &netrom::Caller,
        up: &session::Established,
        _settings: &[netrom::Setting],
        link: impl Fn(Beneath) -> Link,
    ) -> netrom::Established {
        let (window, through) = match up {
            session::Established::Netrom { window, through } => (u32::from(window.get()), *through),
            session::Established::Ax25(_)
            | session::Established::Rose { .. }
            | session::Established::Loopback => (caller.window, None),
        };
        netrom::Established {
            remote: caller.remote,
            local: netrom::Address { node: caller.local, user: caller.local },
            window,
            largest_packet: LARGEST_PACKET,
            through: through
                .map_or_else(|| caller.through.clone(), |through| neighbor_linked(through, link)),
        }
    }

    fn current(
        established: &netrom::Established,
        figures: &session::Figures,
        link: impl Fn(Beneath) -> Link,
    ) -> netrom::Established {
        let window = figures.sending.window.map(|window| window.get().into());
        let through = figures.through.map(|through| neighbor_linked(through, link));
        netrom::Established {
            window: window.unwrap_or(established.window),
            through: through.unwrap_or_else(|| established.through.clone()),
            ..established.clone()
        }
    }

    fn not_connected(ended: netrom::Ended) -> Cause<netrom::NotConnected> {
        match ended {
            netrom::Ended::TimedOut => Cause::Protocol(netrom::NotConnected::TimedOut),
            netrom::Ended::Disconnected
            | netrom::Ended::Reset
            | netrom::Ended::Shutdown
            | netrom::Ended::ShutdownUnacknowledged
            | netrom::Ended::Unknown => Cause::Local(Local::Abandoned),
        }
    }

    fn clear(clear: Never) -> session::Clear {
        match clear {}
    }

    fn ended(why: session::Closed) -> Cause<netrom::Ended> {
        local(why).map_or_else(
            || {
                Cause::Protocol(match why {
                    session::Closed::Timeout => netrom::Ended::TimedOut,
                    session::Closed::Reset => netrom::Ended::Reset,
                    _ => netrom::Ended::Disconnected,
                })
            },
            Cause::Local,
        )
    }

    fn shut(why: session::Closed) -> Cause<netrom::Ended> {
        match why {
            session::Closed::Normal => Cause::Protocol(netrom::Ended::Shutdown),
            session::Closed::Timeout => Cause::Protocol(netrom::Ended::ShutdownUnacknowledged),
            why => Self::ended(why),
        }
    }

    fn largest_packet(established: &netrom::Established, _figures: &session::Figures) -> u32 {
        established.largest_packet
    }

    fn qualified(data: Never) -> Bytes {
        match data {}
    }

    fn interrupt(data: Never) -> InterruptData {
        match data {}
    }

    fn reset(_why: session::Reset) -> Option<Never> {
        None
    }

    fn lost(_why: session::Loss) -> netrom::Lost {
        netrom::Lost::Reassembly
    }
}

impl Rings for Rose {
    const KIND: Kind = Kind::Rose;
    const ANSWER_TIME: Duration = Duration::from_secs(60);
    const LIVE: &[rose::OptionName] = &[
        rose::OptionName::T2,
        rose::OptionName::T3,
        rose::OptionName::Idle,
        rose::OptionName::Paclen,
        rose::OptionName::HoldBack,
    ];

    fn handed(ring: Ring<Rose>) -> HandedCall {
        HandedCall::Rose(ring)
    }

    fn caller(
        call: Incoming,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<(rose::Caller, Answer<rose::Setting>)> {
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
        let caller = rose::Caller {
            remote: rose::Party { address: calling, ax25: user },
            local: rose::Party { address: called, ax25 },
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
        caller: &rose::Caller,
        up: &session::Established,
        _settings: &[rose::Setting],
        link: impl Fn(Beneath) -> Link,
    ) -> rose::Established {
        let (lci, through, largest_packet) = match up {
            session::Established::Rose { lci, through, largest_packet } => {
                (u32::from(lci.value()), neighbor_linked(*through, link), *largest_packet)
            }
            session::Established::Ax25(_)
            | session::Established::Netrom { .. }
            | session::Established::Loopback => (0, caller.through.clone(), LARGEST_PACKET),
        };
        rose::Established {
            remote: caller.remote,
            local: caller.local,
            lci,
            largest_packet,
            through,
        }
    }

    fn call_status(call: session::RoseCall, now: Instant) -> Option<rose::CallStatus> {
        let left = |until: Instant| until.saturating_duration_since(now);
        Some(rose::CallStatus {
            state: call.state,
            timer_left: call.timer.map(left),
            idle_left: call.idle.map(left),
        })
    }

    fn not_connected(ended: rose::Cleared) -> Cause<rose::Cleared> {
        Cause::Protocol(ended)
    }

    fn largest_packet(established: &rose::Established, _figures: &session::Figures) -> u32 {
        established.largest_packet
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
        answer: Result<(), rose::InterruptRefused>,
    ) -> Option<Result<(), rose::InterruptRefused>> {
        Some(answer)
    }

    fn reset(why: session::Reset) -> Option<rose::Cause> {
        match why {
            session::Reset::Rose(session::Clear { cause, diagnostic }) => {
                Some(rose::Cause { cause, diagnostic })
            }
            session::Reset::Remote | session::Reset::FrameReject => None,
        }
    }

    fn lost(_why: session::Loss) -> rose::Lost {
        rose::Lost::Reassembly
    }

    fn clear(rose::Cause { cause, diagnostic }: rose::Cause) -> session::Clear {
        session::Clear { cause, diagnostic }
    }

    fn ended(why: session::Closed) -> Cause<rose::Cleared> {
        let (cause, failed_at, ours) = match why {
            session::Closed::Cleared { cause, diagnostic, failed_at, local } => {
                (rose::Cause { cause, diagnostic }, failed_at, local)
            }
            _ => (rose::Cause { cause: 0, diagnostic: 0 }, None, why == session::Closed::Timeout),
        };
        let failed_at = failed_at.map(|at| rose::Station { address: at.address, ax25: at.call });
        local(why)
            .map_or(Cause::Protocol(rose::Cleared { cause, local: ours, failed_at }), Cause::Local)
    }
}

#[cfg(test)]
mod tests;

fn ended_on_the_link(why: session::Closed) -> ax25::Ended {
    match why {
        session::Closed::Timeout => ax25::Ended::TimedOut,
        session::Closed::DmAllAcknowledged => ax25::Ended::DmAllAcknowledged,
        session::Closed::Reset => ax25::Ended::Reset,
        session::Closed::FrameReject => ax25::Ended::FrameReject,
        _ => ax25::Ended::Disconnected,
    }
}

fn largest_packet(up: &session::Effective) -> u32 {
    u32::try_from(up.largest_packet).unwrap_or(u32::MAX)
}
