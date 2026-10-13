// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use std::time::Duration;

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
