// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;

use super::*;

#[test]
fn a_far_end_is_words_a_program_can_split_at_spaces() {
    let by_line = FarEnd { input: Input::Line, paclen: NonZeroU32::new(128) };
    assert_eq!(by_line.to_string(), "input=line echo=far paclen=128");
    let unknown = FarEnd { input: Input::Line, paclen: None };
    assert_eq!(unknown.to_string(), "input=line echo=far");
    let by_character = FarEnd { input: Input::Character, paclen: None };
    assert_eq!(by_character.to_string(), "input=character echo=near");
}
