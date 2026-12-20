// SPDX-License-Identifier: ISC

use crate::Error;
use crate::message::{Reader, Writer};

const DONE: u8 = 1;
const FAILED: u8 = 2;
const FILL: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply<'a> {
    Done { result: i64, data: &'a [u8] },
    Failed { errno: i32 },
    Fill,
}

impl<'a> Reply<'a> {
    pub fn read(message: &'a [u8]) -> Result<Self, Error> {
        let mut reader = Reader::new(message)?;
        let reply = match reader.u8()? {
            DONE => Self::Done { result: reader.i64()?, data: reader.rest() },
            FAILED => Self::Failed { errno: reader.i32()? },
            FILL => Self::Fill,
            kind => return Err(Error::Reply(kind)),
        };
        reader.end()?;
        Ok(reply)
    }

    pub fn write(&self) -> Vec<u8> {
        match *self {
            Self::Done { result, data } => {
                let mut writer = Writer::new(DONE);
                writer.i64(result);
                writer.rest(data);
                writer.finish()
            }
            Self::Failed { errno } => {
                let mut writer = Writer::new(FAILED);
                writer.i32(errno);
                writer.finish()
            }
            Self::Fill => Writer::new(FILL).finish(),
        }
    }
}
