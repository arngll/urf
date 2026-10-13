// SPDX-License-Identifier: ISC

//! Every interleaving of senders sealing through one port.

use loom::sync::Arc;

use super::Port;
use crate::config::ArngllSecurity;

/// A frame counter is used once: two senders sealing at the same time
/// never take the same one, which is what stops a replay.
#[test]
fn two_senders_never_take_the_same_counter() {
    loom::model(|| {
        let dir = tempfile::tempdir().expect("a scratch directory");
        let port = Arc::new(
            Port::start(ArngllSecurity::keyless(dir.path().join("counter")))
                .expect("a counter file"),
        );
        let theirs = {
            let port = Arc::clone(&port);
            loom::thread::spawn(move || [port.counter(), port.counter()])
        };
        let mine = [port.counter(), port.counter()];
        let mut taken: Vec<u32> = mine
            .into_iter()
            .chain(theirs.join().expect("the other sender"))
            .map(|counter| counter.expect("a counter"))
            .collect();
        taken.sort_unstable();
        assert_eq!(taken, [0, 1, 2, 3]);
    });
}

/// A frame heard twice at once is taken once: the replay check and the
/// counter it records happen under one lock.
#[test]
fn a_frame_heard_twice_at_once_is_taken_once() {
    use protocol::arngll::FrameInfo;
    use protocol::arngll::security::Key;
    use urf::types::arngll::HamAddr;

    use super::NotHeard;

    loom::model(|| {
        let dir = tempfile::tempdir().expect("a scratch directory");
        let key = || Key::new(*b"n7lem-nj7p key!!");
        let addr = |call: &str| HamAddr::try_from_callsign(call).expect("a callsign");
        let n7lem =
            Port::start(ArngllSecurity::keyless(dir.path().join("a")).sharing("NJ7P", key()))
                .expect("a counter file");
        let nj7p = Arc::new(
            Port::start(ArngllSecurity::keyless(dir.path().join("b")).sharing("N7LEM", key()))
                .expect("a counter file"),
        );
        let wire = Arc::new(
            n7lem
                .seal(
                    &FrameInfo::data(addr("NJ7P"), addr("N7LEM"), None),
                    b"hello",
                )
                .expect("sealed"),
        );
        let hear = |port: &Port, wire: &[u8]| {
            let (info, payload) = FrameInfo::parse(wire).expect("a frame");
            port.hear(&info, payload, wire)
                .map(|opened| opened.into_owned())
        };
        let other = {
            let (nj7p, wire) = (Arc::clone(&nj7p), Arc::clone(&wire));
            loom::thread::spawn(move || hear(&nj7p, &wire))
        };
        let mine = hear(&nj7p, &wire);
        let theirs = other.join().expect("the other thread");
        let mut outcomes = [mine, theirs];
        outcomes.sort_by_key(Result::is_err);
        assert_eq!(outcomes, [Ok(b"hello".to_vec()), Err(NotHeard::Replay)]);
    });
}
