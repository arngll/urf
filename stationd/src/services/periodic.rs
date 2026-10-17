// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio_util::sync::CancellationToken;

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
