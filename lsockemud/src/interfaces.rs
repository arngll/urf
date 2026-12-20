// SPDX-License-Identifier: ISC

use std::fmt;

use crate::config::{self, Address, Link};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Index(u32);

impl Index {
    pub(crate) fn get(self) -> u32 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interface {
    pub(crate) index: Index,
    pub(crate) name: config::Name,
    pub(crate) link: Link,
}

impl Interface {
    pub(crate) fn address(&self) -> Address {
        self.link.address()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interfaces(Vec<Interface>);

impl Interfaces {
    pub(crate) fn new(_configured: Vec<config::Interface>) -> Self {
        Self(Vec::new())
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Interface> {
        self.0.iter()
    }
}

#[cfg_attr(not(test), expect(dead_code))]
impl Interfaces {
    pub(crate) fn by_name(&self, _name: &str) -> Option<&Interface> {
        None
    }

    pub(crate) fn by_index(&self, _index: u32) -> Option<&Interface> {
        None
    }

    pub(crate) fn by_address(&self, _address: Address) -> Option<&Interface> {
        None
    }
}

impl fmt::Display for Index {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Ok(())
    }
}

impl fmt::Display for Interface {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
