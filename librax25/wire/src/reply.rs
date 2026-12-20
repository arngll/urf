// SPDX-License-Identifier: ISC

use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply<'a> {
    Done { result: i64, data: &'a [u8] },
    Failed { errno: i32 },
    Fill,
}

impl<'a> Reply<'a> {
    pub fn read(_message: &'a [u8]) -> Result<Self, Error> {
        Err(Error::Truncated)
    }

    pub fn write(&self) -> Vec<u8> {
        Vec::new()
    }
}
