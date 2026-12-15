// SPDX-License-Identifier: ISC

use std::collections::HashMap;

use urf::types::arngll::HamAddr;
use urf::types::station::Pattern;
use urf::wire::rose;

use super::Number;
use crate::port;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Name {
    Ax25 { port: port::Num, station: Pattern },
    Netrom(Pattern),
    Rose(rose::Station),
    Arngll { port: port::Num, address: HamAddr },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InUse;

#[derive(Default)]
pub(crate) struct Names(HashMap<Name, (Number, usize)>);

impl Names {
    pub(crate) fn hold(&mut self, client: Number, names: &[Name]) -> Result<(), InUse> {
        if names.iter().any(|name| self.0.get(name).is_some_and(|(owner, _)| *owner != client)) {
            return Err(InUse);
        }
        for name in names {
            self.0.entry(*name).or_insert((client, 0)).1 += 1;
        }
        Ok(())
    }

    pub(crate) fn release(&mut self, names: &[Name]) {
        for name in names {
            if let Some((_, endpoints)) = self.0.get_mut(name) {
                *endpoints -= 1;
                if *endpoints == 0 {
                    self.0.remove(name);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
