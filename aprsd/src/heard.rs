// SPDX-License-Identifier: ISC

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use urf::packet_v1::{Endpoint, Monitor};
use urf::wire::calls::Ax25;
use urf::wire::monitor::Event;

use crate::handle::Handle;

pub(crate) fn spawn(
    monitor: Monitor,
    endpoint: Endpoint<Ax25>,
    handle: Handle,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        tokio::select! {
            () = cancel.cancelled() => {}
            () = hear(monitor, handle) => {}
            () = turn_away(endpoint) => {}
        }
    })
}

async fn hear(mut monitor: Monitor, handle: Handle) {
    while let Some(event) = monitor.next().await {
        match event {
            Event::Observed(observed) => {
                if handle.heard(observed).await.is_err() {
                    return;
                }
            }
            Event::Dropped(count) => tracing::warn!("{count} APRS frames missed"),
            Event::Heard(_) => {}
        }
    }
}

async fn turn_away(mut endpoint: Endpoint<Ax25>) {
    while endpoint.next().await.is_some() {}
}
