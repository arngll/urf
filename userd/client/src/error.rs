// SPDX-License-Identifier: ISC

use urf::calls;
use urf::packet::wire::Malformed;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("userd: {0}")]
    Call(calls::Error),

    #[error("userd: the reply is malformed: {0}")]
    Malformed(Malformed),
}

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("userd did not answer; the change may still be made. Check before trying again.")]
    Unanswered,

    #[error(transparent)]
    Failed(Error),
}

impl From<Error> for WriteError {
    fn from(error: Error) -> Self {
        match error {
            Error::Call(call) if call.outcome_is_unknown() => Self::Unanswered,
            failed => Self::Failed(failed),
        }
    }
}
