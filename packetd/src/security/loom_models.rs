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
            loom::thread::spawn(move || [0; 2].map(|_| port.counter(&mut port.own.lock())))
        };
        let mine = [0; 2].map(|_| port.counter(&mut port.own.lock()));
        let mut taken: Vec<u32> = mine
            .into_iter()
            .chain(theirs.join().expect("the other sender"))
            .map(|counter| counter.expect("a counter"))
            .collect();
        taken.sort_unstable();
        assert_eq!(taken, [0, 1, 2, 3]);
    });
}

#[test]
fn two_senders_send_their_frames_in_the_order_of_the_counters() {
    use protocol::arngll::FrameInfo;
    use protocol::arngll::security::Key;
    use urf::arngll::HamAddr;

    loom::model(|| {
        let dir = tempfile::tempdir().expect("a scratch directory");
        let addr = |call: &str| HamAddr::try_from_callsign(call).expect("a callsign");
        let info = FrameInfo::data(addr("NJ7P"), addr("N7LEM"), None);
        let port = Arc::new(
            Port::start(
                ArngllSecurity::keyless(dir.path().join("counter"))
                    .sharing("NJ7P", Key::new(*b"n7lem-nj7p key!!")),
            )
            .expect("a counter file"),
        );
        let sent = Arc::new(loom::sync::Mutex::new(Vec::new()));
        let send = |port: &Port, info: &FrameInfo, sent: &loom::sync::Mutex<Vec<u32>>| {
            port.ours(info.clone(), b"hello")
                .expect("a key")
                .send(|frame| {
                    let (sealed, _) = FrameInfo::parse(&frame).expect("a frame");
                    let counter = sealed.security().expect("secured").counter();
                    sent.lock().expect("the queue").push(counter);
                })
                .expect("sent");
        };
        let other = {
            let (port, info, sent) = (Arc::clone(&port), info.clone(), Arc::clone(&sent));
            loom::thread::spawn(move || send(&port, &info, &sent))
        };
        send(&port, &info, &sent);
        other.join().expect("the other sender");
        assert_eq!(*sent.lock().expect("the queue"), [0, 1]);
    });
}

/// A frame heard twice at once is taken once: the replay check and the
/// counter it records happen under one lock.
#[test]
fn a_frame_heard_twice_at_once_is_taken_once() {
    use protocol::arngll::beacon::Beacon;
    use protocol::arngll::relay::Heard;
    use protocol::arngll::security::Key;
    use protocol::arngll::{FrameInfo, FrameType};
    use urf::arngll::HamAddr;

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
        let info = FrameInfo::data(addr("NJ7P"), addr("N7LEM"), None);
        let hear = |port: &Port, wire: &[u8]| {
            let (info, payload) = FrameInfo::parse(wire).expect("a frame");
            let Heard::Arrived(frame) = Heard::of(info, payload, wire) else {
                panic!("a direct frame");
            };
            port.hear(&frame, std::time::Instant::now()).map(|opened| opened.into_owned())
        };
        let nonce = nj7p.ask(addr("N7LEM"), std::time::Instant::now());
        let says = Beacon { protocol: 1, params: Vec::new(), nonce }.encode();
        let beacon = n7lem.seal(&info.clone().as_type(FrameType::Beacon), &says).expect("sealed");
        assert_eq!(hear(&nj7p, &beacon), Ok(says));
        let wire = Arc::new(n7lem.seal(&info, b"hello").expect("sealed"));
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
