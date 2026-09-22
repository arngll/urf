// SPDX-License-Identifier: MIT

//! Periodic mail maintenance.
//!
//! Every 60 seconds, runs White Pages housekeeping.  The SQLite
//! stores write through, so there is no save step.

use std::time::Duration;

use crate::store::wp;
use tokio_util::sync::CancellationToken;

/// Run the mail maintenance timer task.
pub async fn run_mail_timer(wp: wp::Handle, cancel: CancellationToken) {
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    tick.tick().await;
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            _ = tick.tick() => run_mail_maintenance(&wp),
        }
    }
}

/// Run one round of mail maintenance.
fn run_mail_maintenance(wp: &wp::Handle) {
    if wp.enabled()
        && let Err(e) = wp.housekeeping(jiff::Timestamp::now())
    {
        log::error!("WP housekeeping: {e}");
    }
}
