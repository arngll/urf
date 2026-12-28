// SPDX-License-Identifier: ISC

use std::fmt::Display;

use super::NotConnected;
use crate::circuit::{Close, Loss, Reason, Received, Reset, ResetReason};
use crate::packet::calls::{Ax25, Cause, Netrom, Never, Rose};
use crate::packet::link::Link;
use crate::packet::wire::{Local, Malformed, Settings};
use crate::packet::{self, Calls, Closed};
use crate::session;
use crate::station;
use crate::transport::{Address, Called, Endpoint, Protocol};
use crate::{ax25, netrom, rose};

pub(super) trait Carries: Calls {
    fn calling(caller: &Self::Caller) -> session::Info;
    fn info(established: &Self::Established) -> session::Info;
    fn link(through: Self::Through) -> session::Link;
    fn user(established: &Self::Established, inbound: bool) -> Option<station::Id>;
    fn named(name: &Self::Name) -> Option<station::Id>;
    fn dialed(source: &Self::Source, dial: &Self::Dial) -> Vec<station::Id>;
    fn paclen(setting: &Self::Setting) -> Option<u32>;
    fn not_connected(why: Self::NotConnected) -> NotConnected;
    fn ended(why: Self::Ended) -> Close;
    fn lost(why: Self::Lost) -> Loss;
    fn reset(why: Self::Reset) -> String;
}

fn link_failure(why: impl Display) -> Close {
    Close { reason: Reason::LinkFailure, detail: why.to_string() }
}

fn daemon_failure(why: impl Display) -> Close {
    Close { reason: Reason::DaemonFailure, detail: why.to_string() }
}

fn timed_out() -> Close {
    Close { reason: Reason::Timeout, detail: String::new() }
}

fn cleared(why: &rose::wire::Cleared) -> Reason {
    Reason::Cleared {
        cause: u32::from(why.cause.cause),
        diagnostic: u32::from(why.cause.diagnostic),
        local: why.local,
    }
}

fn local(why: Local) -> Close {
    match why {
        Local::Aborted | Local::Idle => Close::normal(),
        Local::PortDown | Local::NoRoute => link_failure(why),
        Local::Stopping => Close { reason: Reason::DaemonShutdown, detail: why.to_string() },
        _ => daemon_failure(why),
    }
}

fn first_link(through: &ax25::wire::NeighborLinked) -> session::Link {
    session::Link {
        port: through.link.port.clone(),
        local: through.local,
        remote: through.neighbor,
    }
}

fn over_ax25(remote: station::Id, local: station::Id, link: &Link) -> session::Info {
    session::Info {
        remote: Address::Station(remote),
        local: Address::Station(local),
        user: None,
        protocol: Protocol::Ax25,
        link: session::Link { port: link.port.clone(), local, remote },
    }
}

fn over_netrom(
    remote: &netrom::wire::Address,
    local: station::Id,
    through: &ax25::wire::NeighborLinked,
) -> session::Info {
    session::Info {
        remote: Address::Station(remote.node),
        local: Address::Station(local),
        user: Some(remote.user),
        protocol: Protocol::Netrom,
        link: first_link(through),
    }
}

fn over_rose(
    remote: &rose::wire::Party,
    local: &rose::wire::Party,
    through: &ax25::wire::NeighborLinked,
) -> session::Info {
    session::Info {
        remote: Address::X121(remote.address),
        local: local.ax25.map_or(Address::X121(local.address), Address::Station),
        user: remote.ax25,
        protocol: Protocol::Rose,
        link: first_link(through),
    }
}

impl Carries for Ax25 {
    fn calling(caller: &ax25::wire::Caller) -> session::Info {
        over_ax25(caller.remote, caller.local, &caller.link)
    }

    fn info(established: &ax25::wire::Established) -> session::Info {
        over_ax25(established.remote, established.local, &established.link)
    }

    fn link(through: Never) -> session::Link {
        match through {}
    }

    fn user(_: &ax25::wire::Established, _: bool) -> Option<station::Id> {
        None
    }

    fn named(name: &ax25::wire::Name) -> Option<station::Id> {
        match &name.role {
            ax25::wire::Role::Station { station, .. } => station.id(),
            ax25::wire::Role::Digipeater(id) | ax25::wire::Role::CallsOnly(id) => Some(*id),
        }
    }

    fn dialed(source: &station::Id, dial: &ax25::wire::Dial) -> Vec<station::Id> {
        vec![*source, dial.destination]
    }

    fn paclen(setting: &ax25::wire::Setting) -> Option<u32> {
        match setting {
            ax25::wire::Setting::Paclen(paclen) => Some(paclen.get()),
            _ => None,
        }
    }

