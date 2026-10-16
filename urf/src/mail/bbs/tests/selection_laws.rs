// SPDX-License-Identifier: ISC

use super::*;
use message::Selection;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

const CALLS: &[&str] = &["N7LEM", "W1AW", "VK2DOT", "WX", "ALL"];
const BBSS: &[&str] = &["GB7XYZ", "W1AW", "VK2DOT"];

fn header() -> impl Strategy<Value = message::Header> {
    let station = (prop::sample::select(CALLS), prop::option::of(prop::sample::select(BBSS)))
        .prop_map(|(to, at)| crate::test_util::station(to, at.unwrap_or("")));
    let email = Just(message::Destination::Email("user@example.com".parse().unwrap()));
    let moment = (-90i64..90).prop_map(|days| {
        tests_support::NOW + jiff::SignedDuration::from_hours(24 * days)
            - jiff::SignedDuration::from_mins(1)
    });
    (
        prop::sample::select(vec![
            message::Type::Personal,
            message::Type::Bulletin,
            message::Type::Traffic,
        ]),
        prop::sample::select(CALLS),
        prop_oneof![4 => station, 1 => email],
        moment,
        prop::option::of(Just(tests_support::NOW)),
        prop::option::of(Just(tests_support::NOW)),
        any::<(bool, bool, bool)>(),
    )
        .prop_map(|(msg_type, from, dst, created, read_at, forwarded_at, flags)| {
            message::Header {
                dst,
                read_at,
                forwarded_at,
                killed: flags.0,
                held: flags.1,
                delivered: flags.2,
                ..crate::test_util::header(0, msg_type, from, "", "", created)
            }
        })
}

fn headers() -> impl Strategy<Value = Vec<message::Header>> {
    prop::collection::vec(header(), 0..24).prop_map(|headers| {
        headers
            .into_iter()
            .enumerate()
            .map(|(n, h)| message::Header { id: message::Id(u32::try_from(n).unwrap() + 1), ..h })
            .collect()
    })
}

fn ids() -> impl Strategy<Value = Vec<message::Id>> {
    prop::collection::vec((1u32..26).prop_map(message::Id), 0..6)
}

fn leaf() -> impl Strategy<Value = Selection> {
    prop_oneof![
        Just(Selection::All),
        Just(Selection::New),
        Just(Selection::Mine),
        ids().prop_map(Selection::Ids),
        prop::sample::select(CALLS).prop_map(|c| Selection::From(c.into())),
        prop::sample::select(CALLS).prop_map(|c| Selection::To(c.into())),
        prop::sample::select(BBSS).prop_map(|b| Selection::At(message::At::new(b).unwrap())),
        prop::sample::select(vec![
            message::Type::Personal,
            message::Type::Bulletin,
            message::Type::Traffic
        ])
        .prop_map(Selection::Kind),
        prop::sample::select(vec![
            message::Status::New,
            message::Status::Read,
            message::Status::Forwarded,
            message::Status::Killed,
            message::Status::Held,
            message::Status::Delivered,
        ])
        .prop_map(Selection::Status),
        prop::option::of(prop::sample::select(CALLS))
            .prop_map(|c| Selection::Bulletins(c.map(Into::into))),
        (0u32..100).prop_map(Selection::OlderThan),
        (-90i32..90).prop_map(|days| Selection::Since(
            tests_support::NOW.to_zoned(jiff::tz::TimeZone::UTC).date()
                + jiff::Span::new().days(days)
        )),
        ids().prop_map(|ids| Selection::Listed(
            ids.into_iter()
                .map(|id| crate::test_util::header(
                    id.0,
                    message::Type::Personal,
                    "",
                    "",
                    "",
                    tests_support::NOW
                ))
                .collect()
        )),
    ]
}

fn boolean() -> impl Strategy<Value = Selection> {
    leaf().prop_recursive(4, 24, 2, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone())
                .prop_map(|(a, b)| Selection::And(Box::new(a), Box::new(b))),
            (inner.clone(), inner.clone())
                .prop_map(|(a, b)| Selection::Or(Box::new(a), Box::new(b))),
            inner.clone().prop_map(|a| Selection::Not(Box::new(a))),
            inner.prop_map(|a| Selection::Reversed(Box::new(a))),
        ]
    })
}

fn any_selection() -> impl Strategy<Value = Selection> {
    leaf().prop_recursive(4, 24, 2, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone())
                .prop_map(|(a, b)| Selection::And(Box::new(a), Box::new(b))),
            (inner.clone(), inner.clone())
                .prop_map(|(a, b)| Selection::Or(Box::new(a), Box::new(b))),
            inner.clone().prop_map(|a| Selection::Not(Box::new(a))),
            inner.clone().prop_map(|a| Selection::Reversed(Box::new(a))),
            (0usize..8, inner).prop_map(|(n, a)| Selection::Last(n, Box::new(a))),
        ]
    })
}

fn admits(bbs: &Bbs, which: &Selection, h: &message::Header) -> bool {
    let now = tests_support::NOW;
    match which {
        Selection::All => true,
        Selection::New => h.id > bbs.last_listed,
        Selection::Mine => h.dst.names(bbs.operator.as_str()),
        Selection::Ids(ids) => ids.contains(&h.id),
        Selection::Listed(listed) => listed.iter().any(|l| l.id == h.id),
        Selection::From(call) => h.from.is(call),
        Selection::To(call) => h.dst.names(call),
        Selection::At(bbs) => matches!(
            &h.dst,
            message::Destination::Station { at: Some(at), .. } if at.is_named(bbs)
        ),
        Selection::Kind(kind) => h.msg_type == *kind,
        Selection::Status(status) => h.status() == *status,
        Selection::Bulletins(category) => {
            h.msg_type == message::Type::Bulletin
                && category.as_ref().is_none_or(|c| h.dst.names(c))
        }
        Selection::OlderThan(days) => {
            h.created < now - jiff::SignedDuration::from_hours(24 * i64::from(*days))
        }
        Selection::Since(date) => {
            h.created >= date.to_zoned(jiff::tz::TimeZone::UTC).unwrap().timestamp()
        }
        Selection::And(a, b) => admits(bbs, a, h) && admits(bbs, b, h),
        Selection::Or(a, b) => admits(bbs, a, h) || admits(bbs, b, h),
        Selection::Not(a) => !admits(bbs, a, h),
        Selection::Reversed(a) => admits(bbs, a, h),
        Selection::Last(..) => unreachable!("a last-of selection is not a filter"),
    }
}

