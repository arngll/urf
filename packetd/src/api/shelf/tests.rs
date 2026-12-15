// SPDX-License-Identifier: ISC

use urf::wire::calls::{Ax25, Circuit};

use super::*;

fn names(number: u64, owner: u64) -> Names {
    Names { number: Number(number), owner: Number(owner) }
}

#[test]
fn what_is_taken_from_a_shelf_is_forgotten() {
    let mut shelf = Shelf::<Circuit<Ax25>, &str>::default();
    shelf.put(names(1, 9), "one");
    assert_eq!(shelf.get(Number(1)), Ok(&"one"));
    assert_eq!(shelf.take(Number(1)), Ok("one"));
    assert_eq!(shelf.get(Number(1)), Err(Refused::Forgotten));
    assert_eq!(shelf.take(Number(1)), Err(Refused::Forgotten));
}

#[test]
fn a_shelf_gives_a_clients_own_and_everyones() {
    let mut shelf = Shelf::<Circuit<Ax25>, &str>::default();
    shelf.put(names(1, 9), "one");
    shelf.put(names(2, 8), "two");
    shelf.put(names(3, 9), "three");
    assert_eq!(
        shelf.of(Number(9)).collect::<Vec<_>>(),
        [(Number(1), &"one"), (Number(3), &"three")]
    );
    assert_eq!(
        shelf.all().collect::<Vec<_>>(),
        [(names(1, 9), &"one"), (names(2, 8), &"two"), (names(3, 9), &"three")]
    );
}
