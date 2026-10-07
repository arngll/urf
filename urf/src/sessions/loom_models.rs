// SPDX-License-Identifier: ISC

use super::{Doing, Placed, SessionRecord, Sessions};
use crate::transport::{Address, CircuitId, Protocol};
use crate::types::station::Id;

fn id(s: &str) -> Id {
    Id::parse(s).expect("a station")
}

fn record(user: &str) -> SessionRecord {
    SessionRecord::link(id(user), id("W1AW"), std::time::Instant::now())
}

fn call(circuit: u64) -> Placed {
    Placed {
        protocol: Protocol::Netrom,
        called: Address::Station(id("N7LEM")),
        port: None,
        circuit: CircuitId(circuit),
    }
}

#[test]
fn two_sessions_registering_at_once_get_keys_of_their_own() {
    loom::model(|| {
        let sessions = Sessions::new();
        let other = {
            let sessions = sessions.clone();
            loom::thread::spawn(move || sessions.insert(record("VK2DOT")))
        };
        let mine = sessions.insert(record("N7LEM"));
        let theirs = other.join().expect("the other thread");
        assert_ne!(mine, theirs);
        let view = sessions.view();
        assert_eq!(view.len(), 2);
        assert_eq!(view.record(mine).map(|r| r.user), Some(id("N7LEM")));
        assert_eq!(view.record(theirs).map(|r| r.user), Some(id("VK2DOT")));
    });
}

#[test]
fn a_stale_call_ending_never_clears_the_call_placed_after_it() {
    loom::model(|| {
        let sessions = Sessions::new();
        let key = sessions.insert(record("N7LEM"));
        assert!(sessions.placed(key, call(1)));
        let ending = {
            let sessions = sessions.clone();
            loom::thread::spawn(move || sessions.call_ended(key, CircuitId(1)))
        };
        assert!(sessions.placed(key, call(2)));
        ending.join().expect("the ending thread");
        assert_eq!(sessions.view().record(key).and_then(|r| r.placed), Some(call(2)));
    });
}

#[test]
fn a_session_marked_as_it_goes_is_never_brought_back() {
    loom::model(|| {
        let sessions = Sessions::new();
        let key = sessions.insert(record("N7LEM"));
        let view = sessions.view();
        let marking = {
            let sessions = sessions.clone();
            loom::thread::spawn(move || sessions.doing(key, Doing::Bbs))
        };
        let listing = loom::thread::spawn(move || view.snapshot());
        let removed = sessions.remove(key).map(|r| r.user);
        marking.join().expect("the marking thread");
        let listed = listing.join().expect("the listing thread");
        assert_eq!(removed, Some(id("N7LEM")));
        assert!(listed.len() <= 1);
        assert!(listed.iter().all(|entry| entry.key == key && entry.record.user == id("N7LEM")));
        assert!(sessions.view().is_empty());
    });
}
