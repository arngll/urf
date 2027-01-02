// SPDX-License-Identifier: ISC

pub mod chat;
pub mod conference;
pub mod convers;
#[cfg(feature = "test-util")]
pub mod test_util;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("chatd: {}", .0.message())]
    Status(#[from] tonic::Status),
    #[error("a malformed {0}")]
    Malformed(&'static str),
    #[error("chatd's events: {0}")]
    Events(#[from] zeromq::ZmqError),
}
