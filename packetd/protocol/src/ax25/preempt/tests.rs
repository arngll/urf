// SPDX-License-Identifier: ISC

use urf::codec::ax25::{Addressed, Frame};
use urf::types::station::testing::id;
use urf_protocol::ax25::Pid;

use super::*;
use crate::tests::fixtures::{heard, shown};

fn preempted(via: &str, ours: &[&str], how: Preempt) -> Option<String> {
    let mut path = heard(via);
    let ours: Vec<station::Id> = ours.iter().map(|hop| id(hop)).collect();
    preempt(&mut path, &ours, id("VK3XX-1"), how).then(|| shown(&path))
}

#[test]
fn a_preempted_hop_takes_our_callsign_and_marks_the_hops_before_it() {
    assert_eq!(
        preempted("WIDE1-1,VK3XX-1", &["VK3XX-1"], Preempt::Mark).as_deref(),
        Some("WIDE1-1*,VK3XX-1*")
    );
    assert_eq!(
        preempted("W1AW*,WIDE1-1,RELAY,WIDE2-1", &["VK3XX-1", "RELAY"], Preempt::Mark).as_deref(),
        Some("W1AW*,WIDE1-1*,VK3XX-1*,WIDE2-1")
    );
}

#[test]
fn a_preempted_hop_takes_our_callsign_and_drops_the_hops_before_it() {
    assert_eq!(
        preempted("WIDE1-1,VK3XX-1", &["VK3XX-1"], Preempt::Drop).as_deref(),
        Some("VK3XX-1*")
    );
    assert_eq!(
        preempted("W1AW*,WIDE1-1,RELAY,WIDE2-1", &["VK3XX-1", "RELAY"], Preempt::Drop).as_deref(),
        Some("VK3XX-1*,WIDE2-1")
    );
}

#[test]
fn a_path_naming_none_of_ours_unrepeated_is_not_preempted() {
    for via in ["", "WIDE1-1,WIDE2-2", "VK3XX-1*,WIDE2-2", "W1AW,WIDE2-1"] {
        for how in [Preempt::Mark, Preempt::Drop] {
            assert_eq!(preempted(via, &["VK3XX-1"], how), None, "{via} {how:?}");
        }
    }
}

#[test]
fn an_n_n_alias_of_ours_is_never_preempted() {
    for (how, past) in [(Preempt::Mark, "WIDE2-2*,WIDE1-1*,VK3XX-1*"), (Preempt::Drop, "VK3XX-1*")]
    {
        assert_eq!(preempted("WIDE2-2,WIDE1-1", &["VK3XX-1", "WIDE1-1"], how), None, "{how:?}");
        assert_eq!(
            preempted("WIDE2-2,WIDE1-1,RELAY", &["WIDE1-1", "RELAY"], how).as_deref(),
            Some(past),
            "{how:?}"
        );
    }
}

#[test]
fn an_addressed_frame_is_preempted_as_its_path_is() {
    let bytes =
        Frame::ui(id("APRS"), id("W1AW"), &[id("WIDE1-1"), id("VK3XX-1")], Pid::NoLayer3, b"")
            .encode();
    let mut addressed = Addressed::parse(&bytes).unwrap();
    assert!(preempt(addressed.path_mut(), &[id("VK3XX-1")], id("VK3XX-1"), Preempt::Drop));
    assert_eq!(addressed.digipeaters(), [id("VK3XX-1")]);
}
