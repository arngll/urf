// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_that_does_not_end_is_left_behind_at_the_limit() {
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let named = |name: &str| std::thread::Builder::new().name(name.to_owned());
        let stuck = named("stuck").spawn(move || blocked.recv().unwrap_or_default()).unwrap();
        let ends = named("ends").spawn(|| {}).unwrap();
        assert_eq!(join_within(vec![stuck, ends], Duration::from_millis(200)), ["stuck"]);
        drop(release);
    }

    #[test]
    fn a_thread_that_panicked_has_ended() {
        let panics = std::thread::spawn(|| panic!("a test of a thread that panics"));
        assert_eq!(join_within(vec![panics], Duration::from_secs(5)), Vec::<String>::new());
    }

    #[test]
    fn sending_ends_at_the_limit_after_the_first_request_to_stop() {
        let stop = Stop::default();
        let asked = Instant::now();
        assert!(!stop.is_asked());
        assert!(!stop.has_expired(asked + 2 * SENDING_LIMIT));
        stop.ask(asked);
        stop.ask(asked + SENDING_LIMIT);
        assert!(stop.is_asked());
        assert!(!stop.has_expired(asked + SENDING_LIMIT - Duration::from_millis(1)));
        assert!(stop.has_expired(asked + SENDING_LIMIT));
    }
}
