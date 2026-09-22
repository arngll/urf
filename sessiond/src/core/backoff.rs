// SPDX-License-Identifier: MIT

use std::time::Duration;

/// The wait before attaching again, doubling until it is long enough.
pub(crate) struct Backoff {
    /// The wait the next attempt takes.
    current: Duration,
    /// The wait a fresh attachment starts from.
    first: Duration,
    /// The longest wait, however many attempts have failed.
    longest: Duration,
}

impl Backoff {
    pub(crate) fn new(first: Duration, longest: Duration) -> Self {
        Self { current: first, first, longest }
    }

    /// The wait to take now, doubling it for next time.
    pub(crate) fn next(&mut self) -> Duration {
        let wait = self.current;
        self.current = self.current.saturating_mul(2).min(self.longest);
        wait
    }

    /// Start over, an attachment having succeeded.
    pub(crate) fn reset(&mut self) {
        self.current = self.first;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_doubles_until_it_reaches_its_longest() {
        let mut backoff = Backoff::new(Duration::from_millis(100), Duration::from_millis(400));
        assert_eq!(backoff.next(), Duration::from_millis(100));
        assert_eq!(backoff.next(), Duration::from_millis(200));
        assert_eq!(backoff.next(), Duration::from_millis(400));
        assert_eq!(backoff.next(), Duration::from_millis(400));
    }

    #[test]
    fn an_attachment_that_succeeded_starts_the_wait_over() {
        let mut backoff = Backoff::new(Duration::from_millis(100), Duration::from_millis(400));
        backoff.next();
        backoff.next();
        backoff.reset();
        assert_eq!(backoff.next(), Duration::from_millis(100));
    }
}
