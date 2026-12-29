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

fn knowing(known: &[&str], frame: &Passing) -> Option<Onward> {
    frame.onward(&[], |station| ids(known).contains(&station))
}

#[test]
fn the_last_hop_is_dropped_while_the_node_knows_the_station_that_sent_the_frame_to_it() {
    let frame = passing(&["DB0FHN", "HB9AJ"], &["KZ2X-3"]);
    assert_eq!(knowing(&[], &frame), Some(onward(&["DB0FHN", "HB9AJ", "KZ2X-3"], &[])));
    assert_eq!(knowing(&["DB0FHN"], &frame), Some(onward(&["DB0FHN", "KZ2X-3"], &[])));
    assert_eq!(knowing(&["VK2DOT"], &frame), Some(onward(&["DB0FHN", "HB9AJ", "KZ2X-3"], &[])));
    assert_eq!(knowing(&["VK2DOT", "DB0FHN"], &frame), Some(onward(&["KZ2X-3"], &[])));
}

#[test]
fn every_hop_before_one_whose_sender_is_not_known_stays() {
    let frame = passing(&["DB0FHN", "HB9AJ", "N7LEM"], &["KZ2X-3"]);
    let whole_path = Some(onward(&["DB0FHN", "HB9AJ", "N7LEM", "KZ2X-3"], &[]));
    assert_eq!(knowing(&["VK2DOT", "DB0FHN"], &frame), whole_path);
    assert_eq!(
        knowing(&["VK2DOT", "HB9AJ"], &frame),
        Some(onward(&["DB0FHN", "HB9AJ", "KZ2X-3"], &[]))
    );
}

#[test]
fn the_last_hop_itself_need_not_be_known_and_does_not_count() {
    let frame = passing(&["DB0FHN", "HB9AJ"], &["KZ2X-3"]);
    assert_eq!(knowing(&["HB9AJ"], &frame), Some(onward(&["DB0FHN", "HB9AJ", "KZ2X-3"], &[])));
}

fn neighbor_of(station: station::Id) -> Option<station::Id> {
    let ssids = SsidRange::new(Ssid::S0, Ssid::S7).expect("the lowest first");
    let neighbors = ["DB0FHN", "N7LEM"].map(id);
    neighbors
        .into_iter()
        .find(|neighbor| Addresses { callsign: neighbor.callsign(), ssids }.contains(station))
}

fn goes_back_to(repeated: &[&str], ahead: &[&str], via: &[&str]) -> Option<station::Id> {
    let frame = passing(repeated, ahead);
    let onward = frame.onward(&ids(via), |_| false).expect("a path that fits");
    frame.goes_back_to(&onward, neighbor_of)
}

#[test]
fn a_frame_goes_back_when_its_next_station_is_the_neighbor_that_sent_it_to_the_node() {
    let db0fhn = Some(id("DB0FHN"));
    assert_eq!(goes_back_to(&["DB0FHN"], &["KZ2X-3"], &["DB0FHN"]), db0fhn);
    assert_eq!(goes_back_to(&["N7LEM", "DB0FHN"], &["KZ2X-3", "DB0FHN"], &[]), db0fhn);
    assert_eq!(goes_back_to(&["DB0FHN"], &["KZ2X-3"], &[]), None);
    assert_eq!(goes_back_to(&["DB0FHN", "N7LEM"], &["KZ2X-3"], &["DB0FHN"]), None);
    assert_eq!(goes_back_to(&["DB0FHN"], &["KZ2X-3", "DB0FHN"], &["N7LEM"]), None);
}

#[test]
fn an_address_in_a_neighbors_range_is_the_neighbor_when_a_frame_goes_back() {
    let db0fhn = Some(id("DB0FHN"));
    assert_eq!(goes_back_to(&["DB0FHN-5"], &["KZ2X-3"], &["DB0FHN"]), db0fhn);
    assert_eq!(goes_back_to(&["DB0FHN-5"], &["KZ2X-3", "DB0FHN-2"], &[]), db0fhn);
    assert_eq!(goes_back_to(&["DB0FHN-8"], &["KZ2X-3"], &["DB0FHN"]), None);
}

#[test]
fn a_frame_that_came_from_no_neighbor_does_not_go_back_to_one() {
    assert_eq!(goes_back_to(&["W1AW"], &["KZ2X-3"], &[]), None);
    assert_eq!(goes_back_to(&[], &["KZ2X-3", "VK2DOT"], &[]), None);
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

fn known() -> impl Strategy<Value = Vec<station::Id>> {
    prop::collection::vec(prop_oneof![1 => Just(id("VK2DOT")), 3 => hop()], 0..=4)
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
    fn what_is_ahead_is_kept_in_order_and_what_is_passed_is_dropped_from_the_end_backward(
        passed in hops(4),
        rest in hops(4),
        via in hops(2),
        known in known(),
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
            let kept = repeated.len() - ours;
            prop_assert_eq!(&repeated[..kept], &passed[..kept]);
            let senders: Vec<_> =
                std::iter::once(id("VK2DOT")).chain(passed.iter().copied()).collect();
            prop_assert!(senders[kept..passed.len()].iter().all(|sender| known.contains(sender)));
            prop_assert!(kept == 0 || !known.contains(&senders[kept - 1]));
        }
    }
}
