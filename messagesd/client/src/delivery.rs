// SPDX-License-Identifier: ISC

use urf_mail::caller::NotProved;
use urf_mail::message::{self, NotSendable};
use userd_client::profile::Source;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accepted {
    Stored(message::Id),
    Held(message::Id),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addressed {
    pub dst: message::Destination,
    pub home: Option<Source>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unsent {
    #[error("Internet mail is not configured on this BBS")]
    NoGateway,
    #[error(transparent)]
    NotSendable(#[from] NotSendable),
    #[error(transparent)]
    NotProved(#[from] NotProved),
    #[error("The station cannot find out now where the addressee reads mail")]
    Unanswered,
}

impl Accepted {
    pub fn id(self) -> message::Id {
        match self {
            Self::Stored(id) | Self::Held(id) => id,
        }
    }
}