    fn not_connected(why: ax25::wire::NotConnected) -> NotConnected {
        match why {
            ax25::wire::NotConnected::Refused => NotConnected::Refused,
            ax25::wire::NotConnected::TimedOut => NotConnected::TimedOut,
            ax25::wire::NotConnected::FrameReject | ax25::wire::NotConnected::Unknown => {
                NotConnected::Failed(why.to_string())
            }
        }
    }

    fn ended(why: ax25::wire::Ended) -> Close {
        match why {
            ax25::wire::Ended::Disconnected
            | ax25::wire::Ended::DmAllAcknowledged
            | ax25::wire::Ended::Shutdown
            | ax25::wire::Ended::ShutdownUnacknowledged => Close::normal(),
            ax25::wire::Ended::TimedOut => timed_out(),
            ax25::wire::Ended::Reset | ax25::wire::Ended::FrameReject => link_failure(why),
            ax25::wire::Ended::Unknown => daemon_failure(why),
        }
    }

    fn lost(why: ax25::wire::Lost) -> Loss {
        match why {
            ax25::wire::Lost::Reassembly => Loss::Reassembly,
            ax25::wire::Lost::Decompression => Loss::Decompression,
            ax25::wire::Lost::BoundExceeded => Loss::BoundExceeded,
            ax25::wire::Lost::Interleaved => Loss::Interleaved,
            ax25::wire::Lost::Unknown => Loss::Unknown,
        }
    }

    fn reset(why: ax25::wire::Restarted) -> String {
        match why {
            ax25::wire::Restarted::Remote => String::new(),
            ax25::wire::Restarted::FrameReject | ax25::wire::Restarted::Unknown => why.to_string(),
        }
    }
}

impl Carries for Netrom {
    fn calling(caller: &netrom::wire::Caller) -> session::Info {
        over_netrom(&caller.remote, caller.local, &caller.through)
    }

    fn info(established: &netrom::wire::Established) -> session::Info {
        over_netrom(&established.remote, established.local.node, &established.through)
    }

    fn link(through: ax25::wire::NeighborLinked) -> session::Link {
        first_link(&through)
    }

    fn user(established: &netrom::wire::Established, inbound: bool) -> Option<station::Id> {
        let caller = if inbound { &established.remote } else { &established.local };
        Some(caller.user)
    }

    fn named(name: &netrom::wire::Name) -> Option<station::Id> {
        match name {
            netrom::wire::Name::Station { id, .. } => Some(*id),
            netrom::wire::Name::Datagrams { node, .. } => Some(*node),
            netrom::wire::Name::CallsOnly | netrom::wire::Name::AnySsid(_) => None,
        }
    }

    fn dialed(source: &station::Id, dial: &netrom::wire::Dial) -> Vec<station::Id> {
        let called = match &dial.destination {
            netrom::wire::Called::Node(id) => Some(*id),
            netrom::wire::Called::Alias(_) => None,
        };
        [Some(*source), Some(dial.user), called].into_iter().flatten().collect()
    }

    fn paclen(setting: &netrom::wire::Setting) -> Option<u32> {
        match setting {
            netrom::wire::Setting::Paclen(paclen) => Some(paclen.get()),
            _ => None,
        }
    }

    fn not_connected(why: netrom::wire::NotConnected) -> NotConnected {
        match why {
            netrom::wire::NotConnected::Refused => NotConnected::Refused,
            netrom::wire::NotConnected::TimedOut => NotConnected::TimedOut,
            netrom::wire::NotConnected::Unknown => NotConnected::Failed(why.to_string()),
        }
    }

    fn ended(why: netrom::wire::Ended) -> Close {
        match why {
            netrom::wire::Ended::Disconnected
            | netrom::wire::Ended::Shutdown
            | netrom::wire::Ended::ShutdownUnacknowledged => Close::normal(),
            netrom::wire::Ended::TimedOut => timed_out(),
            netrom::wire::Ended::Reset => link_failure(why),
            netrom::wire::Ended::Unknown => daemon_failure(why),
        }
    }

    fn lost(why: netrom::wire::Lost) -> Loss {
        match why {
            netrom::wire::Lost::Reassembly => Loss::Reassembly,
            netrom::wire::Lost::Unknown => Loss::Unknown,
        }
    }

    fn reset(why: Self::Reset) -> String {
        match why {}
    }
}

impl Carries for Rose {
    fn calling(caller: &rose::wire::Caller) -> session::Info {
        over_rose(&caller.remote, &caller.local, &caller.through)
    }

