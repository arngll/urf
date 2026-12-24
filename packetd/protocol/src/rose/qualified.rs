// SPDX-License-Identifier: ISC

use bytes::{BufMut, Bytes, BytesMut};
use urf_protocol::ax25::Pid;

const PID_FOLLOWS: u8 = 0x7F;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Qualified {
    Carried(Carried),
    Other(Bytes),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carried {
    pub pid: Pid,
    pub data: Bytes,
}

impl Qualified {
    pub fn parse(data: Bytes) -> Self {
        match data[..] {
            [PID_FOLLOWS, pid, ..] => {
                Self::Carried(Carried { pid: Pid::from(pid), data: data.slice(2..) })
            }
            _ => Self::Other(data),
        }
    }
}

impl Carried {
    pub fn encode(&self) -> Bytes {
        let mut octets = BytesMut::with_capacity(2 + self.data.len());
        octets.put_u8(PID_FOLLOWS);
        octets.put_u8(self.pid.into());
        octets.put_slice(&self.data);
        octets.freeze()
    }
}

#[cfg(test)]
mod tests;
