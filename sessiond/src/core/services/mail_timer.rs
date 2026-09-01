// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Periodic mail maintenance.
//!
//! Every 60 seconds, runs White Pages housekeeping.  The SQLite
//! stores write through, so there is no save step.

use std::time::Duration;

use tokio_util::sync::CancellationToken;
use crate::store::wp;

/// Run the mail maintenance timer task.
pub async fn run_mail_timer(mail_enabled: bool, wp: wp::Handle, cancel: CancellationToken) {
    if !mail_enabled {
        cancel.cancelled().await;
        return;
    }

    let mut tick = tokio::time::interval(Duration::from_secs(60));
    tick.tick().await;
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            _ = tick.tick() => run_mail_maintenance(&wp),
        }
    }
}

/// Run one round of mail maintenance.
fn run_mail_maintenance(wp: &wp::Handle) {
    use crate::store::wp::Store as _;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    if wp.enabled().unwrap_or_else(|e| {
        log::error!("WP store error: {e}");
        false
    }) {
        let _ = wp.housekeeping(now);
    }
}
