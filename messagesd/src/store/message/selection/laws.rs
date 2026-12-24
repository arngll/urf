// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use messagesd_client::bbs::{Bbs, Mail};
use messagesd_client::message::{Scope, SequenceMark};
use urf::types::time::Clock;
use urf::types::{message, station};

use crate::store::message::Handle;
use crate::test_util::{Served, bbs as tests_support, served};
use message::Selection;
use message::sequence::Name;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

const NOW: Timestamp = tests_support::NOW;

const CALLS: &[&str] = &["N7LEM", "W1AW", "VK2DOT", "WX", "ALL"];
const BBSS: &[&str] = &["GB7XYZ", "W1AW", "VK2DOT"];

fn header() -> impl Strategy<Value = message::Header> {
    let station = (prop::sample::select(CALLS), prop::option::of(prop::sample::select(BBSS)))
        .prop_map(|(to, at)| urf::types::message::testing::station(to, at.unwrap_or("")));
    let email = Just(message::Destination::Email("user@example.com".parse().unwrap()));
    let moment = (-90i64..90).prop_map(|days| {
        NOW + jiff::SignedDuration::from_hours(24 * days) - jiff::SignedDuration::from_mins(1)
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
        prop::option::of(Just(NOW)),
        prop::option::of(Just(NOW)),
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
                ..urf::types::message::testing::header(0, msg_type, from, "", "", created)
            }
        })
}

fn headers() -> impl Strategy<Value = Vec<message::Header>> {
    prop::collection::vec(header(), 0..24).prop_map(|headers| {
        let mut given: BTreeMap<String, u32> = BTreeMap::new();
        headers
            .into_iter()
            .enumerate()
            .map(|(n, h)| {
                let number = given.entry(h.area().to_string()).or_insert(0);
                *number += 1;
                message::Header {
                    id: message::Id(u32::try_from(n).unwrap() + 1),
                    number: message::Number::new(*number).unwrap(),
                    ..h
                }
            })
            .collect()
    })
}

fn number() -> impl Strategy<Value = message::Number> {
    (1u32..10).prop_map(|n| message::Number::new(n).unwrap())
}

fn area(calls: &'static [&'static str]) -> impl Strategy<Value = message::Area> {
    (prop::sample::select(calls), any::<bool>()).prop_map(|(call, sent)| {
        if sent { message::Area::Sent(call.into()) } else { message::Area::To(call.into()) }
    })
}

fn numbered(calls: &'static [&'static str]) -> impl Strategy<Value = Vec<message::Numbered>> {
    let span =
        (number(), number()).prop_map(|(a, b)| message::Span::new(a.min(b), a.max(b)).unwrap());
    let numbers = (area(calls), prop::collection::vec(span, 0..4))
        .prop_map(|(area, spans)| message::Numbered { area, spans });
    prop::collection::vec(numbers, 0..4)
}

fn listed() -> impl Strategy<Value = Vec<message::Header>> {
    let one = (prop::sample::select(CALLS), number()).prop_map(|(to, number)| {
        urf::types::message::testing::header(number.get(), message::Type::Personal, "", to, "", NOW)
    });
    prop::collection::vec(one, 0..6)
}

fn names(numbered: &[message::Numbered], h: &message::Header) -> bool {
    numbered
        .iter()
        .any(|n| n.area == h.area() && n.spans.iter().any(|span| span.contains(h.number)))
}

type Sequences = BTreeMap<Name, BTreeSet<message::Id>>;

fn todo() -> Name {
    "todo".parse().unwrap()
}

fn sequences() -> impl Strategy<Value = Sequences> {
    let members = || prop::collection::btree_set((1u32..26).prop_map(message::Id), 0..24);
    (members(), members())
        .prop_map(|(seen, others)| BTreeMap::from([(Name::seen(), seen), (todo(), others)]))
}

fn mail() -> impl Strategy<Value = (Vec<message::Header>, Sequences)> {
    (headers(), sequences())
}

