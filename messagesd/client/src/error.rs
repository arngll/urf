// SPDX-License-Identifier: ISC

use bstr::ByteSlice;
use urf::calls;
use urf::packet::wire::Malformed;
use urf_mail::message;

use crate::traffic;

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

    #[error("only a traffic handler can do that")]
    NotAHandler,

    #[error("message {id} {why}")]
    Radiogram { id: message::Id, why: traffic::Refused },

    #[error("message {id} has no attachment {index}")]
    NoAttachment { id: message::Id, index: usize },

    #[error("next id {wanted} is not past the highest id in use, {max}")]
    NextIdTaken { wanted: message::Id, max: message::Id },

    /// A message with this BID is already known.
    #[error("duplicate BID: {}", .0.escape_bytes())]
    DuplicateBid(message::Bid),

    #[error("a message of {size} bytes is larger than the {limit} a message may be")]
    TooLarge { size: usize, limit: usize },

    #[error("area {0} is not this user's")]
    AreaNotYours(message::Area),

    #[error("{0} cannot be the name of an area that a user makes")]
    NotMakeable(message::Area),

    #[error("there is already an area {0}")]
    AreaExists(message::Area),

    #[error("there is no area {0}")]
    NoSuchArea(message::Area),

    #[error("area {0} is not empty")]
    AreaNotEmpty(message::Area),

    #[error("area {0} takes only the messages that belong in it")]
    NotFiledIn(message::Area),

    #[error("message {0} is in no other area of its user's")]
    LastPlace(message::Name),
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
