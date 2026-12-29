// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use urf::ax25::codec::{Frame, Unnumbered};
use urf::station::testing::{id, who};
use urf::station::{Ssid, SsidRange};
use urf_protocol::ax25::Poll;

use super::*;
use crate::tests::strategy;

fn node() -> Addresses {
    let ssids = SsidRange::new(Ssid::S3, Ssid::S9).expect("the lowest first");
    Addresses { callsign: who("KZ2X"), ssids }
}

fn ids(calls: &[&str]) -> Vec<station::Id> {
    calls.iter().map(|call| id(call)).collect()
}

fn path(repeated: &[&str], ahead: &[&str]) -> Path {
    let mut sabm = Frame::command_u(id("W1AW"), id("VK2DOT"), Unnumbered::Sabm, Poll::Poll);
    let repeated = repeated.iter().map(|call| (id(call), true));
    let ahead = ahead.iter().map(|call| (id(call), false));
    sabm.along(&repeated.chain(ahead).collect::<Vec<_>>());
    sabm.path().clone()
}

fn passing(repeated: &[&str], ahead: &[&str]) -> Passing {
    Passing::new(&path(repeated, ahead), node()).expect("a frame for the node")
}

fn onward(repeated: &[&str], ahead: &[&str]) -> Onward {
    Onward { repeated: ids(repeated), ahead: ids(ahead) }
}

#[test]
fn a_frame_is_the_nodes_when_its_next_digipeater_is_any_address_in_the_nodes_range() {
    let is_ours =
        |repeated: &[&str], ahead: &[&str]| Passing::new(&path(repeated, ahead), node()).is_some();
    assert!(is_ours(&[], &["KZ2X-3"]));
    assert!(is_ours(&["DB0FHN"], &["KZ2X-9", "N7LEM"]));
    assert!(!is_ours(&[], &["KZ2X-2"]));
    assert!(!is_ours(&[], &["KZ2X-10"]));
    assert!(!is_ours(&[], &["N7LEM", "KZ2X-3"]));
    assert!(!is_ours(&["KZ2X-3"], &[]));
    assert!(!is_ours(&[], &[]));
}

#[test]
fn the_next_station_is_the_digipeater_after_the_node_or_else_the_destination() {
    assert_eq!(passing(&[], &["KZ2X-3", "N7LEM", "DB0FHN"]).next_station(), id("N7LEM"));
    assert_eq!(passing(&["N7LEM"], &["KZ2X-3"]).next_station(), id("W1AW"));
    assert_eq!(passing(&[], &["KZ2X-3", "KZ2X-4", "N7LEM"]).next_station(), id("N7LEM"));
}

#[test]
fn the_nodes_hop_is_marked_repeated_and_the_way_to_the_next_station_goes_behind_it() {
    let frame = passing(&[], &["KZ2X-3", "N7LEM"]);
    assert_eq!(frame.onward(&[], |_| false), Some(onward(&["KZ2X-3"], &["N7LEM"])));
    let through_db0fhn = frame.onward(&ids(&["RELAY", "DB0FHN"]), |_| false);
    assert_eq!(through_db0fhn, Some(onward(&["KZ2X-3"], &["RELAY", "DB0FHN", "N7LEM"])));
}

#[test]
fn hops_of_the_node_that_follow_each_other_are_all_marked_repeated() {
    let frame = passing(&["DB0FHN"], &["KZ2X-3", "KZ2X-4", "N7LEM"]);
    assert_eq!(
        frame.onward(&[], |_| false),
        Some(onward(&["DB0FHN", "KZ2X-3", "KZ2X-4"], &["N7LEM"]))
    );
}

#[test]
fn a_hop_is_dropped_when_the_node_knows_a_way_to_the_station_that_sent_the_frame_to_it() {
    let frame = passing(&["DB0FHN", "HB9AJ", "N7LEM"], &["KZ2X-3"]);
    let knowing =
        |known: &'static [&'static str]| frame.onward(&[], |station| ids(known).contains(&station));
    assert_eq!(knowing(&[]), Some(onward(&["DB0FHN", "HB9AJ", "N7LEM", "KZ2X-3"], &[])));
    assert_eq!(knowing(&["DB0FHN"]), Some(onward(&["DB0FHN", "N7LEM", "KZ2X-3"], &[])));
    assert_eq!(knowing(&["DB0FHN", "HB9AJ"]), Some(onward(&["DB0FHN", "KZ2X-3"], &[])));
    assert_eq!(knowing(&["VK2DOT"]), Some(onward(&["HB9AJ", "N7LEM", "KZ2X-3"], &[])));
    assert_eq!(knowing(&["N7LEM"]), Some(onward(&["DB0FHN", "HB9AJ", "N7LEM", "KZ2X-3"], &[])));
}

#[test]
fn a_path_may_hold_eight_digipeaters_and_no_more() {
    let ahead = ["KZ2X-3", "A1A", "B1B", "C1C", "D1D", "E1E", "F1F"];
    let frame = passing(&[], &ahead);
    let with_one_more = frame.onward(&ids(&["N7LEM"]), |_| false);
    assert_eq!(
        with_one_more,
        Some(onward(&["KZ2X-3"], &["N7LEM", "A1A", "B1B", "C1C", "D1D", "E1E", "F1F"]))
    );
    assert_eq!(frame.onward(&ids(&["RELAY", "N7LEM"]), |_| false), None);

    let behind_db0fhn = passing(&["DB0FHN"], &ahead);
    assert_eq!(behind_db0fhn.onward(&ids(&["N7LEM"]), |_| false), None);
    let without_db0fhn = behind_db0fhn.onward(&ids(&["N7LEM"]), |station| station == id("VK2DOT"));
    assert_eq!(without_db0fhn, with_one_more);
}

fn hop() -> impl Strategy<Value = station::Id> {
    let calls = ["KZ2X-3", "KZ2X-9", "KZ2X-10", "DB0FHN", "N7LEM", "HB9AJ-4", "RELAY"];
    prop::sample::select(calls.map(id).to_vec())
}

fn hops(most: usize) -> impl Strategy<Value = Vec<station::Id>> {
    prop::collection::vec(hop(), 0..=most)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn what_is_ahead_is_kept_in_order_and_what_is_passed_is_only_ever_dropped(
        passed in hops(4),
        rest in hops(4),
        via in hops(2),
        known in hops(4),
    ) {
        let hops: Vec<_> = passed.iter().map(|&hop| (hop, true))
            .chain(rest.iter().map(|&hop| (hop, false)))
            .collect();
        let mut path = path(&[], &[]);
        path.along(&hops);
        let ours = rest.iter().take_while(|hop| node().contains(**hop)).count();
        let passing = Passing::new(&path, node());
        prop_assert_eq!(passing.is_some(), ours > 0);
        let onward = passing.and_then(|frame| frame.onward(&via, |to| known.contains(&to)));
        if let Some(Onward { repeated, ahead }) = onward {
            prop_assert!(repeated.len() + ahead.len() <= 8);
            prop_assert_eq!(ahead, [&via[..], &rest[ours..]].concat());
            prop_assert!(repeated.ends_with(&rest[..ours]));
            let mut before = passed.iter();
            let kept = &repeated[..repeated.len() - ours];
            prop_assert!(kept.iter().all(|hop| before.any(|passed| passed == hop)));
        }
    }
}
