// SPDX-License-Identifier: ISC

//! Every interleaving of two services registering at once.

use std::num::NonZeroUsize;

use urf::types::station;

use super::{Address, Kind, Listeners, Ports};

fn register(listeners: &Listeners, call: &str) -> super::Id {
    let (id, _calls) = listeners.register(
        Kind::Netrom,
        Address::Station(station::Id::try_from(call).expect("a station")),
        Ports::Every,
        NonZeroUsize::new(4).expect("room for four"),
    );
    id
}

/// Two services registering at once are given different listeners,
/// and both are registered, so a call is never offered to the wrong
/// one.
#[test]
fn two_services_registering_at_once_are_told_apart() {
    loom::model(|| {
        let listeners = Listeners::new();
        let other = {
            let listeners = listeners.clone();
            loom::thread::spawn(move || register(&listeners, "NJ7P-2"))
        };
        let mine = register(&listeners, "NJ7P-3");
        let theirs = other.join().expect("the other service");
        assert_ne!(mine, theirs);
        assert_eq!(listeners.len(), 2);
        assert!(listeners.describe(mine).is_some());
        assert!(listeners.describe(theirs).is_some());
    });
}
