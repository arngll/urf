// SPDX-License-Identifier: ISC

use packet_api::v1;

use super::Malformed;
use crate::types::{netrom, port, rose, station};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connect {
    Ax25 {
        destination: station::Id,
        source: station::Id,
        via: Vec<station::Id>,
        port: Option<port::Name>,
    },
    Netrom {
        destination: station::Id,
        user: station::Id,
    },
    Rose {
        destination: rose::Address,
        called: Option<station::Id>,
        user: station::Id,
    },
}

impl From<&Connect> for v1::ConnectRequest {
    fn from(to: &Connect) -> Self {
        use v1::connect_request::Protocol;
        let protocol = match to {
            Connect::Ax25 { destination, source, via, port } => Protocol::Ax25(v1::ax25::Connect {
                destination: Some((*destination).into()),
                source: Some((*source).into()),
                via: via.iter().map(|&hop| hop.into()).collect(),
                port: port.as_ref().map(ToString::to_string),
                options: None,
            }),
            Connect::Netrom { destination, user } => Protocol::Netrom(v1::netrom::Connect {
                destination: Some((*destination).into()),
                user: Some((*user).into()),
                options: None,
            }),
            Connect::Rose { destination, called, user } => Protocol::Rose(v1::rose::Connect {
                destination: Some((*destination).into()),
                called: called.map(Into::into),
                user: Some((*user).into()),
                via: Vec::new(),
                options: None,
            }),
        };
        Self { r#type: v1::SocketType::Stream.into(), protocol: Some(protocol) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listen {
    Ax25 { address: Option<station::Id>, ports: Vec<port::Name> },
    Netrom { address: Option<station::Id>, advertise: Vec<(netrom::Alias, u8)> },
    Rose { address: Option<rose::Address>, callsign: Option<station::Id> },
}

impl From<&Listen> for v1::ListenRequest {
    fn from(on: &Listen) -> Self {
        use v1::listen_request::Protocol;
        let protocol = match on {
            Listen::Ax25 { address, ports } => Protocol::Ax25(v1::ax25::Listen {
                address: address.map(Into::into),
                ports: ports.iter().map(ToString::to_string).collect(),
                options: None,
            }),
            Listen::Netrom { address, advertise } => Protocol::Netrom(v1::netrom::Listen {
                address: address.map(Into::into),
                advertise: advertise
                    .iter()
                    .map(|(alias, quality)| v1::netrom::Advertisement {
                        alias: Some((*alias).into()),
                        quality: u32::from(*quality),
                    })
                    .collect(),
                options: None,
            }),
            Listen::Rose { address, callsign } => Protocol::Rose(v1::rose::Listen {
                address: address.map(Into::into),
                callsign: callsign.map(Into::into),
                options: None,
            }),
        };
        Self {
            r#type: v1::SocketType::Stream.into(),
            protocol: Some(protocol),
            backlog: None,
            hold: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ends {
    Ax25 {
        remote: station::Id,
        local: station::Id,
        via: Vec<station::Id>,
        port: Option<port::Name>,
    },
    Netrom {
        node: station::Id,
        user: station::Id,
        local: station::Id,
    },
    Rose {
        remote: rose::Address,
        user: station::Id,
        local: rose::Address,
        called: station::Id,
    },
}

pub type Caller = Ends;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Established {
    pub number: u64,
    pub ends: Ends,
}

fn id(field: Option<&v1::ax25::Address>) -> Result<station::Id, Malformed> {
    station::Id::try_from(field.ok_or_else(|| Malformed::absent("address"))?)
}

fn ids(via: &[v1::ax25::Address]) -> Result<Vec<station::Id>, Malformed> {
    via.iter().map(station::Id::try_from).collect()
}

fn port_of(name: &str) -> Result<Option<port::Name>, Malformed> {
    if name.is_empty() {
        return Ok(None);
    }
    port::Name::parse(name).map(Some).map_err(|why| Malformed::of("port", why))
}

fn x121(station: Option<&v1::rose::Station>) -> Result<(rose::Address, station::Id), Malformed> {
    let station = station.ok_or_else(|| Malformed::absent("station"))?;
    let address = rose::Address::try_from(
        station.address.as_ref().ok_or_else(|| Malformed::absent("address"))?,
    )?;
    Ok((address, id(station.callsign.as_ref())?))
}

fn netrom_remote(
    address: Option<&v1::netrom::Address>,
) -> Result<(station::Id, station::Id), Malformed> {
    let address = address.ok_or_else(|| Malformed::absent("remote"))?;
    Ok((id(address.node.as_ref())?, id(address.user.as_ref())?))
}

impl TryFrom<&v1::ax25::Established> for Ends {
    type Error = Malformed;

    fn try_from(e: &v1::ax25::Established) -> Result<Self, Malformed> {
        Ok(Self::Ax25 {
            remote: id(e.remote.as_ref())?,
            local: id(e.local.as_ref())?,
            via: ids(&e.via)?,
            port: port_of(&e.port)?,
        })
    }
}

impl TryFrom<&v1::Established> for Established {
    type Error = Malformed;

    fn try_from(e: &v1::Established) -> Result<Self, Malformed> {
        use v1::established::Protocol;
        let ends = match e.protocol.as_ref().ok_or_else(|| Malformed::absent("protocol"))? {
            Protocol::Ax25(ax25) => Ends::try_from(ax25)?,
            Protocol::Netrom(netrom) => {
                let (node, user) = netrom_remote(netrom.remote.as_ref())?;
                let local = netrom.local.as_ref().ok_or_else(|| Malformed::absent("local"))?;
                Ends::Netrom { node, user, local: id(local.node.as_ref())? }
            }
            Protocol::Rose(rose) => rose_ends(rose.remote.as_ref(), rose.local.as_ref())?,
        };
        Ok(Self { number: e.number, ends })
    }
}

fn ax25_caller(ax25: &v1::ax25::Caller) -> Result<Ends, Malformed> {
    Ok(Ends::Ax25 {
        remote: id(ax25.remote.as_ref())?,
        local: id(ax25.local.as_ref())?,
        via: ids(&ax25.via)?,
        port: port_of(&ax25.port)?,
    })
}

fn rose_ends(
    remote: Option<&v1::rose::Station>,
    local: Option<&v1::rose::Station>,
) -> Result<Ends, Malformed> {
    let (remote, user) = x121(remote)?;
    let (local, called) = x121(local)?;
    Ok(Ends::Rose { remote, user, local, called })
}

impl TryFrom<&v1::Caller> for Ends {
    type Error = Malformed;

    fn try_from(caller: &v1::Caller) -> Result<Self, Malformed> {
        use v1::caller::Protocol;
        match caller.protocol.as_ref().ok_or_else(|| Malformed::absent("protocol"))? {
            Protocol::Ax25(ax25) => ax25_caller(ax25),
            Protocol::Netrom(netrom) => {
                let (node, user) = netrom_remote(netrom.remote.as_ref())?;
                Ok(Self::Netrom { node, user, local: id(netrom.local.as_ref())? })
            }
            Protocol::Rose(rose) => rose_ends(rose.remote.as_ref(), rose.local.as_ref()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
pub enum Local {
    #[strum(serialize = "no route")]
    NoRoute,
    #[strum(serialize = "no such port")]
    NoSuchPort,
    #[strum(serialize = "no room")]
    NoRoom,
    #[strum(serialize = "already linked")]
    AlreadyLinked,
    #[strum(serialize = "aborted")]
    Aborted,
    #[strum(serialize = "idle")]
    Idle,
    #[strum(serialize = "owner gone")]
    OwnerGone,
    #[strum(serialize = "port down")]
    PortDown,
    #[strum(serialize = "packetd stopping")]
    Stopping,
    #[strum(serialize = "hold expired")]
    HoldExpired,
    #[strum(serialize = "refused here")]
    RefusedByUs,
    #[strum(serialize = "listener closed")]
    ListenerClosed,
    #[strum(serialize = "detached")]
    Detached,
    #[strum(serialize = "packetd restarted")]
    Restarted,
    #[strum(serialize = "not known")]
    Unknown,
}

const LOCALS: [(v1::local::Reason, Local); 14] = [
    (v1::local::Reason::NoRoute, Local::NoRoute),
    (v1::local::Reason::NoSuchPort, Local::NoSuchPort),
    (v1::local::Reason::NoRoom, Local::NoRoom),
    (v1::local::Reason::AlreadyLinked, Local::AlreadyLinked),
    (v1::local::Reason::Aborted, Local::Aborted),
    (v1::local::Reason::Idle, Local::Idle),
    (v1::local::Reason::OwnerGone, Local::OwnerGone),
    (v1::local::Reason::PortDown, Local::PortDown),
    (v1::local::Reason::Stopping, Local::Stopping),
    (v1::local::Reason::HoldExpired, Local::HoldExpired),
    (v1::local::Reason::RefusedByUs, Local::RefusedByUs),
    (v1::local::Reason::ListenerClosed, Local::ListenerClosed),
    (v1::local::Reason::Detached, Local::Detached),
    (v1::local::Reason::Restarted, Local::Restarted),
];

impl From<i32> for Local {
    fn from(reason: i32) -> Self {
        LOCALS
            .iter()
            .find(|(wire, _)| *wire as i32 == reason)
            .map_or(Self::Unknown, |(_, local)| *local)
    }
}

pub mod failed {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
    pub enum Ax25 {
        #[strum(serialize = "busy")]
        Refused,
        #[strum(serialize = "timed out")]
        TimedOut,
        #[strum(serialize = "frame rejected")]
        FrameReject,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
    pub enum Netrom {
        #[strum(serialize = "busy")]
        Refused,
        #[strum(serialize = "timed out")]
        TimedOut,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectFailed {
    Local(Local),
    Ax25(failed::Ax25),
    Netrom(failed::Netrom),
    Cleared { cause: u32, diagnostic: u32 },
}

impl std::fmt::Display for ConnectFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local(local) => write!(f, "{local}"),
            Self::Ax25(ax25) => write!(f, "{ax25}"),
            Self::Netrom(netrom) => write!(f, "{netrom}"),
            Self::Cleared { cause, diagnostic } => {
                write!(f, "cleared, cause {cause} diagnostic {diagnostic}")
            }
        }
    }
}

fn ax25_failed(reason: i32) -> Result<failed::Ax25, Malformed> {
    use v1::ax25::connect_failed::Reason;
    match Reason::try_from(reason) {
        Ok(Reason::Refused) => Ok(failed::Ax25::Refused),
        Ok(Reason::TimedOut) => Ok(failed::Ax25::TimedOut),
        Ok(Reason::FrameReject) => Ok(failed::Ax25::FrameReject),
        Ok(Reason::Unspecified) | Err(_) => {
            Err(Malformed::of("reason", format!("{reason} is not an AX.25 connect failure")))
        }
    }
}

fn netrom_failed(reason: i32) -> Result<failed::Netrom, Malformed> {
    use v1::netrom::connect_failed::Reason;
    match Reason::try_from(reason) {
        Ok(Reason::Refused) => Ok(failed::Netrom::Refused),
        Ok(Reason::TimedOut) => Ok(failed::Netrom::TimedOut),
        Ok(Reason::Unspecified) | Err(_) => {
            Err(Malformed::of("reason", format!("{reason} is not a NET/ROM connect failure")))
        }
    }
}

impl TryFrom<&v1::ConnectFailed> for ConnectFailed {
    type Error = Malformed;

    fn try_from(failed: &v1::ConnectFailed) -> Result<Self, Malformed> {
        use v1::connect_failed::Cause;
        match failed.cause.as_ref().ok_or_else(|| Malformed::absent("cause"))? {
            Cause::Local(local) => Ok(Self::Local(Local::from(local.reason))),
            Cause::Ax25(ax25) => ax25_failed(ax25.reason).map(Self::Ax25),
            Cause::Netrom(netrom) => netrom_failed(netrom.reason).map(Self::Netrom),
            Cause::Rose(rose) => {
                Ok(Self::Cleared { cause: rose.cause, diagnostic: rose.diagnostic })
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotEstablished {
    #[error("{0}")]
    Failed(ConnectFailed),
    #[error("closed before it was established: {0}")]
    Closed(Closed),
    #[error("packetd's answer does not parse: {0}")]
    Malformed(Malformed),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    Local(Local),
    Disconnected,
    Reset,
    TimedOut,
    FrameReject,
    Shutdown,
    Cleared { cause: u32, diagnostic: u32, local: bool },
    Unknown,
}

impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local(local) => write!(f, "{local}"),
            Self::Disconnected => f.write_str("disconnected"),
            Self::Reset => f.write_str("reset"),
            Self::TimedOut => f.write_str("timed out"),
            Self::FrameReject => f.write_str("frame rejected"),
            Self::Shutdown => f.write_str("shut down"),
            Self::Cleared { cause, diagnostic, .. } => {
                write!(f, "cleared, cause {cause} diagnostic {diagnostic}")
            }
            Self::Unknown => f.write_str("closed"),
        }
    }
}

fn ax25_closed(reason: i32) -> Closed {
    use v1::ax25::closed::Reason;
    match Reason::try_from(reason) {
        Ok(Reason::Disconnected) => Closed::Disconnected,
        Ok(Reason::Reset) => Closed::Reset,
        Ok(Reason::TimedOut) => Closed::TimedOut,
        Ok(Reason::FrameReject) => Closed::FrameReject,
        Ok(Reason::Shutdown | Reason::ShutdownUnacknowledged) => Closed::Shutdown,
        _ => Closed::Unknown,
    }
}

fn netrom_closed(reason: i32) -> Closed {
    use v1::netrom::closed::Reason;
    match Reason::try_from(reason) {
        Ok(Reason::Disconnected) => Closed::Disconnected,
        Ok(Reason::TimedOut) => Closed::TimedOut,
        Ok(Reason::Reset) => Closed::Reset,
        Ok(Reason::Shutdown | Reason::ShutdownUnacknowledged) => Closed::Shutdown,
        _ => Closed::Unknown,
    }
}

impl From<&v1::Closed> for Closed {
    fn from(closed: &v1::Closed) -> Self {
        use v1::closed::Cause;
        match &closed.cause {
            Some(Cause::Local(local)) => Self::Local(Local::from(local.reason)),
            Some(Cause::Ax25(ax25)) => ax25_closed(ax25.reason),
            Some(Cause::Netrom(netrom)) => netrom_closed(netrom.reason),
            Some(Cause::Rose(rose)) => {
                Self::Cleared { cause: rose.cause, diagnostic: rose.diagnostic, local: rose.local }
            }
            None => Self::Unknown,
        }
    }
}
