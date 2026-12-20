// SPDX-License-Identifier: ISC

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the message ends early")]
    Truncated,
    #[error("version {0} is not version {version}", version = crate::VERSION)]
    Version(u8),
    #[error("unknown operation {0}")]
    Operation(u8),
    #[error("unknown reply {0}")]
    Reply(u8),
    #[error("{0} is not a boolean")]
    Bool(u8),
    #[error("{0} octets follow the message")]
    Trailing(usize),
}
