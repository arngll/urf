// SPDX-License-Identifier: ISC

use crate::message::{Reader, Writer};
use crate::{Error, Monotonic};

const SOCKET: u8 = 1;
const BIND: u8 = 2;
const CONNECT: u8 = 3;
const FILLED: u8 = 4;
const LISTEN: u8 = 5;
const GET_SOCK_NAME: u8 = 6;
const GET_PEER_NAME: u8 = 7;
const SET_SOCK_OPT: u8 = 8;
const GET_SOCK_OPT: u8 = 9;
const IOCTL: u8 = 10;
const SHUTDOWN: u8 = 11;
const SEND_TO: u8 = 12;
const OPEN: u8 = 13;
const INTERFACE: u8 = 14;
const EMPTY_READ: u8 = 15;
const INTERRUPTED: u8 = 16;
const GIVE_BACK: u8 = 17;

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

#[derive(Debug, Clone, PartialEq, Eq, strum::EnumDiscriminants)]
#[strum_discriminants(name(Operation), vis(pub(crate)))]
#[repr(u8)]
pub enum Call {
    Bind { address: Vec<u8> } = BIND,
    Connect { nonblocking: bool, address: Vec<u8> } = CONNECT,
    Filled { count: u32 } = FILLED,
    Listen { backlog: i32 } = LISTEN,
    GetSockName = GET_SOCK_NAME,
    GetPeerName = GET_PEER_NAME,
    SetSockOpt { level: i32, name: i32, value: Vec<u8> } = SET_SOCK_OPT,
    GetSockOpt { level: i32, name: i32, length: u32 } = GET_SOCK_OPT,
    Ioctl { request: u64, argument: Vec<u8> } = IOCTL,
    Shutdown { how: i32 } = SHUTDOWN,
    SendTo { flags: i32, address: Vec<u8>, payload: Vec<u8> } = SEND_TO,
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
        Writer::new(INTERRUPTED).finish()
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
                let mut writer = Writer::new(SOCKET);
                writer.i32(*domain);
                writer.i32(*kind);
                writer.i32(*protocol);
                writer.finish()
            }
            Self::Open { path } => {
                let mut writer = Writer::new(OPEN);
                writer.rest(path);
                writer.finish()
            }
            Self::Interface { request, argument } => {
                let mut writer = Writer::new(INTERFACE);
                writer.u64(*request);
                writer.rest(argument);
                writer.finish()
            }
            Self::EmptyRead { peeked, entered } => {
                let mut writer = Writer::new(EMPTY_READ);
                writer.bool(*peeked);
                writer.u64(entered.nanoseconds);
                writer.finish()
            }
            Self::GiveBack => Writer::new(GIVE_BACK).finish(),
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
        let mut writer = Writer::new(Operation::from(self) as u8);
        match self {
            Self::Bind { address } => writer.rest(address),
            Self::Connect { nonblocking, address } => {
                writer.bool(*nonblocking);
                writer.rest(address);
            }
            Self::Filled { count } => writer.u32(*count),
            Self::Listen { backlog: value } | Self::Shutdown { how: value } => writer.i32(*value),
            Self::GetSockName | Self::GetPeerName => {}
            Self::SetSockOpt { level, name, value } => {
                writer.i32(*level);
                writer.i32(*name);
                writer.rest(value);
            }
            Self::GetSockOpt { level, name, length } => {
                writer.i32(*level);
                writer.i32(*name);
                writer.u32(*length);
            }
            Self::Ioctl { request, argument } => {
                writer.u64(*request);
                writer.rest(argument);
            }
            Self::SendTo { flags, address, payload } => {
                writer.i32(*flags);
                writer.bytes(address);
                writer.rest(payload);
            }
        }
        writer.finish()
    }
}
