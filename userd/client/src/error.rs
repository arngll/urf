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
