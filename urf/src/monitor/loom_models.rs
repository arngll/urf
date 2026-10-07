// SPDX-License-Identifier: ISC

use tokio_util::sync::CancellationToken;

use super::{Capture, DecodedFrame, MonitorLog};
use crate::events::Direction;
use crate::types::station;

fn frame(n: usize) -> DecodedFrame {
    DecodedFrame {
        src: station::Id::parse("N7LEM").expect("a station"),
        dst: station::Id::parse("W1AW").expect("a station"),
        digis: Vec::new(),
        frame_type: "UI".to_owned(),
        body: n.to_string(),
        full_text: n.to_string(),
        port: "port1".into(),
        direction: Direction::Rx,
    }
}

fn bodies(frames: &[DecodedFrame]) -> Vec<&str> {
    frames.iter().map(|frame| frame.body.as_str()).collect()
}

#[test]
fn a_reader_sees_the_newest_frames_in_order_while_the_ring_turns() {
    loom::model(|| {
        let log = MonitorLog::new(2);
        let hearing = {
            let log = log.clone();
            loom::thread::spawn(move || {
                for n in 1..=3 {
                    log.push(frame(n));
                }
            })
        };
        let recent = log.recent(2);
        hearing.join().expect("the hearing thread");
        let seen = bodies(&recent);
        let expected: [&[&str]; 4] = [&[], &["1"], &["2", "1"], &["3", "2"]];
        assert!(expected.contains(&seen.as_slice()), "a reader saw {seen:?}");
        assert_eq!(bodies(&log.recent(5)), ["3", "2"]);
        assert_eq!(log.len(), 2);
    });
}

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
