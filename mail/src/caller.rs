// SPDX-License-Identifier: ISC

use crate::message::Destination;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    OverTheAir,
    Proved,
    Unproved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("You have not proved who you are, so you may not send mail to the Internet")]
pub struct NotProved;

impl Caller {
    pub fn is_believed(self) -> bool {
        match self {
            Self::OverTheAir | Self::Proved => true,
            Self::Unproved => false,
        }
    }

    pub fn may_send_to(self, dst: &Destination) -> Result<(), NotProved> {
        match dst {
            Destination::Email(_) if !self.is_believed() => Err(NotProved),
            Destination::Email(_) | Destination::Station { .. } => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