fn reversed(which: &Selection) -> bool {
    match which {
        Selection::Reversed(a) => !reversed(a),
        Selection::And(a, _) => reversed(a),
        _ => false,
    }
}

fn naive(bbs: &Bbs, which: &Selection, all: &[message::Header]) -> Vec<message::Id> {
    let mut ids: Vec<message::Id> =
        all.iter().filter(|h| admits(bbs, which, h)).map(|h| h.id).collect();
    if reversed(which) {
        ids.reverse();
    }
    ids
}

fn picked(bbs: &Bbs, which: &Selection, all: &[message::Header]) -> Vec<message::Id> {
    bbs.pick(which, all).into_iter().map(|h| h.id).collect()
}

fn sorted(mut ids: Vec<message::Id>) -> Vec<message::Id> {
    ids.sort();
    ids
}

fn and(a: &Selection, b: &Selection) -> Selection {
    Selection::And(Box::new(a.clone()), Box::new(b.clone()))
}

fn or(a: &Selection, b: &Selection) -> Selection {
    Selection::Or(Box::new(a.clone()), Box::new(b.clone()))
}

fn not(a: &Selection) -> Selection {
    Selection::Not(Box::new(a.clone()))
}

fn reverse(a: &Selection) -> Selection {
    Selection::Reversed(Box::new(a.clone()))
}

fn runner() -> TestRunner {
    TestRunner::new(Config::with_cases(1024))
}

fn listed_bbs() -> Bbs {
    let (mut bbs, _) = test_bbs("N7LEM");
    bbs.last_listed = message::Id(9);
    bbs
}

#[tokio::test]
async fn a_selection_picks_what_a_naive_filter_over_each_header_admits() {
    let bbs = listed_bbs();
    runner()
        .run(&(boolean(), headers()), |(which, all)| {
            prop_assert_eq!(picked(&bbs, &which, &all), naive(&bbs, &which, &all), "{}", which);
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn and_is_intersection_in_the_order_of_its_first_selection() {
    let bbs = listed_bbs();
    runner()
        .run(&(any_selection(), any_selection(), headers()), |(a, b, all)| {
            let of_b = picked(&bbs, &b, &all);
            let expected: Vec<message::Id> =
                picked(&bbs, &a, &all).into_iter().filter(|id| of_b.contains(id)).collect();
            prop_assert_eq!(picked(&bbs, &and(&a, &b), &all), expected);
            prop_assert_eq!(
                sorted(picked(&bbs, &and(&a, &b), &all)),
                sorted(picked(&bbs, &and(&b, &a), &all))
            );
            prop_assert_eq!(picked(&bbs, &and(&a, &Selection::All), &all), picked(&bbs, &a, &all));
            prop_assert_eq!(picked(&bbs, &and(&a, &not(&a)), &all), Vec::<message::Id>::new());
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn or_is_union_in_id_order_and_commutes() {
    let bbs = listed_bbs();
    runner()
        .run(&(any_selection(), any_selection(), headers()), |(a, b, all)| {
            let (of_a, of_b) = (picked(&bbs, &a, &all), picked(&bbs, &b, &all));
            let expected: Vec<message::Id> = all
                .iter()
                .map(|h| h.id)
                .filter(|id| of_a.contains(id) || of_b.contains(id))
                .collect();
            prop_assert_eq!(picked(&bbs, &or(&a, &b), &all), expected);
            prop_assert_eq!(picked(&bbs, &or(&a, &b), &all), picked(&bbs, &or(&b, &a), &all));
            prop_assert_eq!(
                picked(&bbs, &or(&a, &not(&a)), &all),
                all.iter().map(|h| h.id).collect::<Vec<_>>()
            );
            prop_assert_eq!(
                picked(&bbs, &not(&and(&a, &b)), &all),
                picked(&bbs, &or(&not(&a), &not(&b)), &all)
            );
            prop_assert_eq!(
                picked(&bbs, &not(&or(&a, &b)), &all),
                sorted(picked(&bbs, &and(&not(&a), &not(&b)), &all))
            );
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn reversing_twice_and_negating_twice_change_nothing_but_order() {
    let bbs = listed_bbs();
    runner()
        .run(&(any_selection(), 0usize..8, headers()), |(a, n, all)| {
            let of_a = picked(&bbs, &a, &all);
            let mut backwards = of_a.clone();
            backwards.reverse();
            prop_assert_eq!(picked(&bbs, &reverse(&a), &all), backwards);
            prop_assert_eq!(picked(&bbs, &reverse(&reverse(&a)), &all), of_a.clone());
            prop_assert_eq!(picked(&bbs, &not(&not(&a)), &all), sorted(of_a.clone()));
            let last = Selection::Last(n, Box::new(a.clone()));
            prop_assert_eq!(
                picked(&bbs, &last, &all),
                of_a[of_a.len().saturating_sub(n)..].to_vec()
            );
            Ok(())
        })
        .unwrap();
}
