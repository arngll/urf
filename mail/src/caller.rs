// SPDX-License-Identifier: ISC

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

    pub fn may_send_to_the_internet(self) -> Result<(), NotProved> {
        if self.is_believed() { Ok(()) } else { Err(NotProved) }
    }
}

#[cfg(test)]
mod tests;
