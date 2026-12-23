// SPDX-License-Identifier: ISC

use rustix::io::Errno;

use crate::message::Reader;
use crate::{Error, Head};

const DONE: u8 = 1;
const FAILED: u8 = 2;
const FILL: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Done { result: i64, data: Vec<u8> },
    Failed { errno: i32 },
    Fill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyHead {
    Done { result: i64 },
    Failed { errno: i32 },
    Fill,
}

impl ReplyHead {
    pub const LONGEST: usize = 2 + size_of::<i64>();

    pub fn read(message: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader::new(message)?;
        let head = match reader.u8()? {
            DONE => return Ok(Self::Done { result: reader.i64()? }),
            FAILED => Self::Failed { errno: reader.i32()? },
            FILL => Self::Fill,
            kind => return Err(Error::Reply(kind)),
        };
        reader.end()?;
        Ok(head)
    }
}

impl Reply {
    pub fn done(data: Vec<u8>) -> Self {
        Self::Done { result: 0, data }
    }

    pub fn failed(errno: Errno) -> Self {
        Self::Failed { errno: errno.raw_os_error() }
    }

    pub fn from_result(result: Result<Vec<u8>, Errno>) -> Self {
        match result {
            Ok(data) => Self::done(data),
            Err(errno) => Self::failed(errno),
        }
    }

    pub fn read(message: &[u8]) -> Result<Self, Error> {
        match ReplyHead::read(message)? {
            ReplyHead::Done { result } => {
                Ok(Self::Done { result, data: message[ReplyHead::LONGEST..].to_vec() })
            }
            ReplyHead::Failed { errno } => Ok(Self::Failed { errno }),
            ReplyHead::Fill => Ok(Self::Fill),
        }
    }

    pub fn write(&self) -> Vec<u8> {
        match self {
            Self::Done { result, data } => {
                Head::new(DONE).with(result.to_le_bytes()).followed_by(data)
            }
            Self::Failed { errno } => Head::new(FAILED).with(errno.to_le_bytes()).octets().to_vec(),
            Self::Fill => Head::new(FILL).octets().to_vec(),
        }
    }
}
