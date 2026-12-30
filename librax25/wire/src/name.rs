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
    Stream,
    Dgram,
    Raw,
    Packet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Name {
    pub family: Family,
    pub kind: Kind,
    pub cookie: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("the name is not rax25/<family>/<type>/<cookie>")]
    Form,
    #[error("the family is not ax25, netrom, rose or packet")]
    Family,
    #[error("the type is not seqpacket, stream, dgram, raw or packet")]
    Kind,
    #[error("the cookie is not lowercase hexadecimal without leading zeros")]
    Cookie,
}

const PREFIX: &str = "rax25";

impl Name {
    pub fn read(path: &[u8]) -> Result<Self, NameError> {
        let path = str::from_utf8(path).map_err(|_| NameError::Form)?;
        let mut words = path.split('/');
        let (Some(PREFIX), Some(family), Some(kind), Some(cookie), None) =
            (words.next(), words.next(), words.next(), words.next(), words.next())
        else {
            return Err(NameError::Form);
        };
        Ok(Self {
            family: family.parse().map_err(|_| NameError::Family)?,
            kind: kind.parse().map_err(|_| NameError::Kind)?,
            cookie: read_cookie(cookie)?,
        })
    }
}

fn read_cookie(cookie: &str) -> Result<u64, NameError> {
    let digits = cookie.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let leading_zero = cookie.len() > 1 && cookie.starts_with('0');
    if !digits || leading_zero {
        return Err(NameError::Cookie);
    }
    u64::from_str_radix(cookie, 16).map_err(|_| NameError::Cookie)
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{PREFIX}/{}/{}/{:x}", self.family, self.kind, self.cookie)
    }
}