fn mark(store: &Handle, call: &str, name: &Name, which: &Selection) {
    let scope = Scope {
        operator: station::Callsign::of(call).unwrap(),
        sysop: true,
        now: NOW,
        killed: false,
    };
    store.mark_sequence(name, which, SequenceMark::Add, &scope).unwrap();
}

fn mark_all(store: &Handle, call: &str, sequences: &Sequences) {
    for (name, members) in sequences {
        let members =
            store.all_headers().unwrap().into_iter().filter(|h| members.contains(&h.id)).collect();
        mark(store, call, name, &Selection::Listed(members));
        mark(store, "KZ2X", name, &Selection::All);
    }
}

fn is_member(sequences: &Sequences, name: &Name, id: message::Id) -> bool {
    sequences.get(name).is_some_and(|members| members.contains(&id))
}

fn leaf() -> impl Strategy<Value = Selection> {
    prop_oneof![
        Just(Selection::All),
        Just(Selection::New),
        prop::sample::select(vec!["seen", "todo", "done"])
            .prop_map(|name| Selection::Sequence(name.parse().unwrap())),
        Just(Selection::Mine),
        numbered(CALLS).prop_map(Selection::Numbered),
        area(CALLS).prop_map(Selection::Area),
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
            NOW.to_zoned_datetime(jiff::tz::TimeZone::UTC).date() + jiff::Span::new().days(days)
        )),
        listed().prop_map(Selection::Listed),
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

fn scope(killed: bool) -> Scope {
    Scope { operator: station::Callsign::of("N7LEM").unwrap(), sysop: false, now: NOW, killed }
}

fn stored(all: &[message::Header], sequences: &Sequences) -> Handle {
    let messages =
        Handle::open(std::path::Path::new(":memory:"), &urf::types::station::testing::id("N7LEM"))
            .unwrap();
    let partner = station::Id::try_from("W1AW").unwrap();
    for h in all {
        let new = message::New {
            msg_type: h.msg_type,
            from: h.from.clone(),
            dst: h.dst.clone(),
            created: h.created,
            ..Default::default()
        };
        let id = messages.create_message(new, "").unwrap();
        assert_eq!(id, h.id);
        assert_eq!(messages.get_header(id).unwrap().unwrap().name(), h.name());
    }
    mark_all(&messages, "N7LEM", sequences);
    for h in all {
        let id = h.id;
        if let Some(read_at) = h.read_at {
            messages.mark_read(id, read_at).unwrap();
        }
        if let Some(forwarded_at) = h.forwarded_at {
            messages.enqueue_for_remotes(id, vec![partner], forwarded_at).unwrap();
            messages.confirm_sent(id, &partner, forwarded_at).unwrap();
        }
        if h.delivered {
            messages.mark_delivered(id).unwrap();
        }
        if h.held {
            messages.hold_message(id).unwrap();
        }
        if h.killed {
            messages.kill_message(id).unwrap();
        }
    }
    messages
}

struct Case {
    scope: Scope,
    messages: Handle,
    all: Vec<message::Header>,
    sequences: Sequences,
}

impl Case {
    fn new((all, sequences): (Vec<message::Header>, Sequences), killed: bool) -> Self {
        Self { scope: scope(killed), messages: stored(&all, &sequences), all, sequences }
    }

    fn picked(&self, which: &Selection) -> Vec<message::Id> {
        self.messages.select(which, &self.scope).unwrap().into_iter().map(|h| h.id).collect()
    }

    fn universe(&self) -> Vec<message::Id> {
        self.all.iter().filter(|h| self.shown(h)).map(|h| h.id).collect()
    }

    fn shown(&self, h: &message::Header) -> bool {
        h.killed == self.scope.killed && h.readable_by(&self.scope.operator, self.scope.sysop)
    }

