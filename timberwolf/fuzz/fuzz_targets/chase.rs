// SPDX-License-Identifier: ISC

//! Runs Chase correction on an arbitrary frame with arbitrary soft
//! magnitudes.  The first byte is the length of the frame, the frame
//! follows it, and the rest are f32 magnitudes.

#![no_main]

use libfuzzer_sys::fuzz_target;
use timberwolf_fuzz::samples;
use twl2::chase::chase_correct;

fuzz_target!(|data: &[u8]| {
    let [length, rest @ ..] = data else {
        return;
    };
    let (frame, magnitudes) = rest.split_at(usize::from(*length).min(rest.len()));
    let _ = chase_correct(&mut frame.to_vec(), &samples(magnitudes));
});
