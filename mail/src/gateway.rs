// SPDX-License-Identifier: ISC

use crate::caller::{Caller, NotProved};
use crate::message::{At, Destination};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gateway {
    pub bbs: Option<At>,
}

impl Gateway {
    pub fn carries(&self, dst: &Destination) -> bool {
        match dst {
            Destination::Email(_) => true,
            Destination::Station { at, .. } => at.is_some() && *at == self.bbs,
        }
    }

    pub fn admits(&self, caller: Caller, dst: &Destination) -> Result<(), NotProved> {
        if self.carries(dst) { caller.may_send_to_the_internet() } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests;
