// SPDX-License-Identifier: ISC

use urf::mail::forward::{self, Rejection};

pub(crate) async fn stored(
    forward: &forward::Handle,
    delivery: urf::mail::Delivery,
) -> Result<(), forward::Error> {
    match forward.receive_message(delivery).await {
        Ok(_) | Err(forward::Error::Rejected(Rejection::DuplicateBid(_))) => Ok(()),
        Err(e) => Err(e),
    }
}
