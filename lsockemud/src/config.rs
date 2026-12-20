// SPDX-License-Identifier: ISC

use std::fmt;
use std::path::PathBuf;

use rustix::process::Uid;
use urf::kdl::Error;
use urf::types::netrom::Alias;
use urf::types::{port, rose, station};

mod schema;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) daemon: urf::dial::Address,
    pub(crate) socket: PathBuf,
    pub(crate) interfaces: Vec<Interface>,
    pub(crate) users: Vec<User>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interface {
    pub(crate) name: Name,
    pub(crate) link: Link,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Link {
    Ax25 { port: port::Name, id: station::Id },
    Netrom { id: station::Id, alias: Option<Alias> },
    Rose { address: rose::Address },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Address {
    Ax25(station::Id),
    Netrom(station::Id),
    Rose(rose::Address),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct User {
    pub(crate) uid: Uid,
    pub(crate) callsign: station::Callsign,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Name(String);

impl Name {
    pub(crate) fn new(_name: &str) -> Option<Self> {
        None
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Config {
    pub(crate) fn parse(input: &str) -> Result<Self, Error> {
        schema::audited(input)?;
        Err(Error::Missing("daemon".into()))
    }
}

impl Link {
    pub(crate) fn address(&self) -> Address {
        match self {
            Self::Ax25 { id, .. } => Address::Ax25(*id),
            Self::Netrom { id, .. } => Address::Netrom(*id),
            Self::Rose { address } => Address::Rose(*address),
        }
    }
}

impl fmt::Display for Link {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Ok(())
    }
}

impl fmt::Display for User {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
