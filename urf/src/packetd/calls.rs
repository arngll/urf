// SPDX-License-Identifier: ISC

use std::fmt::Display;

use super::NotConnected;
use crate::packet::{self as packet, Calls, Closed};
use crate::session;
use crate::transport::{Address, CircuitId, Endpoint, Protocol};
use crate::types::circuit::{Close, Loss, LossReason, Reason, Received, Reset, ResetReason};
use crate::types::{port, station};
use crate::wire::calls::{Ax25, Cause, Netrom, Rose};
use crate::wire::{Local, Malformed, Settings, ax25, netrom, rose};

pub(super) trait Carries: Calls {
    fn info(established: &Self::Established, circuit: CircuitId) -> session::Info;
    fn paclen(setting: &Self::Setting) -> Option<u32>;
    fn not_connected(why: Self::NotConnected) -> NotConnected;
    fn ended(why: Self::Ended) -> Close;
    fn lost(why: Self::Lost) -> LossReason;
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

impl Carries for Ax25 {
    fn info(established: &ax25::Established, circuit: CircuitId) -> session::Info {
        let ends = Ends {
            remote: Address::Station(established.remote),
            local: Address::Station(established.local),
            user: None,
            port: Some(established.link.port.clone()),
        };
        info(Protocol::Ax25, circuit, ends)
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
            | ax25::Ended::Shutdown
            | ax25::Ended::ShutdownUnacknowledged => Close::normal(),
            ax25::Ended::TimedOut => timed_out(),
            ax25::Ended::Reset | ax25::Ended::FrameReject => link_failure(why),
            ax25::Ended::Unknown => daemon_failure(why),
        }
    }

    fn lost(why: ax25::Lost) -> LossReason {
        match why {
            ax25::Lost::Reassembly => LossReason::Reassembly,
            ax25::Lost::Decompression => LossReason::Decompression,
            ax25::Lost::BoundExceeded => LossReason::BoundExceeded,
            ax25::Lost::Interleaved => LossReason::Interleaved,
            ax25::Lost::Unknown => LossReason::Unknown,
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
    fn info(established: &netrom::Established, circuit: CircuitId) -> session::Info {
        let ends = Ends {
            remote: Address::Station(established.remote.node),
            local: Address::Station(established.local.node),
            user: Some(established.remote.user),
            port: None,
        };
        info(Protocol::Netrom, circuit, ends)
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

    fn lost(why: netrom::Lost) -> LossReason {
        match why {
            netrom::Lost::Reassembly => LossReason::Reassembly,
            netrom::Lost::Unknown => LossReason::Unknown,
        }
    }

    fn reset(why: Self::Reset) -> String {
        match why {}
    }
}

impl Carries for Rose {
    fn info(established: &rose::Established, circuit: CircuitId) -> session::Info {
        let ends = Ends {
            remote: Address::X121(established.remote.address),
            local: Address::X121(established.local.address),
            user: Some(established.remote.callsign),
            port: None,
        };
        info(Protocol::Rose, circuit, ends)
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

    fn lost(why: rose::Lost) -> LossReason {
        match why {
            rose::Lost::Reassembly => LossReason::Reassembly,
            rose::Lost::Unknown => LossReason::Unknown,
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

fn lost<P: Carries>(cause: Cause<P::Lost>, bytes: Option<u64>) -> Loss {
    let reason = match cause {
        Cause::Local(Local::Detached) => LossReason::Detached,
        Cause::Local(_) => LossReason::Unknown,
        Cause::Protocol(why) => P::lost(why),
    };
    Loss { reason, detail: bytes.map(|n| format!("{n} bytes")).unwrap_or_default() }
}

pub(super) fn received<P: Carries>(received: packet::Received<P>) -> Option<Received> {
    Some(match received {
        packet::Received::Packet(data) => Received::Data(data),
        packet::Received::Qualified(_) => return None,
        packet::Received::Reset(why) => {
            Received::Reset(Reset { reason: ResetReason::Remote, detail: P::reset(why) })
        }
        packet::Received::Lost { cause, bytes } => Received::Lost(lost::<P>(cause, bytes)),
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
                from: ax25::Name { station: src.into(), ports: Vec::new() },
                dial: ax25::Dial {
                    destination: dst,
                    ssid: None,
                    via: path(&via)?,
                    port,
                    mode: None,
                    options: Settings::default(),
                },
            },
            Endpoint::Netrom { dst, user } => Self::Netrom { name: dst, user },
            Endpoint::Rose { dst, user, called } => {
                let (via, options) = (rose::Path::DIRECT, Settings::default());
                Self::Rose { user, dial: rose::Dial { destination: dst, called, via, options } }
            }
        })
    }
}

#[cfg(test)]
#[path = "calls_tests.rs"]
mod tests;
