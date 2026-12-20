// SPDX-License-Identifier: ISC

use std::fmt;

use crate::config::{self, Address, Link};

const INDEX_BASE: u32 = 0x4158_0000;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interfaces(Vec<Interface>);

impl Interfaces {
    pub(crate) fn new(configured: Vec<config::Interface>) -> Self {
        let numbered = configured.into_iter().zip(INDEX_BASE..);
        Self(
            numbered
                .map(|(interface, index)| Interface {
                    index: Index(index),
                    name: interface.name,
                    link: interface.link,
                })
                .collect(),
        )
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Interface> {
        self.0.iter()
    }
}

#[cfg_attr(not(test), expect(dead_code))]
impl Interfaces {
    pub(crate) fn by_name(&self, name: &str) -> Option<&Interface> {
        self.0.iter().find(|interface| interface.name.as_str() == name)
    }

    pub(crate) fn by_index(&self, index: u32) -> Option<&Interface> {
        self.0.iter().find(|interface| interface.index.get() == index)
    }

    pub(crate) fn by_address(&self, address: Address) -> Option<&Interface> {
        self.0.iter().find(|interface| interface.link.address() == address)
    }
}

impl fmt::Display for Index {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#x}", self.0)
    }
}

impl fmt::Display for Interface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}: {}", self.name, self.index, self.link)
    }
}

#[cfg(test)]
mod tests;
