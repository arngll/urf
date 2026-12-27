// SPDX-License-Identifier: ISC

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use tokio::sync::mpsc;

pub(crate) const SENDING_LIMIT: Duration = Duration::from_secs(5);
pub(crate) const TRANSMITTERS_LIMIT: Duration = Duration::from_secs(15);
const LOG_LIMIT: Duration = Duration::from_secs(1);
pub(crate) const RECEIVERS_LIMIT: Duration = Duration::from_secs(5);

const JOIN_POLL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Default)]
pub(crate) struct Stop {
    send_until: Arc<OnceLock<Instant>>,
}

impl Stop {
    pub(crate) fn ask(&self, now: Instant) {
        self.send_until.get_or_init(|| now + SENDING_LIMIT);
    }

    pub(crate) fn is_asked(&self) -> bool {
        self.send_until.get().is_some()
    }

    pub(crate) fn has_expired(&self, now: Instant) -> bool {
        self.send_until.get().is_some_and(|&send_until| now >= send_until)
    }
}

pub(crate) fn spawn(
    name: String,
    failed: mpsc::UnboundedSender<anyhow::Error>,
    run: impl FnOnce() -> Result<()> + Send + 'static,
) -> std::io::Result<JoinHandle<()>> {
    let thread = name.clone();
    std::thread::Builder::new().name(name).spawn(move || {
        let ended = catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|panic| {
            Err(anyhow!("thread {thread} panicked: {}", panic_message(panic.as_ref())))
        });
        if let Err(failure) = ended {
            tracing::error!("{failure:#}");
            let _ = failed.send(failure);
        }
    })
}

fn panic_message(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message")
}

pub(crate) fn end_at_once(failure: anyhow::Error) -> ! {
    let (logged, is_logged) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new().spawn(move || {
        tracing::error!("{failure:#}; timberwolf ends at once");
        let _ = logged.send(());
    });
    let _ = is_logged.recv_timeout(LOG_LIMIT);
    std::process::abort()
}

pub(crate) fn outcome(
    asked: Result<()>,
    failures: &mut mpsc::UnboundedReceiver<anyhow::Error>,
) -> Result<()> {
    asked.and_then(|()| failures.try_recv().map_or(Ok(()), Err))
}

pub(crate) fn join_within(threads: Vec<JoinHandle<()>>, limit: Duration) -> Vec<String> {
    let deadline = Instant::now() + limit;
    let mut still_running = Vec::new();
    for handle in threads {
        let name = handle.thread().name().unwrap_or("unnamed").to_owned();
        while !handle.is_finished() && Instant::now() < deadline {
            std::thread::sleep(JOIN_POLL);
        }
        if !handle.is_finished() {
            tracing::error!(thread = %name, "processing thread did not stop within {limit:?}");
            still_running.push(name);
            continue;
        }
        if let Err(e) = handle.join() {
            tracing::error!(thread = %name, "processing thread panicked: {:?}", e);
        } else {
            tracing::debug!(thread = %name, "processing thread exited");
        }
    }
    still_running
}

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

    fn failure_of(run: impl FnOnce() -> Result<()> + Send + 'static) -> Option<String> {
        let (failed, mut failures) = mpsc::unbounded_channel();
        spawn("vhf-reader".to_owned(), failed, run).unwrap().join().unwrap();
        failures.blocking_recv().map(|failure| failure.to_string())
    }

    #[test]
    fn a_panic_ends_its_thread_with_a_failure_that_names_the_thread() {
        assert_eq!(
            failure_of(|| panic!("a test of a thread that panics")).as_deref(),
            Some("thread vhf-reader panicked: a test of a thread that panics")
        );
        let channel = 7;
        assert_eq!(
            failure_of(move || panic!("a test of channel {channel}")).as_deref(),
            Some("thread vhf-reader panicked: a test of channel 7")
        );
    }

    #[test]
    fn a_thread_that_returns_an_error_has_failed_with_it() {
        assert_eq!(
            failure_of(|| Err(anyhow!("the card is gone"))).as_deref(),
            Some("the card is gone")
        );
    }

    #[test]
    fn a_thread_that_returns_has_not_failed() {
        assert_eq!(failure_of(|| Ok(())), None);
    }

    #[test]
    fn a_thread_that_fails_during_an_ordinary_stop_makes_it_a_failure() {
        let (failed, mut failures) = mpsc::unbounded_channel();
        assert!(outcome(Ok(()), &mut failures).is_ok());
        failed.send(anyhow!("thread vhf-tx panicked")).unwrap();
        assert_eq!(
            outcome(Ok(()), &mut failures).unwrap_err().to_string(),
            "thread vhf-tx panicked"
        );
    }

    #[test]
    fn a_stop_keeps_the_failure_that_caused_it() {
        let (failed, mut failures) = mpsc::unbounded_channel();
        failed.send(anyhow!("a later failure")).unwrap();
        assert_eq!(
            outcome(Err(anyhow!("the card is gone")), &mut failures).unwrap_err().to_string(),
            "the card is gone"
        );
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
