// SPDX-License-Identifier: ISC

use std::time::Duration;

use backoff::{ExponentialBackoff, ExponentialBackoffBuilder};

pub fn doubling(first: Duration, longest: Duration) -> ExponentialBackoff {
    ExponentialBackoffBuilder::new()
        .with_initial_interval(first)
        .with_max_interval(longest)
        .with_multiplier(2.0)
        .with_randomization_factor(0.0)
        .with_max_elapsed_time(None)
        .build()
}

#[cfg(test)]
mod tests {
    use backoff::backoff::Backoff as _;

    use super::*;

    #[test]
    fn the_wait_doubles_until_it_reaches_its_longest() {
        let mut backoff = doubling(Duration::from_millis(100), Duration::from_millis(400));
        assert_eq!(backoff.next_backoff(), Some(Duration::from_millis(100)));
        assert_eq!(backoff.next_backoff(), Some(Duration::from_millis(200)));
        assert_eq!(backoff.next_backoff(), Some(Duration::from_millis(400)));
        assert_eq!(backoff.next_backoff(), Some(Duration::from_millis(400)));
    }

    #[test]
    fn an_attachment_that_succeeded_starts_the_wait_over() {
        let mut backoff = doubling(Duration::from_millis(100), Duration::from_millis(400));
        backoff.next_backoff();
        backoff.next_backoff();
        backoff.reset();
        assert_eq!(backoff.next_backoff(), Some(Duration::from_millis(100)));
    }
}
