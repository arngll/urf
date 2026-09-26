// SPDX-License-Identifier: MIT

//! Periodic mail maintenance.
//!
//! Every 60 seconds, runs White Pages housekeeping.  The SQLite
//! stores write through, so there is no save step.

use std::time::Duration;

use crate::store::wp;
use crate::types::time::Clock;
use tokio_util::sync::CancellationToken;

/// Run the mail maintenance timer task.
pub async fn run_mail_timer(wp: wp::Handle, clock: Clock, cancel: CancellationToken) {
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    tick.tick().await;
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            _ = tick.tick() => run_mail_maintenance(&wp, clock.now()),
        }
    }
}

/// Run one round of mail maintenance.
fn run_mail_maintenance(wp: &wp::Handle, now: jiff::Timestamp) {
    if wp.enabled()
        && let Err(e) = wp.housekeeping(now)
    {
        log::error!("WP housekeeping: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::wp::logic::PROMOTE_THRESHOLD;
    use crate::types::{message, station, wp as types};
    use jiff::{SignedDuration, Timestamp};
    use std::path::Path;

    fn info(homebbs: &str) -> types::UpdateInfo {
        types::UpdateInfo {
            name: Some("Dan".into()),
            homebbs: message::At::new(homebbs),
            qth: Some("CT".into()),
            zip: Some("06111".into()),
        }
    }

    #[ignore = "usrv-6so.199"]
    #[test]
    fn maintenance_promotes_by_the_time_it_is_given() {
        let store = wp::Handle::open(Path::new(":memory:"), false).unwrap();
        let n7lem = station::Callsign::new("N7LEM").unwrap();
        let heard = Timestamp::from_second(2000).unwrap();
        store
            .update(&n7lem, types::Type::User, &info("W1AW"), Timestamp::from_second(1000).unwrap())
            .unwrap();
        store.update(&n7lem, types::Type::Inferred, &info("VK2DOT"), heard).unwrap();

        run_mail_maintenance(&store, heard + PROMOTE_THRESHOLD - SignedDuration::from_secs(1));
        assert_eq!(store.lookup_homebbs(&n7lem).unwrap().as_deref(), Some("W1AW"));

        run_mail_maintenance(&store, heard + PROMOTE_THRESHOLD);
        assert_eq!(store.lookup_homebbs(&n7lem).unwrap().as_deref(), Some("VK2DOT"));
    }
}
