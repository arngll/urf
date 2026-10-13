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
