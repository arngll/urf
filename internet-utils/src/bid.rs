// SPDX-License-Identifier: ISC

use messagesd_client::forward::{self, Rejection};

pub async fn stored(
    forward: &forward::Handle,
    delivery: urf_mail::Delivery,
) -> Result<(), Rejection> {
    match forward.receive_message(delivery).await {
        Ok(_) | Err(Rejection::DuplicateBid(_)) => Ok(()),
        Err(e) => Err(e),
    }
}
