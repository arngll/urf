// SPDX-License-Identifier: ISC

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display, strum::EnumString)]
#[strum(serialize_all = "lowercase")]
pub enum Family {
    Ax25,
    Netrom,
    Rose,
    Packet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display, strum::EnumString)]
#[strum(serialize_all = "lowercase")]
pub enum Kind {
    Seqpacket,
    Dgram,
    Raw,
    Packet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Name {
    pub family: Family,
    pub kind: Kind,
    pub number: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("the name is not rax25/<family>/<type>/<number>")]
    Form,
    #[error("the family is not ax25, netrom, rose or packet")]
    Family,
    #[error("the type is not seqpacket, dgram, raw or packet")]
    Kind,
    #[error("the number is not lowercase hexadecimal without leading zeros")]
    Number,
}

impl Name {
    pub fn read(_path: &[u8]) -> Result<Self, NameError> {
        Err(NameError::Form)
    }
}

impl fmt::Display for Name {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Ok(())
    }
}
