// SPDX-License-Identifier: ISC

//! Every interleaving of a port's threads asking for and sending its
//! beacons.

use std::time::{Duration, Instant};

use loom::sync::Arc;
use protocol::arngll::beacon::Nonce;
use urf::arngll::HamAddr;

use super::{Beacons, Ends};
use crate::config::PortArngll;

const INTERVAL: Duration = Duration::from_secs(600);

fn beacons(now: Instant) -> Arc<Beacons> {
    Arc::new(Beacons::new(
        &PortArngll { beacon_interval: Some(INTERVAL), ..PortArngll::default() },
        now,
    ))
}

fn us() -> HamAddr {
    HamAddr::try_from_callsign("NJ7P").expect("a callsign")
}

/// Two threads finding the periodic beacon due at once send it once.
#[test]
fn a_beacon_falls_due_once_however_many_threads_look() {
    loom::model(|| {
        let start = Instant::now();
        let beacons = beacons(start);
        let at = start + INTERVAL;
        let other = {
            let beacons = Arc::clone(&beacons);
            loom::thread::spawn(move || beacons.due(at, Some(us())).is_some())
        };
        let mine = beacons.due(at, Some(us())).is_some();
        let theirs = other.join().expect("the other thread");
        assert_eq!(u8::from(mine) + u8::from(theirs), 1);
    });
}

/// A request for a beacon that arrives while one goes out is either
/// answered by it or still waiting after it: never lost.
#[test]
fn a_request_while_a_beacon_goes_out_is_never_lost() {
    loom::model(|| {
        let start = Instant::now();
        let beacons = beacons(start);
        let at = start + INTERVAL;
        let nonce = Nonce::new(&[7]).expect("one byte");
        let asking = {
            let beacons = Arc::clone(&beacons);
            let nonce = nonce.clone();
            loom::thread::spawn(move || {
                let to_all = Ends { src: us(), dst: HamAddr::BROADCAST, relay: None };
                beacons.asked(at, Duration::ZERO, to_all, Some(nonce))
            })
        };
        let sent = beacons.due(at, Some(us()));
        asking.join().expect("the asking thread");
        let answered = sent.is_some_and(|(_, payload)| payload.ends_with(&[0, 7]));
        let waiting = beacons.until_due(at) == Some(Duration::ZERO);
        assert!(answered || waiting, "the request was lost");
    });
}
