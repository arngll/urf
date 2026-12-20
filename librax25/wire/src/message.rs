// SPDX-License-Identifier: ISC

use crate::VERSION;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the message ends early")]
    Truncated,
    #[error("version {0} is not version {VERSION}")]
    Version(u8),
    #[error("unknown operation {0}")]
    Operation(u8),
    #[error("unknown reply {0}")]
    Reply(u8),
    #[error("{0} is not a boolean")]
    Bool(u8),
    #[error("{0} octets follow the message")]
    Trailing(usize),
}

pub(crate) struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(message: &'a [u8]) -> Result<Self, Error> {
        let mut reader = Self { rest: message };
        match reader.u8()? {
            VERSION => Ok(reader),
            version => Err(Error::Version(version)),
        }
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let (field, rest) = self.rest.split_first_chunk().ok_or(Error::Truncated)?;
        self.rest = rest;
        Ok(*field)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, Error> {
        self.array().map(u8::from_le_bytes)
    }

    pub(crate) fn bool(&mut self) -> Result<bool, Error> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            octet => Err(Error::Bool(octet)),
        }
    }

    pub(crate) fn i32(&mut self) -> Result<i32, Error> {
        self.array().map(i32::from_le_bytes)
    }

    pub(crate) fn u32(&mut self) -> Result<u32, Error> {
        self.array().map(u32::from_le_bytes)
    }

    pub(crate) fn i64(&mut self) -> Result<i64, Error> {
        self.array().map(i64::from_le_bytes)
    }

    pub(crate) fn u64(&mut self) -> Result<u64, Error> {
        self.array().map(u64::from_le_bytes)
    }

    pub(crate) fn bytes(&mut self) -> Result<&'a [u8], Error> {
        let length = usize::try_from(self.u32()?).map_err(|_| Error::Truncated)?;
        let (bytes, rest) = self.rest.split_at_checked(length).ok_or(Error::Truncated)?;
        self.rest = rest;
        Ok(bytes)
    }

    pub(crate) fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.rest)
    }

    pub(crate) fn end(self) -> Result<(), Error> {
        match self.rest.len() {
            0 => Ok(()),
            trailing => Err(Error::Trailing(trailing)),
        }
    }
}

pub(crate) struct Writer {
    message: Vec<u8>,
}

impl Writer {
    pub(crate) fn new(operation: u8) -> Self {
        Self { message: vec![VERSION, operation] }
    }

    pub(crate) fn bool(&mut self, value: bool) {
        self.message.push(u8::from(value));
    }

    pub(crate) fn i32(&mut self, value: i32) {
        self.message.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn u32(&mut self, value: u32) {
        self.message.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn i64(&mut self, value: i64) {
        self.message.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn u64(&mut self, value: u64) {
        self.message.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn bytes(&mut self, bytes: &[u8]) {
        let length = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        self.u32(length);
        self.rest(bytes.get(..length as usize).unwrap_or(bytes));
    }

    pub(crate) fn rest(&mut self, bytes: &[u8]) {
        self.message.extend_from_slice(bytes);
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        self.message
    }
}
