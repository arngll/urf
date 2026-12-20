// SPDX-License-Identifier: ISC

use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request<'a> {
    Socket { domain: i32, kind: i32, protocol: i32 },
    Bind { address: &'a [u8] },
    Connect { nonblocking: bool, address: &'a [u8] },
    Filled { count: u32 },
    Listen { backlog: i32 },
    GetSockName,
    GetPeerName,
    SetSockOpt { level: i32, name: i32, value: &'a [u8] },
    GetSockOpt { level: i32, name: i32, length: u32 },
    Ioctl { request: u64, argument: &'a [u8] },
    Shutdown { how: i32 },
    SendTo { flags: i32, address: &'a [u8], payload: &'a [u8] },
    Open { path: &'a [u8] },
}

impl<'a> Request<'a> {
    pub fn read(_message: &'a [u8]) -> Result<Self, Error> {
        Err(Error::Truncated)
    }

    pub fn write(&self) -> Vec<u8> {
        Vec::new()
    }
}
