// SPDX-License-Identifier: ISC

//! Every interleaving of two threads placing links at once.

use std::collections::BTreeMap;
use std::sync::Arc;

use urf::station;

use super::{Entry, Handle, InsertOutcome, LinkEntry, LinkKey};
use crate::port;

fn call(s: &str) -> station::Id {
    station::Id::try_from(s).expect("a station")
}

fn switch(max_links: usize) -> Handle {
    let (mgmt, _) = crossbeam_channel::unbounded();
    Handle::with_max_links(Arc::new(BTreeMap::new()), mgmt, max_links)
}

fn link(remote: &str, local: &str) -> LinkKey {
    LinkKey { port: port::num(1), remote: call(remote), local: call(local) }
}

fn entry() -> Entry {
    let (tx, _) = crossbeam_channel::unbounded();
    Entry::Link(LinkEntry::fed_by(tx))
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
        let key = link("NJ7P", "N7LEM");
        let outcomes = placed(&switch, [key, key]);
        let inserted = outcomes.iter().filter(|o| matches!(o, InsertOutcome::Inserted(_))).count();
        let existing = outcomes.iter().filter(|o| matches!(o, InsertOutcome::Existing(_))).count();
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
        let outcomes = placed(&switch, [link("NJ7P", "N7LEM"), link("NJ7P", "W1AW")]);
        let inserted = outcomes.iter().filter(|o| matches!(o, InsertOutcome::Inserted(_))).count();
        let refused = outcomes.iter().filter(|o| matches!(o, InsertOutcome::AtCapacity)).count();
        assert_eq!((inserted, refused), (1, 1));
        assert_eq!(switch.link_count(), 1);
    });
}