    fn info(established: &rose::wire::Established) -> session::Info {
        over_rose(&established.remote, &established.local, &established.through)
    }

    fn link(through: Never) -> session::Link {
        match through {}
    }

    fn user(established: &rose::wire::Established, _: bool) -> Option<station::Id> {
        established.remote.ax25
    }

    fn named(name: &rose::wire::Name) -> Option<station::Id> {
        name.ax25()
    }

    fn dialed(source: &rose::wire::Station, dial: &rose::wire::Dial) -> Vec<station::Id> {
        std::iter::once(source.ax25).chain(dial.called).collect()
    }

    fn paclen(setting: &rose::wire::Setting) -> Option<u32> {
        match setting {
            rose::wire::Setting::Paclen(paclen) => Some(paclen.get()),
            _ => None,
        }
    }

    fn not_connected(why: rose::wire::Cleared) -> NotConnected {
        NotConnected::Failed(why.to_string())
    }

    fn ended(why: rose::wire::Cleared) -> Close {
        Close { reason: cleared(&why), detail: String::new() }
    }

    fn lost(why: rose::wire::Lost) -> Loss {
        match why {
            rose::wire::Lost::Reassembly => Loss::Reassembly,
            rose::wire::Lost::Unknown => Loss::Unknown,
        }
    }

    fn reset(why: rose::wire::Cause) -> String {
        why.to_string()
    }
}

fn closed<P: Carries>(why: Closed<P>) -> Close {
    match why {
        Closed::Ended(Cause::Local(why)) => local(why),
        Closed::Ended(Cause::Protocol(why)) => P::ended(why),
        Closed::Gone(gone) => daemon_failure(gone),
    }
}

pub(super) fn received<P: Carries>(received: packet::Received<P>) -> Option<Received> {
    Some(match received {
        packet::Received::Packet(data) => Received::Data(data),
        packet::Received::Under(_)
        | packet::Received::Qualified(_)
        | packet::Received::Dropped(_)
        | packet::Received::Through(_)
        | packet::Received::Interrupt(_) => return None,
        packet::Received::Reset(why) => {
            Received::Reset(Reset { reason: ResetReason::Remote, detail: P::reset(why) })
        }
        packet::Received::Lost(why) => Received::Lost(P::lost(why)),
        packet::Received::Closed(why) => Received::Closed(closed(why)),
    })
}

pub(super) fn not_connected<P: Carries>(why: packet::NotConnected<P>) -> NotConnected {
    match why {
        packet::NotConnected::Failed(Cause::Local(Local::NoRoute)) => NotConnected::NoRoute,
        packet::NotConnected::Failed(Cause::Local(why @ Local::PortDown)) => {
            NotConnected::Failed(why.to_string())
        }
        packet::NotConnected::Failed(Cause::Protocol(why)) => P::not_connected(why),
        packet::NotConnected::Failed(Cause::Local(why)) => NotConnected::Packetd(why.to_string()),
        packet::NotConnected::Error(why) => NotConnected::Packetd(why.to_string()),
    }
}

pub(super) enum Dial {
    Ax25 { from: ax25::wire::Name, dial: ax25::wire::Dial },
    Netrom { name: station::Id, user: station::Id },
    Rose { user: station::Id, dial: rose::wire::Dial },
}

pub(super) fn path(via: &[station::Id]) -> Result<ax25::wire::Path, Malformed> {
    ax25::wire::Path::new(via.to_vec())
        .map_err(|via| Malformed::new("via", format!("{} digipeaters are too many", via.len())))
}

impl TryFrom<Endpoint> for Dial {
    type Error = Malformed;

    fn try_from(endpoint: Endpoint) -> Result<Self, Malformed> {
        let Endpoint { called, src } = endpoint;
        Ok(match called {
            Called::Ax25 { port, dst, via } => Self::Ax25 {
                from: ax25::wire::Name::calls_only(src, Vec::new()),
                dial: ax25::wire::Dial {
                    destination: dst,
                    ssid: None,
                    via: path(&via)?,
                    port,
                    mode: None,
                    options: Settings::default(),
                    behalf: None,
                },
            },
            Called::Netrom { dst } => Self::Netrom { name: dst, user: src },
            Called::Rose { dst, called } => {
                let (via, options) = (rose::wire::Digipeaters::DIRECT, Settings::default());
                let user_data = rose::wire::UserData::default();
                Self::Rose {
                    user: src,
                    dial: rose::wire::Dial { destination: dst, called, via, options, user_data },
                }
            }
        })
    }
}

#[cfg(test)]
#[path = "calls_tests.rs"]
mod tests;
