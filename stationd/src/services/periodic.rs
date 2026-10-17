// SPDX-License-Identifier: ISC

use std::time::Duration;

use tokio::time::{Instant, Interval};
use tokio_util::sync::CancellationToken;

pub(crate) struct Ticks {
    interval: Interval,
    cancel: CancellationToken,
}

impl Ticks {
    pub(crate) fn every(period: Duration, cancel: CancellationToken) -> Self {
        Self { interval: tokio::time::interval_at(Instant::now() + period, period), cancel }
    }

    pub(crate) async fn next(&mut self) -> bool {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => false,
            _ = self.interval.tick() => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn ticks_come_once_a_period_from_one_period_on_and_end_once_cancelled() {
        let cancel = CancellationToken::new();
        let mut ticks = Ticks::every(Duration::from_secs(60), cancel.clone());
        let started = tokio::time::Instant::now();
        assert!(ticks.next().await);
        assert_eq!(started.elapsed(), Duration::from_secs(60));
        assert!(ticks.next().await);
        assert_eq!(started.elapsed(), Duration::from_secs(120));
        cancel.cancel();
        assert!(!ticks.next().await);
        assert_eq!(started.elapsed(), Duration::from_secs(120));
    }
}
