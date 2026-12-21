// SPDX-License-Identifier: ISC

use rustix::io::Errno;

use crate::Error;
use crate::message::{Reader, Writer};

const DONE: u8 = 1;
const FAILED: u8 = 2;
const FILL: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Done { result: i64, data: Vec<u8> },
    Failed { errno: i32 },
    Fill,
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
        let mut reader = Reader::new(message)?;
        let reply = match reader.u8()? {
            DONE => Self::Done { result: reader.i64()?, data: reader.rest().to_vec() },
            FAILED => Self::Failed { errno: reader.i32()? },
            FILL => Self::Fill,
            kind => return Err(Error::Reply(kind)),
        };
        reader.end()?;
        Ok(reply)
    }

    pub fn write(&self) -> Vec<u8> {
        match self {
            Self::Done { result, data } => {
                let mut writer = Writer::new(DONE);
                writer.i64(*result);
                writer.rest(data);
                writer.finish()
            }
            Self::Failed { errno } => {
                let mut writer = Writer::new(FAILED);
                writer.i32(*errno);
                writer.finish()
            }
            Self::Fill => Writer::new(FILL).finish(),
        }
    }
}
