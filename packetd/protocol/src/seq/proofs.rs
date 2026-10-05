// SPDX-License-Identifier: ISC

//! Proofs, for every sequence number of every space, of the modular
//! arithmetic the windows rest on.

use super::{Mod8, Mod256, Modulo, Seq};
use crate::ax25::frame::Modulus;

/// Any number in `modulus`'s space.
fn any_seq<M: Modulo>(modulus: M) -> Seq<M> {
    let value: u8 = kani::any();
    kani::assume(u16::from(value) < modulus.count());
    Seq { value, modulus }
}

/// Advancing stays in the space, is addition modulo its size, and
/// never panics.
fn advancing<M: Modulo>(modulus: M) {
    let seq = any_seq(modulus);
    let n: u8 = kani::any();
    let advanced = seq.advance(n);
    assert_eq!(
        u16::from(advanced.value),
        (u16::from(seq.value) + u16::from(n)) % modulus.count()
    );
}

/// The distance from `a` to `b` is less than the space and is what
/// advancing `a` by takes it to `b`.
fn distance<M: Modulo>(modulus: M) {
    let (a, b) = (any_seq(modulus), any_seq(modulus));
    let d = b.distance_from(a);
    assert!(u16::from(d) < modulus.count());
    assert_eq!(a.advance(d), b);
}

/// `n` lies in `[va, vs]` exactly when stepping from `va` one at a
/// time reaches it no later than `vs`.
fn window<M: Modulo>(modulus: M) {
    let (n, va, vs) = (any_seq(modulus), any_seq(modulus), any_seq(modulus));
    let mut at = va;
    let mut reached = at == n;
    while at != vs {
        at = at.next();
        reached |= at == n;
    }
    assert_eq!(n.in_window(va, vs), reached);
}

#[kani::proof]
fn advancing_is_modular_addition() {
    advancing(Mod8);
    advancing(Modulus::Mod8);
    advancing(Modulus::Mod128);
    advancing(Mod256);
}

#[kani::proof]
fn distance_is_what_advancing_undoes() {
    distance(Mod8);
    distance(Modulus::Mod8);
    distance(Modulus::Mod128);
    distance(Mod256);
}

#[kani::proof]
#[kani::unwind(9)]
fn the_window_is_the_numbers_from_va_to_vs_mod8() {
    window(Mod8);
    window(Modulus::Mod8);
}

#[kani::proof]
#[kani::unwind(129)]
fn the_window_is_the_numbers_from_va_to_vs_mod128() {
    window(Modulus::Mod128);
}
