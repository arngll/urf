// SPDX-License-Identifier: ISC

use urf::calls;
use urf::packet::wire::Malformed;
use urf_mail::message;

#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error("message {0} not found")]
    NotFound(message::Id),

    #[error("there is no message {0}")]
    NoneAt(message::Name),

    #[error("message {0} is not this user's")]
    NotYours(message::Id),

    #[error("message {0} is not in a state that the request applies to")]
    WrongState(message::Id),

    #[error("message {id} has no attachment {index}")]
    NoAttachment { id: message::Id, index: usize },

    #[error("next id {wanted} is not past the highest id in use, {max}")]
    NextIdTaken { wanted: message::Id, max: message::Id },

    /// A message with this BID is already known.
    #[error("duplicate BID: {0}")]
    DuplicateBid(message::Bid),

    #[error("a message of {size} bytes is larger than the {limit} a message may be")]
    TooLarge { size: usize, limit: usize },
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Refused(#[from] Refusal),

    #[error("messagesd: {0}")]
    Call(calls::Error),

    #[error("messagesd: a malformed reply: {0}")]
    Malformed(Malformed),
}
