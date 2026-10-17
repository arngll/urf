// SPDX-License-Identifier: ISC

use std::fmt::Display;
use std::time::Duration;

use backon::{BackoffBuilder, ExponentialBackoff, ExponentialBuilder};

#[derive(Debug)]
pub struct Backoff {
    builder: ExponentialBuilder,
    waits: ExponentialBackoff,
    longest: Duration,
}

impl Backoff {
    pub fn doubling(first: Duration, longest: Duration) -> Self {
        Self::from_builder(Self::builder(first, longest), longest)
    }

    pub fn spread(first: Duration, longest: Duration) -> Self {
        Self::from_builder(Self::builder(first, longest).with_jitter(), longest)
    }

    pub fn wait(&mut self) -> Duration {
        let wait = self.waits.next().unwrap_or(self.longest);
        Duration::from_millis(u64::try_from(wait.as_millis()).unwrap_or(u64::MAX))
    }

    pub fn reset(&mut self) {
        self.waits = self.builder.build();
    }

    pub async fn until_ok<T, E: Display, F: Future<Output = Result<T, E>>>(
        &mut self,
        what: &str,
        mut attempt: impl FnMut() -> F,
    ) -> T {
        loop {
            match attempt().await {
                Ok(done) => return done,
                Err(why) => {
                    log::warn!("{what}: {why}");
                    tokio::time::sleep(self.wait()).await;
                }
            }
        }
    }

    const fn builder(first: Duration, longest: Duration) -> ExponentialBuilder {
        ExponentialBuilder::new()
            .with_min_delay(first)
            .with_max_delay(longest)
            .with_factor(2.0)
            .without_max_times()
    }

    fn from_builder(builder: ExponentialBuilder, longest: Duration) -> Self {
        Self { builder, waits: builder.build(), longest }
    }
}

pub struct Redial<'a> {
    backoff: Backoff,
    cancel: &'a tokio_util::sync::CancellationToken,
    what: &'a str,
    dialed: bool,
}

impl<'a> Redial<'a> {
    pub fn new(
        backoff: Backoff,
        cancel: &'a tokio_util::sync::CancellationToken,
        what: &'a str,
    ) -> Self {
        Self { backoff, cancel, what, dialed: false }
    }

    pub async fn connected<C, E: Display, D: Future<Output = Result<C, E>>>(
        &mut self,
        mut dial: impl FnMut() -> D,
    ) -> Option<C> {
        loop {
            if std::mem::replace(&mut self.dialed, true) {
                tokio::select! {
                    () = tokio::time::sleep(self.backoff.wait()) => {}
                    () = self.cancel.cancelled() => return None,
                }
            }
            if self.cancel.is_cancelled() {
                return None;
            }
            match dial().await {
                Ok(connected) => {
                    self.backoff.reset();
                    return Some(connected);
                }
                Err(why) => log::warn!("{}: {why}", self.what),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn the_wait_doubles_until_it_reaches_its_longest() {
        let mut backoff = Backoff::doubling(MS * 100, MS * 400);
        assert_eq!(
            [backoff.wait(), backoff.wait(), backoff.wait(), backoff.wait()],
            [MS * 100, MS * 200, MS * 400, MS * 400]
        );
    }

    #[test]
    fn an_attachment_that_succeeded_starts_the_wait_over() {
        let mut backoff = Backoff::doubling(MS * 100, MS * 400);
        backoff.wait();
        backoff.wait();
        backoff.reset();
        assert_eq!(backoff.wait(), MS * 100);
    }

    #[test]
    fn a_spread_wait_is_the_doubled_one_and_up_to_as_much_again() {
        for _ in 0..1024 {
            let mut backoff = Backoff::spread(MS * 100, MS * 400);
            for doubled in [MS * 100, MS * 200, MS * 400, MS * 400] {
                let wait = backoff.wait();
                assert!(doubled <= wait && wait < doubled * 2, "{wait:?} from {doubled:?}");
            }
            backoff.reset();
            assert!(backoff.wait() < MS * 200);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_attempt_is_made_until_it_succeeds_waiting_longer_each_time() {
        let start = tokio::time::Instant::now();
        let mut tries = Vec::new();
        let mut backoff = Backoff::doubling(MS * 100, MS * 400);
        let attached = backoff
            .until_ok("attaching", || {
                tries.push(start.elapsed());
                let n = tries.len();
                async move { if n < 4 { Err(format!("try {n}")) } else { Ok(n) } }
            })
            .await;
        assert_eq!(attached, 4);
        assert_eq!(tries, [Duration::ZERO, MS * 100, MS * 300, MS * 700]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_dial_that_succeeds_starts_the_wait_over() {
        let start = tokio::time::Instant::now();
        let cancel = tokio_util::sync::CancellationToken::new();
        let mut dials = Vec::new();
        let mut redial = Redial::new(Backoff::doubling(MS * 100, MS * 400), &cancel, "dialing");
        let mut served = Vec::new();
        while let Some(n) = redial
            .connected(|| {
                dials.push(start.elapsed());
                let n = dials.len();
                if n == 5 {
                    cancel.cancel();
                }
                async move { if n == 3 { Ok(n) } else { Err(format!("dial {n}")) } }
            })
            .await
        {
            served.push(n);
        }
        assert_eq!(served, [3]);
        assert_eq!(dials, [Duration::ZERO, MS * 100, MS * 300, MS * 400, MS * 600]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_redial_dials_no_more() {
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        let mut redial = Redial::new(Backoff::doubling(MS * 100, MS * 400), &cancel, "dialing");
        let dialed = redial
            .connected(|| -> std::future::Ready<Result<(), String>> {
                panic!("dialed after cancellation")
            })
            .await;
        assert_eq!(dialed, None);
    }
}
