// SPDX-License-Identifier: ISC

//! Periodic White Pages housekeeping.
//!
//! Runs every 60 seconds.

use std::time::Duration;

use tokio_util::sync::CancellationToken;
use urf::time::Clock;
use userd_client::wp;

/// Run the White Pages housekeeping timer task.
pub async fn run_timer(wp: wp::Handle, clock: Clock, cancel: CancellationToken) {
    let mut ticks = super::periodic::Ticks::every(Duration::from_secs(60), cancel);
    while ticks.next().await {
        run_housekeeping(&wp, clock.now()).await;
    }
}

/// Run one round of White Pages housekeeping.
async fn run_housekeeping(wp: &wp::Handle, now: jiff::Timestamp) {
    if let Err(e) = wp.housekeeping(now).await {
        log::error!("WP housekeeping: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::{SignedDuration, Timestamp};
    use urf::mail::{message, wp as types};
    use urf::station;
    use userd::store::wp::logic::PROMOTE_THRESHOLD;

    fn info(homebbs: &str) -> types::UpdateInfo {
        types::UpdateInfo {
            name: Some("Dan".into()),
            homebbs: message::At::new(homebbs),
            qth: Some("CT".into()),
            zip: Some("06111".into()),
        }
    }

    #[tokio::test]
    async fn housekeeping_promotes_by_the_time_it_is_given() {
        let store = userd::test_util::served().client.wp;
        let n7lem = station::Callsign::new("N7LEM").unwrap();
        let heard = Timestamp::from_second(2000).unwrap();
        store
            .update(&n7lem, types::Type::User, &info("W1AW"), Timestamp::from_second(1000).unwrap())
            .await
            .unwrap();
        store.update(&n7lem, types::Type::Inferred, &info("VK2DOT"), heard).await.unwrap();

        run_housekeeping(&store, heard + PROMOTE_THRESHOLD - SignedDuration::from_secs(1)).await;
        assert_eq!(store.lookup_homebbs(&n7lem).await.unwrap().as_deref(), Some("W1AW"));

        run_housekeeping(&store, heard + PROMOTE_THRESHOLD).await;
        assert_eq!(store.lookup_homebbs(&n7lem).await.unwrap().as_deref(), Some("VK2DOT"));
    }
}
