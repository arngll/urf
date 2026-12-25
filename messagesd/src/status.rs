// SPDX-License-Identifier: ISC

use messagesd_client::forward::Rejection;
use messagesd_client::{Error, wire};
use tonic::Status;
use urf::calls;
use urf::store::StoreError;

use crate::{routing, store};

#[cfg(test)]
mod tests;

pub(crate) fn of_store(error: &store::Error) -> Status {
    match error {
        store::Error::Refused(refusal) => wire::refusal(refusal),
        store::Error::Store(e) => of_failure(e),
    }
}

pub(crate) fn of_answer(error: &Error) -> Status {
    match error {
        Error::Refused(refusal) => wire::refusal(refusal),
        Error::Call(calls::Error::Refused(status)) => Status::clone(status),
        Error::Call(calls::Error::NoReply(_)) | Error::Malformed(_) => {
            Status::internal(error.to_string())
        }
    }
}

fn of_failure(error: &StoreError) -> Status {
    Status::internal(error.to_string())
}

impl From<store::Error> for Error {
    fn from(error: store::Error) -> Self {
        match error {
            store::Error::Refused(refusal) => Self::Refused(refusal),
            store::Error::Store(e) => wire::error(of_failure(&e)),
        }
    }
}

impl From<routing::Error> for Error {
    fn from(error: routing::Error) -> Self {
        wire::error(match error {
            routing::Error::Store(e) => of_failure(&e),
            routing::Error::Userd(e) => Status::internal(e.to_string()),
        })
    }
}

impl From<store::Error> for Rejection {
    fn from(error: store::Error) -> Self {
        Error::from(error).into()
    }
}
