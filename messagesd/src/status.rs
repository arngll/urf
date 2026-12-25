// SPDX-License-Identifier: ISC

use messagesd_client::wire;
use tonic::Status;
use urf::store::StoreError;

use crate::{forward, routing, store};

#[cfg(test)]
mod tests;

pub(crate) fn of_store(error: &store::Error) -> Status {
    match error {
        store::Error::Refused(refusal) => wire::refusal(refusal),
        store::Error::Store(e) => of_failure(e),
    }
}

pub(crate) fn of_forward(error: &forward::Error) -> Status {
    match error {
        forward::Error::Gone => Status::unavailable(error.to_string()),
        forward::Error::Store(e) => of_store(e),
        forward::Error::Routing(routing::Error::Store(e)) => of_failure(e),
        forward::Error::Routing(routing::Error::Userd(e)) => Status::internal(e.to_string()),
    }
}

fn of_failure(error: &StoreError) -> Status {
    Status::internal(error.to_string())
}
