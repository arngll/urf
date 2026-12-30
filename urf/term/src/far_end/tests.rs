// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn a_far_end_is_words_a_program_can_split_at_spaces() {
    assert_eq!(FarEnd { input: Input::Line }.to_string(), "input=line echo=far");
    assert_eq!(FarEnd { input: Input::Character }.to_string(), "input=character echo=near");
}
