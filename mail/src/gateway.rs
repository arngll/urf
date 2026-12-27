// SPDX-License-Identifier: ISC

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
}

#[cfg(test)]
mod tests;
