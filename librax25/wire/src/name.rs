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

const PREFIX: &str = "rax25";

impl Name {
    pub fn read(path: &[u8]) -> Result<Self, NameError> {
        let path = str::from_utf8(path).map_err(|_| NameError::Form)?;
        let mut words = path.split('/');
        let (Some(PREFIX), Some(family), Some(kind), Some(number), None) =
            (words.next(), words.next(), words.next(), words.next(), words.next())
        else {
            return Err(NameError::Form);
        };
        Ok(Self {
            family: family.parse().map_err(|_| NameError::Family)?,
            kind: kind.parse().map_err(|_| NameError::Kind)?,
            number: read_number(number)?,
        })
    }
}

fn read_number(number: &str) -> Result<u64, NameError> {
    let digits = number.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let leading_zero = number.len() > 1 && number.starts_with('0');
    if !digits || leading_zero {
        return Err(NameError::Number);
    }
    u64::from_str_radix(number, 16).map_err(|_| NameError::Number)
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{PREFIX}/{}/{}/{:x}", self.family, self.kind, self.number)
    }
}
