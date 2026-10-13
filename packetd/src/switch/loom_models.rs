// SPDX-License-Identifier: ISC

//! Every interleaving of two threads placing links at once.

use std::collections::BTreeMap;
use std::sync::Arc;

use urf::types::station;

use super::{Handle, InsertOutcome, LinkEntry, LinkKey};
use crate::port;

fn call(s: &str) -> station::Id {
    station::Id::try_from(s).expect("a station")
}

fn switch(max_links: usize) -> Handle {
    let (mgmt, _) = crossbeam_channel::unbounded();
    Handle::with_max_links(Arc::new(BTreeMap::new()), call("NJ7P"), mgmt, max_links)
}

fn entry() -> LinkEntry {
    let (tx, _) = crossbeam_channel::unbounded();
    LinkEntry::new(port::Id::num(1), tx).0
}

/// What two threads placing `keys` at once are told, in the order
/// the threads were started.
fn placed(switch: &Handle, keys: [LinkKey; 2]) -> [InsertOutcome; 2] {
    let other = {
        let switch = switch.clone();
        loom::thread::spawn(move || switch.get_or_insert_link(keys[1], entry()))
    };
    let mine = switch.get_or_insert_link(keys[0], entry());
    [mine, other.join().expect("the other thread")]
}

/// Two threads placing the same link: one places it and the other is
/// given the one placed, so a station never has two links to a peer.
#[test]
fn one_link_to_a_peer_however_the_threads_interleave() {
    loom::model(|| {
        let switch = switch(8);
        let key = (call("NJ7P"), call("N7LEM"));
        let outcomes = placed(&switch, [key, key]);
        let inserted = outcomes
            .iter()
            .filter(|o| matches!(o, InsertOutcome::Inserted))
            .count();
        let existing = outcomes
            .iter()
            .filter(|o| matches!(o, InsertOutcome::Existing(_)))
            .count();
        assert_eq!((inserted, existing), (1, 1));
        assert_eq!(switch.link_count(), 1);
    });
}

/// Two threads placing different links into room for one: one fits
/// and the other is refused, so the table never passes its bound.
#[test]
fn the_link_table_never_passes_its_bound() {
    loom::model(|| {
        let switch = switch(1);
        let outcomes = placed(
            &switch,
            [(call("NJ7P"), call("N7LEM")), (call("NJ7P"), call("W1AW"))],
        );
        let inserted = outcomes
            .iter()
            .filter(|o| matches!(o, InsertOutcome::Inserted))
            .count();
        let refused = outcomes
            .iter()
            .filter(|o| matches!(o, InsertOutcome::AtCapacity))
            .count();
        assert_eq!((inserted, refused), (1, 1));
        assert_eq!(switch.link_count(), 1);
    });
}
