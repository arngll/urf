// SPDX-License-Identifier: ISC

use std::sync::atomic::Ordering;

use super::*;
use crate::sync::AtomicBool;

#[derive(Clone)]
struct Radio(Arc<AtomicBool>);

impl Ptt for Radio {
    fn key(&mut self) -> Result<()> {
        self.0.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn unkey(&mut self) -> Result<()> {
        self.0.store(false, Ordering::Relaxed);
        Ok(())
    }
}

#[derive(Clone)]
struct Stopped(Instant);

impl Clock for Stopped {
    fn now(&self) -> Instant {
        self.0
    }

    fn sleep(&mut self, _: Duration) {
        loom::thread::yield_now();
    }
}

#[test]
fn a_line_that_the_key_timer_cuts_off_stays_unkeyed() {
    loom::model(|| {
        let radio = Radio(Arc::new(AtomicBool::new(false)));
        let start = Instant::now();
        let (mut ptt, mut timer) = timed("loom", Box::new(radio.clone()), Stopped(start));
        timer.clock = Box::new(Stopped(start + KEY_LIMIT));

        let tx_thread = loom::thread::spawn(move || {
            ptt.key().expect("the first keying");
            ptt.unkey().expect("the unkeying");
            let _ = ptt.key();
        });
        let key_timer = loom::thread::spawn(move || {
            timer.line.cut_off_if_expired(timer.clock.now()).then(|| timer.unkey())
        });
        tx_thread.join().expect("the TX thread");
        let expired = key_timer.join().expect("the key timer");

        assert!(!matches!(expired, Some(Expired::StillKeyed(_))));
        assert_eq!(radio.0.load(Ordering::Relaxed), expired.is_none());
    });
}