    fn admits(&self, which: &Selection, h: &message::Header) -> bool {
        let now = self.scope.now;
        match which {
            Selection::All => true,
            Selection::New => !is_member(&self.sequences, &Name::seen(), h.id),
            Selection::Sequence(name) => is_member(&self.sequences, name, h.id),
            Selection::Mine => h.dst.names(self.scope.operator.as_str()),
            Selection::Numbered(numbered) => names(numbered, h),
            Selection::Area(area) => h.area() == *area,
            Selection::Listed(listed) => listed.iter().any(|l| l.name() == h.name()),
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
                h.created >= date.to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap().timestamp()
            }
            Selection::And(a, b) => self.admits(a, h) && self.admits(b, h),
            Selection::Or(a, b) => self.admits(a, h) || self.admits(b, h),
            Selection::Not(a) => !self.admits(a, h),
            Selection::Reversed(a) => self.admits(a, h),
            Selection::Last(..) => unreachable!("a last-of selection is not a filter"),
        }
    }

    fn naive(&self, which: &Selection) -> Vec<message::Id> {
        let mut ids: Vec<message::Id> = self
            .all
            .iter()
            .filter(|h| self.shown(h) && self.admits(which, h))
            .map(|h| h.id)
            .collect();
        if reversed(which) {
            ids.reverse();
        }
        ids
    }
}

