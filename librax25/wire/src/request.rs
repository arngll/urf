// SPDX-License-Identifier: ISC

use crate::Error;
use crate::message::{Reader, Writer};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request<'a> {
    Socket { domain: i32, kind: i32, protocol: i32 },
    Open { path: &'a [u8] },
    Interface { request: u64, argument: &'a [u8] },
    Call(Call<'a>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumDiscriminants)]
#[strum_discriminants(name(Operation), vis(pub(crate)))]
#[repr(u8)]
pub enum Call<'a> {
    Bind { address: &'a [u8] } = BIND,
    Connect { nonblocking: bool, address: &'a [u8] } = CONNECT,
    Filled { count: u32 } = FILLED,
    Listen { backlog: i32 } = LISTEN,
    GetSockName = GET_SOCK_NAME,
    GetPeerName = GET_PEER_NAME,
    SetSockOpt { level: i32, name: i32, value: &'a [u8] } = SET_SOCK_OPT,
    GetSockOpt { level: i32, name: i32, length: u32 } = GET_SOCK_OPT,
    Ioctl { request: u64, argument: &'a [u8] } = IOCTL,
    Shutdown { how: i32 } = SHUTDOWN,
    SendTo { flags: i32, address: &'a [u8], payload: &'a [u8] } = SEND_TO,
}

impl<'a> Request<'a> {
    pub fn read(message: &'a [u8]) -> Result<Self, Error> {
        let mut reader = Reader::new(message)?;
        let request = match reader.u8()? {
            SOCKET => Self::read_socket(&mut reader)?,
            OPEN => Self::Open { path: reader.rest() },
            INTERFACE => Self::Interface { request: reader.u64()?, argument: reader.rest() },
            operation => Self::Call(Call::read(operation, &mut reader)?),
        };
        reader.end()?;
        Ok(request)
    }

    fn read_socket(reader: &mut Reader<'a>) -> Result<Self, Error> {
        Ok(Self::Socket { domain: reader.i32()?, kind: reader.i32()?, protocol: reader.i32()? })
    }

    pub fn write(&self) -> Vec<u8> {
        match *self {
            Self::Socket { domain, kind, protocol } => {
                let mut writer = Writer::new(SOCKET);
                writer.i32(domain);
                writer.i32(kind);
                writer.i32(protocol);
                writer.finish()
            }
            Self::Open { path } => {
                let mut writer = Writer::new(OPEN);
                writer.rest(path);
                writer.finish()
            }
            Self::Interface { request, argument } => {
                let mut writer = Writer::new(INTERFACE);
                writer.u64(request);
                writer.rest(argument);
                writer.finish()
            }
            Self::Call(call) => call.write(),
        }
    }
}

impl<'a> Call<'a> {
    fn read(operation: u8, reader: &mut Reader<'a>) -> Result<Self, Error> {
        match operation {
            FILLED => reader.u32().map(|count| Self::Filled { count }),
            LISTEN => reader.i32().map(|backlog| Self::Listen { backlog }),
            GET_SOCK_NAME => Ok(Self::GetSockName),
            GET_PEER_NAME => Ok(Self::GetPeerName),
            GET_SOCK_OPT => Self::read_get_sock_opt(reader),
            SHUTDOWN => reader.i32().map(|how| Self::Shutdown { how }),
            _ => Self::read_carrying(operation, reader),
        }
    }

    fn read_carrying(operation: u8, reader: &mut Reader<'a>) -> Result<Self, Error> {
        match operation {
            BIND => Ok(Self::Bind { address: reader.rest() }),
            CONNECT => Self::read_connect(reader),
            SET_SOCK_OPT => Self::read_set_sock_opt(reader),
            IOCTL => Self::read_ioctl(reader),
            SEND_TO => Self::read_send_to(reader),
            _ => Err(Error::Operation(operation)),
        }
    }

    fn read_connect(reader: &mut Reader<'a>) -> Result<Self, Error> {
        Ok(Self::Connect { nonblocking: reader.bool()?, address: reader.rest() })
    }

    fn read_set_sock_opt(reader: &mut Reader<'a>) -> Result<Self, Error> {
        Ok(Self::SetSockOpt { level: reader.i32()?, name: reader.i32()?, value: reader.rest() })
    }

    fn read_get_sock_opt(reader: &mut Reader<'a>) -> Result<Self, Error> {
        Ok(Self::GetSockOpt { level: reader.i32()?, name: reader.i32()?, length: reader.u32()? })
    }

    fn read_ioctl(reader: &mut Reader<'a>) -> Result<Self, Error> {
        Ok(Self::Ioctl { request: reader.u64()?, argument: reader.rest() })
    }

    fn read_send_to(reader: &mut Reader<'a>) -> Result<Self, Error> {
        Ok(Self::SendTo { flags: reader.i32()?, address: reader.bytes()?, payload: reader.rest() })
    }

    fn write(&self) -> Vec<u8> {
        let mut writer = Writer::new(Operation::from(*self) as u8);
        match *self {
            Self::Bind { address } => writer.rest(address),
            Self::Connect { nonblocking, address } => {
                writer.bool(nonblocking);
                writer.rest(address);
            }
            Self::Filled { count } => writer.u32(count),
            Self::Listen { backlog: value } | Self::Shutdown { how: value } => writer.i32(value),
            Self::GetSockName | Self::GetPeerName => {}
            Self::SetSockOpt { level, name, value } => {
                writer.i32(level);
                writer.i32(name);
                writer.rest(value);
            }
            Self::GetSockOpt { level, name, length } => {
                writer.i32(level);
                writer.i32(name);
                writer.u32(length);
            }
            Self::Ioctl { request, argument } => {
                writer.u64(request);
                writer.rest(argument);
            }
            Self::SendTo { flags, address, payload } => {
                writer.i32(flags);
                writer.bytes(address);
                writer.rest(payload);
            }
        }
        writer.finish()
    }
}
