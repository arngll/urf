// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn a_link_dialing_greeting_or_answering_is_linked_when_answered() {
    assert_eq!(Life::Connecting.answered(), Life::Linked);
    assert_eq!(Life::Greeting.answered(), Life::Linked);
    assert_eq!(Life::Answering.answered(), Life::Linked);
}

#[test]
fn an_idle_or_linked_link_is_left_as_it_is_when_answered() {
    assert_eq!(Life::Idle.answered(), Life::Idle);
    assert_eq!(Life::Linked.answered(), Life::Linked);
}
