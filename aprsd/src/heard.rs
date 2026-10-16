// SPDX-License-Identifier: ISC

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::handle::Handle;

pub(crate) fn spawn(
    mut bind: urf::packet::Bind,
    handle: Handle,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        cancel
            .run_until_cancelled(async move {
                while let Some(received) = bind.recv().await {
                    if handle.heard(received).await.is_err() {
                        return;
                    }
                }
            })
            .await;
    })
}
