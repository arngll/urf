// SPDX-License-Identifier: ISC

use urf::mail::message;
use urf::store::StoreError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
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

    #[error(transparent)]
    Store(#[from] StoreError),
}
