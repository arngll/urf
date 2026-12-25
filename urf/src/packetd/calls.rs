// SPDX-License-Identifier: ISC

use std::fmt::Display;

use super::NotConnected;
use crate::packet::{self as packet, Calls, Closed};
use crate::session;
use crate::transport::{Address, CircuitId, Endpoint, Protocol};
use crate::types::circuit::{Close, Loss, Reason, Received, Reset, ResetReason};
use crate::types::{port, station};
use crate::wire::calls::{Ax25, Cause, Netrom, Rose};
use crate::wire::link::Link;
use crate::wire::{Local, Malformed, Settings, ax25, netrom, rose};

pub(super) trait Carries: Calls {
    fn calling(caller: &Self::Caller, circuit: CircuitId) -> session::Info;
    fn info(established: &Self::Established, circuit: CircuitId) -> session::Info;
    fn paclen(setting: &Self::Setting) -> Option<u32>;
    fn not_connected(why: Self::NotConnected) -> NotConnected;
    fn ended(why: Self::Ended) -> Close;
    fn lost(why: Self::Lost) -> Loss;
    fn reset(why: Self::Reset) -> String;
}

struct Ends {
    remote: Address,
    local: Address,
    user: Option<station::Id>,
    port: Option<port::Name>,
}

fn info(protocol: Protocol, circuit: CircuitId, ends: Ends) -> session::Info {
    let Ends { remote, local, user, port } = ends;
    session::Info {
        remote,
        local,
        user,
        authenticated: false,
        local_echo: false,
        protocol,
        port,
        circuit,
        service: None,
    }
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

fn cleared(why: &rose::Cleared) -> Reason {
    Reason::Cleared {
        cause: u32::from(why.cause.cause),
        diagnostic: u32::from(why.cause.diagnostic),
        local: why.local,
    }
}

fn local(why: Local) -> Close {
    match why {
        Local::Aborted | Local::Idle => Close::normal(),
        Local::PortDown => link_failure(why),
        Local::Stopping => Close { reason: Reason::DaemonShutdown, detail: why.to_string() },
        _ => daemon_failure(why),
    }
}

fn over_ax25(
    remote: station::Id,
    local: station::Id,
    link: &Link,
    circuit: CircuitId,
) -> session::Info {
    let ends = Ends {
        remote: Address::Station(remote),
        local: Address::Station(local),
        user: None,
        port: Some(link.port.clone()),
    };
    info(Protocol::Ax25, circuit, ends)
}

fn over_netrom(remote: &netrom::Address, local: station::Id, circuit: CircuitId) -> session::Info {
    let ends = Ends {
        remote: Address::Station(remote.node),
        local: Address::Station(local),
        user: Some(remote.user),
        port: None,
    };
    info(Protocol::Netrom, circuit, ends)
}

fn over_rose(remote: &rose::Party, local: &rose::Party, circuit: CircuitId) -> session::Info {
    let ends = Ends {
        remote: Address::X121(remote.address),
        local: local.ax25.map_or(Address::X121(local.address), Address::Station),
        user: remote.ax25,
        port: None,
    };
    info(Protocol::Rose, circuit, ends)
}

impl Carries for Ax25 {
    fn calling(caller: &ax25::Caller, circuit: CircuitId) -> session::Info {
        over_ax25(caller.remote, caller.local, &caller.link, circuit)
    }

    fn info(established: &ax25::Established, circuit: CircuitId) -> session::Info {
        over_ax25(established.remote, established.local, &established.link, circuit)
    }

    fn paclen(setting: &ax25::Setting) -> Option<u32> {
        match setting {
            ax25::Setting::Paclen(paclen) => Some(paclen.get()),
            _ => None,
        }
    }

    fn not_connected(why: ax25::NotConnected) -> NotConnected {
        match why {
            ax25::NotConnected::Refused => NotConnected::Refused,
            ax25::NotConnected::TimedOut => NotConnected::TimedOut,
            ax25::NotConnected::FrameReject | ax25::NotConnected::Unknown => {
                NotConnected::Failed(why.to_string())
            }
        }
    }

    fn ended(why: ax25::Ended) -> Close {
        match why {
            ax25::Ended::Disconnected
            | ax25::Ended::DmAllAcknowledged
            | ax25::Ended::Shutdown
            | ax25::Ended::ShutdownUnacknowledged => Close::normal(),
            ax25::Ended::TimedOut => timed_out(),
            ax25::Ended::Reset | ax25::Ended::FrameReject => link_failure(why),
            ax25::Ended::Unknown => daemon_failure(why),
        }
    }

    fn lost(why: ax25::Lost) -> Loss {
        match why {
            ax25::Lost::Reassembly => Loss::Reassembly,
            ax25::Lost::Decompression => Loss::Decompression,
            ax25::Lost::BoundExceeded => Loss::BoundExceeded,
            ax25::Lost::Interleaved => Loss::Interleaved,
            ax25::Lost::Unknown => Loss::Unknown,
        }
    }

    fn reset(why: ax25::Restarted) -> String {
        match why {
            ax25::Restarted::Remote => String::new(),
            ax25::Restarted::FrameReject | ax25::Restarted::Unknown => why.to_string(),
        }
    }
}

impl Carries for Netrom {
    fn calling(caller: &netrom::Caller, circuit: CircuitId) -> session::Info {
        over_netrom(&caller.remote, caller.local, circuit)
    }

    fn info(established: &netrom::Established, circuit: CircuitId) -> session::Info {
        over_netrom(&established.remote, established.local.node, circuit)
    }

    fn paclen(setting: &netrom::Setting) -> Option<u32> {
        match setting {
            netrom::Setting::Paclen(paclen) => Some(paclen.get()),
            _ => None,
        }
    }

    fn not_connected(why: netrom::NotConnected) -> NotConnected {
        match why {
            netrom::NotConnected::Refused => NotConnected::Refused,
            netrom::NotConnected::TimedOut => NotConnected::TimedOut,
            netrom::NotConnected::Unknown => NotConnected::Failed(why.to_string()),
        }
    }

    fn ended(why: netrom::Ended) -> Close {
        match why {
            netrom::Ended::Disconnected
            | netrom::Ended::Shutdown
            | netrom::Ended::ShutdownUnacknowledged => Close::normal(),
            netrom::Ended::TimedOut => timed_out(),
            netrom::Ended::Reset => link_failure(why),
            netrom::Ended::Unknown => daemon_failure(why),
        }
    }

    fn lost(why: netrom::Lost) -> Loss {
        match why {
            netrom::Lost::Reassembly => Loss::Reassembly,
            netrom::Lost::Unknown => Loss::Unknown,
        }
    }

    fn reset(why: Self::Reset) -> String {
        match why {}
    }
}

impl Carries for Rose {
    fn calling(caller: &rose::Caller, circuit: CircuitId) -> session::Info {
        over_rose(&caller.remote, &caller.local, circuit)
    }

    fn info(established: &rose::Established, circuit: CircuitId) -> session::Info {
        over_rose(&established.remote, &established.local, circuit)
    }

    fn paclen(setting: &rose::Setting) -> Option<u32> {
        match setting {
            rose::Setting::Paclen(paclen) => Some(paclen.get()),
            _ => None,
        }
    }

    fn not_connected(why: rose::Cleared) -> NotConnected {
        NotConnected::Failed(cleared(&why).to_string())
    }

    fn ended(why: rose::Cleared) -> Close {
        Close { reason: cleared(&why), detail: String::new() }
    }

    fn lost(why: rose::Lost) -> Loss {
        match why {
            rose::Lost::Reassembly => Loss::Reassembly,
            rose::Lost::Unknown => Loss::Unknown,
        }
    }

    fn reset(why: rose::Cause) -> String {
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
        packet::Received::Qualified(_)
        | packet::Received::Dropped(_)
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
        packet::NotConnected::Failed(Cause::Local(why)) => NotConnected::Failed(why.to_string()),
        packet::NotConnected::Failed(Cause::Protocol(why)) => P::not_connected(why),
        packet::NotConnected::Error(why) => NotConnected::Failed(why.to_string()),
    }
}

pub(super) enum Dial {
    Ax25 { from: ax25::Name, dial: ax25::Dial },
    Netrom { name: station::Id, user: station::Id },
    Rose { user: station::Id, dial: rose::Dial },
}

pub(super) fn path(via: &[station::Id]) -> Result<ax25::Path, Malformed> {
    ax25::Path::new(via.to_vec())
        .map_err(|via| Malformed::new("via", format!("{} digipeaters are too many", via.len())))
}

impl TryFrom<Endpoint> for Dial {
    type Error = Malformed;

    fn try_from(endpoint: Endpoint) -> Result<Self, Malformed> {
        Ok(match endpoint {
            Endpoint::Ax25 { port, dst, via, src } => Self::Ax25 {
                from: ax25::Name::new(src.into(), Vec::new()),
                dial: ax25::Dial {
                    destination: dst,
                    ssid: None,
                    via: path(&via)?,
                    port,
                    mode: None,
                    options: Settings::default(),
                    behalf: None,
                },
            },
            Endpoint::Netrom { dst, user } => Self::Netrom { name: dst, user },
            Endpoint::Rose { dst, user, called } => {
                let (via, options) = (rose::Digipeaters::DIRECT, Settings::default());
                let user_data = rose::UserData::default();
                Self::Rose {
                    user,
                    dial: rose::Dial { destination: dst, called, via, options, user_data },
                }
            }
        })
    }
}

#[cfg(test)]
#[path = "calls_tests.rs"]
mod tests;
