// SPDX-License-Identifier: ISC

use tokio_util::sync::CancellationToken;

use super::Capture;

#[test]
fn two_toggles_at_once_start_one_capture_and_stop_it() {
    loom::model(|| {
        let capture = Capture::default();
        let started = CancellationToken::new();
        let other = {
            let capture = capture.clone();
            let started = started.clone();
            loom::thread::spawn(move || capture.toggle_with(move || started))
        };
        let mine = capture.toggle_with({
            let started = started.clone();
            move || started
        });
        let theirs = other.join().expect("the other thread");
        assert_ne!(mine, theirs);
        assert!(started.is_cancelled());
        assert!(capture.0.lock().expect("an unpoisoned lock").is_none());
    });
}