fn reversed(which: &Selection) -> bool {
    match which {
        Selection::Reversed(a) => !reversed(a),
        Selection::And(a, _) => reversed(a),
        _ => false,
    }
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

#[test]
fn a_selection_picks_what_a_naive_filter_over_each_header_admits() {
    runner()
        .run(&(boolean(), mail(), any::<bool>()), |(which, all, killed)| {
            let case = Case::new(all, killed);
            prop_assert_eq!(case.picked(&which), case.naive(&which), "{}", which);
            Ok(())
        })
        .unwrap();
}

#[test]
fn and_is_intersection_in_the_order_of_its_first_selection() {
    runner()
        .run(&(any_selection(), any_selection(), mail(), any::<bool>()), |(a, b, all, killed)| {
            let case = Case::new(all, killed);
            let of_b = case.picked(&b);
            let expected: Vec<message::Id> =
                case.picked(&a).into_iter().filter(|id| of_b.contains(id)).collect();
            prop_assert_eq!(case.picked(&and(&a, &b)), expected);
            prop_assert_eq!(sorted(case.picked(&and(&a, &b))), sorted(case.picked(&and(&b, &a))));
            prop_assert_eq!(case.picked(&and(&a, &Selection::All)), case.picked(&a));
            prop_assert_eq!(case.picked(&and(&a, &not(&a))), Vec::<message::Id>::new());
            Ok(())
        })
        .unwrap();
}

#[test]
fn or_is_union_in_id_order_and_commutes() {
    runner()
        .run(&(any_selection(), any_selection(), mail(), any::<bool>()), |(a, b, all, killed)| {
            let case = Case::new(all, killed);
            let (of_a, of_b) = (case.picked(&a), case.picked(&b));
            let expected: Vec<message::Id> = case
                .all
                .iter()
                .map(|h| h.id)
                .filter(|id| of_a.contains(id) || of_b.contains(id))
                .collect();
            prop_assert_eq!(case.picked(&or(&a, &b)), expected);
            prop_assert_eq!(case.picked(&or(&a, &b)), case.picked(&or(&b, &a)));
            prop_assert_eq!(case.picked(&or(&a, &not(&a))), case.universe());
            prop_assert_eq!(case.picked(&not(&and(&a, &b))), case.picked(&or(&not(&a), &not(&b))));
            prop_assert_eq!(
                case.picked(&not(&or(&a, &b))),
                sorted(case.picked(&and(&not(&a), &not(&b))))
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn reversing_twice_and_negating_twice_change_nothing_but_order() {
    runner()
        .run(&(any_selection(), 0usize..8, mail(), any::<bool>()), |(a, n, all, killed)| {
            let case = Case::new(all, killed);
            let of_a = case.picked(&a);
            let mut backwards = of_a.clone();
            backwards.reverse();
            prop_assert_eq!(case.picked(&reverse(&a)), backwards);
            prop_assert_eq!(case.picked(&reverse(&reverse(&a))), of_a.clone());
            prop_assert_eq!(case.picked(&not(&not(&a))), sorted(of_a.clone()));
            let last = Selection::Last(n, Box::new(a.clone()));
            prop_assert_eq!(case.picked(&last), of_a[of_a.len().saturating_sub(n)..].to_vec());
            Ok(())
        })
        .unwrap();
}

const ODD_CALLS: &[&str] = &["N7LEM", "W1AW", "WX", "A@B", "SMTP:X@Y", "SMTP:nobody", "", "@B"];
const ODD_BBSS: &[&str] = &["GB7XYZ", "X@Y", "W1AW"];
const OPERATORS: &[&str] = &["N7LEM", "W1AW", "VK2DOT"];

fn odd_header() -> impl Strategy<Value = message::New> {
    let station =
        (prop::sample::select(ODD_CALLS), prop::option::of(prop::sample::select(ODD_BBSS)))
            .prop_map(|(to, at)| urf::types::message::testing::station(to, at.unwrap_or("")));
    let email = Just(message::Destination::Email("user@example.com".parse().unwrap()));
    let from = prop_oneof![
        prop::sample::select(ODD_CALLS).prop_map(message::Originator::from),
        Just(message::Originator::from("SMTP:john@example.com")),
    ];
    let moment = (-90i64..90).prop_map(|days| {
        NOW + jiff::SignedDuration::from_hours(24 * days) - jiff::SignedDuration::from_mins(1)
    });
    (
        prop::sample::select(vec![
            message::Type::Personal,
            message::Type::Bulletin,
            message::Type::Traffic,
        ]),
        from,
        prop_oneof![4 => station, 1 => email],
        moment,
    )
        .prop_map(|(msg_type, from, dst, created)| message::New {
            msg_type,
            from,
            dst,
            created,
            ..Default::default()
        })
}

fn odd_leaf() -> impl Strategy<Value = Selection> {
    prop_oneof![
        3 => leaf(),
        1 => prop::sample::select(ODD_CALLS).prop_map(|c| Selection::From(c.into())),
        1 => prop::sample::select(ODD_CALLS).prop_map(|c| Selection::To(c.into())),
        1 => prop::sample::select(ODD_BBSS).prop_map(|b| Selection::At(message::At::new(b).unwrap())),
        1 => prop::sample::select(ODD_CALLS).prop_map(|c| Selection::Bulletins(Some(c.into()))),
        1 => numbered(ODD_CALLS).prop_map(Selection::Numbered),
        1 => area(ODD_CALLS).prop_map(Selection::Area),
    ]
}

fn odd_selection() -> impl Strategy<Value = Selection> {
    odd_leaf().prop_recursive(4, 24, 2, |inner| {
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

struct Reader {
    operator: station::Callsign,
    sysop: bool,
    sequences: Sequences,
}

fn reference(reader: &Reader, which: &Selection, stored: &[message::Header]) -> Vec<message::Id> {
    let shown: Vec<message::Header> = stored
        .iter()
        .filter(|h| h.killed == which.killed() && h.readable_by(&reader.operator, reader.sysop))
        .cloned()
        .collect();
    evaluate(reader, which, &shown).into_iter().map(|h| h.id).collect()
}

fn evaluate(reader: &Reader, which: &Selection, all: &[message::Header]) -> Vec<message::Header> {
    let keep = |f: &dyn Fn(&message::Header) -> bool| -> Vec<message::Header> {
        all.iter().filter(|h| f(h)).cloned().collect()
    };
    let ids = |of: &Selection| -> Vec<message::Id> {
        evaluate(reader, of, all).into_iter().map(|h| h.id).collect()
    };
    let now = NOW;
    match which {
        Selection::All => all.to_vec(),
        Selection::New => keep(&|h| !is_member(&reader.sequences, &Name::seen(), h.id)),
        Selection::Sequence(name) => keep(&|h| is_member(&reader.sequences, name, h.id)),
        Selection::Mine => keep(&|h| h.dst.names(reader.operator.as_str())),
        Selection::Numbered(numbered) => keep(&|h| names(numbered, h)),
        Selection::Area(area) => keep(&|h| h.area() == *area),
        Selection::From(call) => keep(&|h| h.from.is(call)),
        Selection::To(call) => keep(&|h| h.dst.names(call)),
        Selection::At(bbs) => keep(
            &|h| matches!(&h.dst, message::Destination::Station { at: Some(at), .. } if at.is_named(bbs)),
        ),
        Selection::Kind(kind) => keep(&|h| h.msg_type == *kind),
        Selection::Status(status) => keep(&|h| h.status() == *status),
        Selection::Bulletins(category) => keep(&|h| {
            h.msg_type == message::Type::Bulletin
                && category.as_ref().is_none_or(|category| h.dst.names(category))
        }),
        Selection::OlderThan(days) => {
            let before = now - jiff::SignedDuration::from_hours(24 * i64::from(*days));
            keep(&|h| h.created < before)
        }
        Selection::Since(date) => {
            let from = date.to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap().timestamp();
            keep(&|h| h.created >= from)
        }
        Selection::Last(n, of) => {
            let mut picked = evaluate(reader, of, all);
            picked.drain(..picked.len().saturating_sub(*n));
            picked
        }
        Selection::And(a, b) => {
            let b = ids(b);
            evaluate(reader, a, all).into_iter().filter(|h| b.contains(&h.id)).collect()
        }
        Selection::Or(a, b) => {
            let (a, b) = (ids(a), ids(b));
            keep(&|h| a.contains(&h.id) || b.contains(&h.id))
        }
        Selection::Not(a) => {
            let a = ids(a);
            keep(&|h| !a.contains(&h.id))
        }
        Selection::Reversed(of) => {
            let mut picked = evaluate(reader, of, all);
            picked.reverse();
            picked
        }
        Selection::Listed(headers) => keep(&|h| headers.iter().any(|l| l.name() == h.name())),
    }
}

#[test]
fn the_bbs_selects_in_the_store_what_a_reference_evaluator_picks_from_the_headers_it_reads() {
    let messages = (prop::collection::vec((odd_header(), any::<[bool; 5]>()), 0..24), sequences());
    let reader = (prop::sample::select(OPERATORS), any::<bool>());
    let (commands, _unattended) = tokio::sync::mpsc::channel(1);
    let forward = messagesd_client::forward::Handle::new(commands);
    runner()
        .run(
            &(odd_selection(), messages, reader),
            |(which, (written, sequences), (call, sysop))| {
                let Served { client, stores } = served();
                let store = stores.messages;
                let bbs = Bbs::new(
                    station::Callsign::of(call).unwrap(),
                    sysop,
                    Mail {
                        messages: client.messages,
                        profiles: userd::test_util::served().client.profiles,
                        forward: forward.clone(),
                        config: tests_support::bbs_config(),
                        clock: Clock::fixed(NOW),
                    },
                );
                let partner = station::Id::try_from("W1AW").unwrap();
                let written: Vec<(message::Id, [bool; 5])> = written
                    .into_iter()
                    .map(|(new, status)| (store.create_message(new, "").unwrap(), status))
                    .collect();
                mark_all(&store, call, &sequences);
                for (id, [read, forwarded, delivered, held, killed]) in written {
                    if read {
                        store.mark_read(id, NOW).unwrap();
                    }
                    if forwarded {
                        store.enqueue_for_remotes(id, vec![partner], NOW).unwrap();
                        store.confirm_sent(id, &partner, NOW).unwrap();
                    }
                    if delivered {
                        store.mark_delivered(id).unwrap();
                    }
                    if held {
                        store.hold_message(id).unwrap();
                    }
                    if killed {
                        store.kill_message(id).unwrap();
                    }
                }
                let reader =
                    Reader { operator: station::Callsign::of(call).unwrap(), sysop, sequences };
                let expected = reference(&reader, &which, &store.all_headers().unwrap());
                let selected: Vec<message::Id> =
                    bbs.select(&which).unwrap().into_iter().map(|h| h.id).collect();
                prop_assert_eq!(selected, expected, "{}", which);
                Ok(())
            },
        )
        .unwrap();
}
