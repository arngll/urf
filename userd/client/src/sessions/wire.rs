// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use user_api::v1;

use super::{Error, Number, Opening, Placed, Session, Terminal};
use urf::station;
use urf::transport::{Address, Protocol};
use urf::types::port;

fn protocol(protocol: Protocol) -> v1::Protocol {
    match protocol {
        Protocol::Ax25 => v1::Protocol::Ax25,
        Protocol::Netrom => v1::Protocol::Netrom,
        Protocol::Rose => v1::Protocol::Rose,
        Protocol::Telnet => v1::Protocol::Telnet,
        Protocol::Ssh => v1::Protocol::Ssh,
        Protocol::Sftp => v1::Protocol::Sftp,
        Protocol::Http => v1::Protocol::Http,
    }
}

fn read_protocol(protocol: v1::Protocol) -> Result<Protocol, Error> {
    match protocol {
        v1::Protocol::Unspecified => Err(Error::Malformed("protocol")),
        v1::Protocol::Ax25 => Ok(Protocol::Ax25),
        v1::Protocol::Netrom => Ok(Protocol::Netrom),
        v1::Protocol::Rose => Ok(Protocol::Rose),
        v1::Protocol::Telnet => Ok(Protocol::Telnet),
        v1::Protocol::Ssh => Ok(Protocol::Ssh),
        v1::Protocol::Sftp => Ok(Protocol::Sftp),
        v1::Protocol::Http => Ok(Protocol::Http),
    }
}

fn terminal(terminal: Terminal) -> v1::Terminal {
    match terminal {
        Terminal::Absent => v1::Terminal::Absent,
        Terminal::Holder => v1::Terminal::Holder,
        Terminal::Program => v1::Terminal::Program,
    }
}

fn read_terminal(terminal: v1::Terminal) -> Result<Terminal, Error> {
    match terminal {
        v1::Terminal::Unspecified => Err(Error::Malformed("terminal")),
        v1::Terminal::Absent => Ok(Terminal::Absent),
        v1::Terminal::Holder => Ok(Terminal::Holder),
        v1::Terminal::Program => Ok(Terminal::Program),
    }
}

fn text_of<T: ToString>(value: Option<&T>) -> String {
    value.map(ToString::to_string).unwrap_or_default()
}

fn read_port(text: &str) -> Result<Option<port::Name>, Error> {
    if text.is_empty() {
        return Ok(None);
    }
    port::Name::parse(text).map(Some).map_err(|_| Error::Malformed("port"))
}

fn read_remote(text: &str) -> Result<Option<Address>, Error> {
    if text.is_empty() {
        return Ok(None);
    }
    text.parse().map(Some).map_err(|_| Error::Malformed("remote address"))
}

fn read_caller(text: &str) -> Result<station::Id, Error> {
    station::Id::parse(text).map_err(|_| Error::Malformed("caller"))
}

fn since(since: Timestamp) -> prost_types::Timestamp {
    prost_types::Timestamp { seconds: since.as_second(), nanos: since.subsec_nanosecond() }
}

fn read_since(since: Option<prost_types::Timestamp>) -> Result<Timestamp, Error> {
    let malformed = Error::Malformed("session start");
    let Some(since) = since else { return Err(malformed) };
    Timestamp::new(since.seconds, since.nanos).map_err(|_| malformed)
}

impl From<&Placed> for v1::Placed {
    fn from(placed: &Placed) -> Self {
        Self {
            protocol: protocol(placed.protocol).into(),
            called: placed.called.to_string(),
            port: text_of(placed.port.as_ref()),
        }
    }
}

impl TryFrom<v1::Placed> for Placed {
    type Error = Error;

    fn try_from(placed: v1::Placed) -> Result<Self, Error> {
        Ok(Self {
            protocol: read_protocol(placed.protocol())?,
            called: placed.called.parse().map_err(|_| Error::Malformed("called address"))?,
            port: read_port(&placed.port)?,
        })
    }
}

impl From<&Session> for v1::Session {
    fn from(session: &Session) -> Self {
        Self {
            number: session.number.get(),
            caller: session.caller.to_string(),
            protocol: protocol(session.protocol).into(),
            service: session.service.clone(),
            pid: session.pid,
            since: Some(since(session.since)),
            remote: text_of(session.remote.as_ref()),
            port: text_of(session.port.as_ref()),
            doing: session.doing.clone().unwrap_or_default(),
            placed: session.placed.as_ref().map(v1::Placed::from),
        }
    }
}

impl TryFrom<v1::Session> for Session {
    type Error = Error;

    fn try_from(session: v1::Session) -> Result<Self, Error> {
        Ok(Self {
            number: Number::new(session.number).ok_or(Error::Malformed("session number"))?,
            caller: read_caller(&session.caller)?,
            protocol: read_protocol(session.protocol())?,
            pid: session.pid,
            since: read_since(session.since)?,
            remote: read_remote(&session.remote)?,
            port: read_port(&session.port)?,
            service: session.service,
            doing: (!session.doing.is_empty()).then_some(session.doing),
            placed: session.placed.map(Placed::try_from).transpose()?,
        })
    }
}

impl From<&Opening> for v1::OpenRequest {
    fn from(opening: &Opening) -> Self {
        Self {
            caller: opening.caller.to_string(),
            protocol: protocol(opening.protocol).into(),
            service: opening.service.clone(),
            since: Some(since(opening.since)),
            remote: text_of(opening.remote.as_ref()),
            port: text_of(opening.port.as_ref()),
            terminal: terminal(opening.terminal).into(),
            number: opening.number.map(Number::get),
            pid: opening.pid,
        }
    }
}

impl TryFrom<v1::OpenRequest> for Opening {
    type Error = Error;

    fn try_from(request: v1::OpenRequest) -> Result<Self, Error> {
        let number = request
            .number
            .map(|number| Number::new(number).ok_or(Error::Malformed("session number")))
            .transpose()?;
        Ok(Self {
            number,
            caller: read_caller(&request.caller)?,
            protocol: read_protocol(request.protocol())?,
            pid: request.pid,
            since: read_since(request.since)?,
            remote: read_remote(&request.remote)?,
            port: read_port(&request.port)?,
            terminal: read_terminal(request.terminal())?,
            service: request.service,
        })
    }
}
