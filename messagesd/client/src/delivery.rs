// SPDX-License-Identifier: ISC

use urf::types::message;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accepted {
    Stored(message::Id),
    Held(message::Id),
}

impl Accepted {
    pub fn id(self) -> message::Id {
        match self {
            Self::Stored(id) | Self::Held(id) => id,
        }
    }
}
