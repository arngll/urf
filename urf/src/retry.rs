// SPDX-License-Identifier: ISC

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
}
