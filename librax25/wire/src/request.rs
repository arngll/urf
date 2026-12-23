// SPDX-License-Identifier: ISC

use crate::head::{
    BIND, CONNECT, EMPTY_READ, FILLED, GET_PEER_NAME, GET_SOCK_NAME, GET_SOCK_OPT, GIVE_BACK,
    INTERFACE, INTERRUPTED, IOCTL, LISTEN, OPEN, SEND_TO, SET_ERROR, SET_SOCK_OPT, SHUTDOWN,
    SOCKET,
};
use crate::message::Reader;
use crate::{Error, Head, Monotonic};

#[derive(Debug, Clone, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Request {
    Socket { domain: i32, kind: i32, protocol: i32 },
    Open { path: Vec<u8> },
    Interface { request: u64, argument: Vec<u8> },
    EmptyRead { peeked: bool, entered: Monotonic },
    GiveBack,
    Call(Call),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Bind { address: Vec<u8> },
    Connect { nonblocking: bool, address: Vec<u8> },
    Filled { count: u32 },
    Listen { backlog: i32 },
    GetSockName,
    GetPeerName,
    SetSockOpt { level: i32, name: i32, value: Vec<u8> },
    GetSockOpt { level: i32, name: i32, length: u32 },
    Ioctl { request: u64, argument: Vec<u8> },
    Shutdown { how: i32 },
    SetError { errno: i32 },
    SendTo { flags: i32, address: Vec<u8>, payload: Vec<u8> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interrupted;

impl Interrupted {
    pub fn read(message: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader::new(message)?;
        match reader.u8()? {
            INTERRUPTED => reader.end().map(|()| Self),
            operation => Err(Error::Operation(operation)),
        }
    }

    pub fn write(self) -> Vec<u8> {
        Head::interrupted().octets().to_vec()
    }
}

impl Request {
    pub fn read(message: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader::new(message)?;
        let operation = reader.u8()?;
        let request = Self::read_operation(operation, &mut reader)?;
        reader.end()?;
        Ok(request)
    }

    fn read_operation(operation: u8, reader: &mut Reader<'_>) -> Result<Self, Error> {
        match operation {
            SOCKET => Self::read_socket(reader),
            OPEN => Ok(Self::Open { path: reader.rest().to_vec() }),
            INTERFACE => {
                Ok(Self::Interface { request: reader.u64()?, argument: reader.rest().to_vec() })
            }
            EMPTY_READ => Self::read_empty_read(reader),
            GIVE_BACK => Ok(Self::GiveBack),
            operation => Call::read(operation, reader).map(Self::Call),
        }
    }

    fn read_empty_read(reader: &mut Reader<'_>) -> Result<Self, Error> {
        let peeked = reader.bool()?;
        let entered = Monotonic { nanoseconds: reader.u64()? };
        Ok(Self::EmptyRead { peeked, entered })
    }

    fn read_socket(reader: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self::Socket { domain: reader.i32()?, kind: reader.i32()?, protocol: reader.i32()? })
    }

    pub fn write(&self) -> Vec<u8> {
        match self {
            Self::Socket { domain, kind, protocol } => {
                Head::socket(*domain, *kind, *protocol).octets().to_vec()
            }
            Self::Open { path } => Head::open().followed_by(path),
            Self::Interface { request, argument } => {
                Head::interface(*request).followed_by(argument)
            }
            Self::EmptyRead { peeked, entered } => {
                Head::empty_read(*peeked, *entered).octets().to_vec()
            }
            Self::GiveBack => Head::give_back().octets().to_vec(),
            Self::Call(call) => call.write(),
        }
    }
}

impl Call {
    fn read(operation: u8, reader: &mut Reader<'_>) -> Result<Self, Error> {
        match operation {
            FILLED => reader.u32().map(|count| Self::Filled { count }),
            LISTEN => reader.i32().map(|backlog| Self::Listen { backlog }),
            GET_SOCK_NAME => Ok(Self::GetSockName),
            GET_PEER_NAME => Ok(Self::GetPeerName),
            GET_SOCK_OPT => Self::read_get_sock_opt(reader),
            SHUTDOWN => reader.i32().map(|how| Self::Shutdown { how }),
            SET_ERROR => reader.i32().map(|errno| Self::SetError { errno }),
            _ => Self::read_variable_length(operation, reader),
        }
    }

    fn read_variable_length(operation: u8, reader: &mut Reader<'_>) -> Result<Self, Error> {
        match operation {
            BIND => Ok(Self::Bind { address: reader.rest().to_vec() }),
            CONNECT => Self::read_connect(reader),
            SET_SOCK_OPT => Self::read_set_sock_opt(reader),
            IOCTL => Self::read_ioctl(reader),
            SEND_TO => Self::read_send_to(reader),
            _ => Err(Error::Operation(operation)),
        }
    }

    fn read_connect(reader: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self::Connect { nonblocking: reader.bool()?, address: reader.rest().to_vec() })
    }

    fn read_set_sock_opt(reader: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self::SetSockOpt {
            level: reader.i32()?,
            name: reader.i32()?,
            value: reader.rest().to_vec(),
        })
    }

    fn read_get_sock_opt(reader: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self::GetSockOpt { level: reader.i32()?, name: reader.i32()?, length: reader.u32()? })
    }

    fn read_ioctl(reader: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self::Ioctl { request: reader.u64()?, argument: reader.rest().to_vec() })
    }

    fn read_send_to(reader: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self::SendTo {
            flags: reader.i32()?,
            address: reader.bytes()?.to_vec(),
            payload: reader.rest().to_vec(),
        })
    }

    fn write(&self) -> Vec<u8> {
        match self {
            Self::Bind { address } => Head::bind().followed_by(address),
            Self::Connect { nonblocking, address } => {
                Head::connect(*nonblocking).followed_by(address)
            }
            Self::Filled { count } => Head::filled(*count).octets().to_vec(),
            Self::Listen { backlog } => Head::listen(*backlog).octets().to_vec(),
            Self::GetSockName => Head::get_sock_name().octets().to_vec(),
            Self::GetPeerName => Head::get_peer_name().octets().to_vec(),
            Self::SetSockOpt { level, name, value } => {
                Head::set_sock_opt(*level, *name).followed_by(value)
            }
            Self::GetSockOpt { level, name, length } => {
                Head::get_sock_opt(*level, *name, *length).octets().to_vec()
            }
            Self::Ioctl { request, argument } => Head::ioctl(*request).followed_by(argument),
            Self::Shutdown { how } => Head::shutdown(*how).octets().to_vec(),
            Self::SetError { errno } => Head::set_error(*errno).octets().to_vec(),
            Self::SendTo { flags, address, payload } => {
                let head = Head::send_to(*flags, address.len() as u32);
                [head.octets(), address, payload].concat()
            }
        }
    }
}
