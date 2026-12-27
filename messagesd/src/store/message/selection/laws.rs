// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};

use bstr::BString;
use jiff::Timestamp;
use messagesd_client::message::{AreaCounts, Requester, Scope, SequenceMark};
use urf::station;
use urf_mail::message;
use urf_mail::message::testing::{originator, recipient, sender};

use crate::store::message::{Handle, permission};
use crate::test_util::{Served, served};
use message::Selection;
use message::sequence::Name;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use userd_client::auth::{Role, Roles};

const NOW: Timestamp = urf_mail::message::testing::NOW;

const CALLS: &[&[u8]] = &[b"N7LEM", b"W1AW", b"VK2DOT", b"WX", b"ALL", b"M\xDCLLER"];
const BBSS: &[&[u8]] = &[b"GB7XYZ", b"W1AW", b"VK2DOT", b"M\xDCNCHEN"];

fn header() -> impl Strategy<Value = message::Header> {
    let station = (prop::sample::select(CALLS), prop::option::of(prop::sample::select(BBSS)))
        .prop_map(|(to, at)| urf_mail::message::testing::station(to, at.unwrap_or_default()));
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
                readable_at: (!flags.1).then_some(created),
                done: flags.2,
                ..urf_mail::message::testing::header(0, msg_type, from, "K1ABC", "", created)
            }
        })
}

#[derive(Debug, Clone)]
struct Stored {
    header: message::Header,
    places: Vec<message::Name>,
}

fn messages() -> impl Strategy<Value = Vec<Stored>> {
    prop::collection::vec(header(), 0..24).prop_map(|headers| {
        let mut given: BTreeMap<BString, u32> = BTreeMap::new();
        headers
            .into_iter()
            .enumerate()
            .map(|(n, h)| {
                let places = message::areas_of(&h.from, &h.dst)
                    .into_iter()
                    .map(|area| {
                        let number = given.entry(area.path()).or_insert(0);
                        *number += 1;
                        message::Name { area, number: message::Number::new(*number).unwrap() }
                    })
                    .collect();
                let id = message::Id(u32::try_from(n).unwrap() + 1);
                Stored { header: message::Header { id, ..h }, places }
            })
            .collect()
    })
}

#[derive(Debug, Clone)]
struct Shown {
    header: message::Header,
    listed_as: message::Name,
    places: Vec<message::Name>,
}

fn shown(stored: &[Stored], which: &Selection, requester: &Requester, killed: bool) -> Vec<Shown> {
    let open = |place: &&message::Name| match place.area.owner() {
        None => true,
        Some(owner) => match requester {
            Requester::User(operator) | Requester::Handler(operator) => owner == operator.as_str(),
            Requester::Sysop(_) | Requester::Station => true,
            Requester::Anonymous => false,
        },
    };
    stored
        .iter()
        .filter(|m| m.header.killed == killed && permission::may_read(requester, &m.header))
        .filter_map(|m| {
            let places: Vec<message::Name> = m.places.iter().filter(open).cloned().collect();
            let listed_as =
                places.iter().find(|place| mentions(which, place)).or(places.first())?.clone();
            Some(Shown { header: m.header.clone(), listed_as, places })
        })
        .collect()
}

fn mentions(which: &Selection, place: &message::Name) -> bool {
    match which {
        Selection::Area(area) => *area == place.area,
        Selection::Numbered(numbered) => names(numbered, place),
        Selection::Listed(listed) => listed.iter().any(|entry| entry.name == *place),
        Selection::And(a, b) | Selection::Or(a, b) => mentions(a, place) || mentions(b, place),
        Selection::Last(_, of) | Selection::Reversed(of) => mentions(of, place),
        _ => false,
    }
}

fn number() -> impl Strategy<Value = message::Number> {
    (1u32..10).prop_map(|n| message::Number::new(n).unwrap())
}

fn area(calls: &'static [&'static [u8]]) -> impl Strategy<Value = message::Area> {
    let sent_or_not = prop::sample::select(vec!["", "/SENT"]);
    (prop::sample::select(calls), sent_or_not)
        .prop_filter_map("no area has that name", |(call, under)| {
            message::Area::parse([b"/", call, under.as_bytes()].concat()).ok()
        })
}

fn numbered(calls: &'static [&'static [u8]]) -> impl Strategy<Value = Vec<message::Numbered>> {
    let span =
        (number(), number()).prop_map(|(a, b)| message::Span::new(a.min(b), a.max(b)).unwrap());
    let numbers = (area(calls), prop::collection::vec(span, 0..4))
        .prop_map(|(area, spans)| message::Numbered { area, spans });
    prop::collection::vec(numbers, 0..4)
}

fn listed() -> impl Strategy<Value = Vec<message::Entry>> {
    let one = (area(CALLS), number()).prop_map(|(area, number)| message::Entry {
        name: message::Name { area, number },
        header: urf_mail::message::testing::header(
            1,
            message::Type::Personal,
            "N7LEM",
            "K1ABC",
            "",
            NOW,
        ),
    });
    prop::collection::vec(one, 0..6)
}

fn names(numbered: &[message::Numbered], place: &message::Name) -> bool {
    numbered
        .iter()
        .any(|n| n.area == place.area && n.spans.iter().any(|span| span.contains(place.number)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Marked {
    ToAddressee,
    Sent,
    Filed,
}

impl From<&message::Area> for Marked {
    fn from(area: &message::Area) -> Self {
        match area.levels().nth(1) {
            None => Self::ToAddressee,
            Some(level) if level == "SENT" => Self::Sent,
            Some(_) => Self::Filed,
        }
    }
}

type Sequences = BTreeMap<Name, BTreeSet<(message::Id, Marked)>>;

fn todo() -> Name {
    "todo".parse().unwrap()
}

fn sequences() -> impl Strategy<Value = Sequences> {
    let members = || {
        let member = (
            (1u32..26).prop_map(message::Id),
            prop::sample::select(vec![Marked::ToAddressee, Marked::Sent, Marked::Filed]),
        );
        prop::collection::btree_set(member, 0..36)
    };
    (members(), members())
        .prop_map(|(seen, others)| BTreeMap::from([(Name::seen(), seen), (todo(), others)]))
}

fn sequences_alike_in_every_area() -> impl Strategy<Value = Sequences> {
    let members = || {
        prop::collection::btree_set((1u32..26).prop_map(message::Id), 0..24).prop_map(|ids| {
            ids.into_iter().flat_map(|id| [(id, Marked::ToAddressee), (id, Marked::Sent)]).collect()
        })
    };
    (members(), members())
        .prop_map(|(seen, others)| BTreeMap::from([(Name::seen(), seen), (todo(), others)]))
}

fn mail() -> impl Strategy<Value = (Vec<Stored>, Sequences)> {
    (messages(), sequences())
}

fn mail_marked_alike() -> impl Strategy<Value = (Vec<Stored>, Sequences)> {
    (messages(), sequences_alike_in_every_area())
}

fn mark(store: &Handle, call: &str, name: &Name, which: &Selection) {
    let requester = Requester::Sysop(station::Callsign::of(call).unwrap());
    let scope = Scope { requester, killed: false };
    store.mark_sequence(name, which, SequenceMark::Add, &scope, NOW).unwrap();
}

fn mark_all(store: &Handle, call: &str, sequences: &Sequences) {
    let places: Vec<(message::Id, message::Name)> = store
        .all_headers()
        .unwrap()
        .iter()
        .flat_map(|h| store.places(h.id).unwrap().into_iter().map(|place| (h.id, place)))
        .collect();
    for (name, members) in sequences {
        for kind in [Marked::ToAddressee, Marked::Sent, Marked::Filed] {
            let marked = places
                .iter()
                .filter(|(id, place)| {
                    Marked::from(&place.area) == kind && members.contains(&(*id, kind))
                })
                .map(|(_, place)| place.clone().into())
                .collect();
            mark(store, call, name, &Selection::Numbered(marked));
        }
        mark(store, "KZ2X", name, &Selection::All);
    }
}

fn is_member(sequences: &Sequences, name: &Name, m: &Shown) -> bool {
    let member = (m.header.id, Marked::from(&m.listed_as.area));
    sequences.get(name).is_some_and(|members| members.contains(&member))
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
        (0u32..26).prop_map(|id| Selection::Serial(message::Id(id))),
        prop::sample::select(CALLS).prop_map(|c| Selection::From(sender(c))),
        prop::sample::select(CALLS).prop_map(|c| Selection::To(recipient(c))),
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
            message::Status::Done,
        ])
        .prop_map(Selection::Status),
        prop::option::of(prop::sample::select(CALLS))
            .prop_map(|c| Selection::Bulletins(c.map(recipient))),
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
    Scope { requester: Requester::User(station::Callsign::of("N7LEM").unwrap()), killed }
}

fn stored(all: &[Stored], sequences: &Sequences) -> Handle {
    let messages =
        Handle::open(std::path::Path::new(":memory:"), &urf::station::testing::id("N7LEM"))
            .unwrap();
    let partner = "W1AW".parse::<station::Id>().unwrap();
    for Stored { header: h, places } in all {
        let new = message::New {
            msg_type: h.msg_type,
            from: h.from.clone(),
            dst: h.dst.clone(),
            bid: None,
            subject: h.subject.clone(),
            created: h.created,
            attachments: Vec::new(),
            held: false,
        };
        let id = messages.create_message(new, "").unwrap();
        assert_eq!(id, h.id);
        assert_eq!(messages.places(id).unwrap(), *places);
    }
    mark_all(&messages, "N7LEM", sequences);
    for Stored { header: h, .. } in all {
        let id = h.id;
        if let Some(read_at) = h.read_at {
            messages.mark_read(id, read_at).unwrap();
        }
        if let Some(forwarded_at) = h.forwarded_at {
            messages.enqueue_for_remotes(id, vec![partner], forwarded_at).unwrap();
            messages.confirm_sent(id, &partner, forwarded_at).unwrap();
        }
        if h.done {
            messages.mark_done(id).unwrap();
        }
        if h.held() {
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
    all: Vec<Stored>,
    sequences: Sequences,
}

impl Case {
    fn new((all, sequences): (Vec<Stored>, Sequences), killed: bool) -> Self {
        Self { scope: scope(killed), messages: stored(&all, &sequences), all, sequences }
    }

    fn picked(&self, which: &Selection) -> Vec<message::Id> {
        let entries = self.messages.select(which, &self.scope, NOW).unwrap();
        entries.into_iter().map(|entry| entry.header.id).collect()
    }

    fn listed(&self, which: &Selection) -> Vec<(message::Id, message::Name)> {
        let entries = self.messages.select(which, &self.scope, NOW).unwrap();
        entries.into_iter().map(|entry| (entry.header.id, entry.name)).collect()
    }

    fn universe(&self) -> Vec<message::Id> {
        self.shown(&Selection::All).into_iter().map(|m| m.header.id).collect()
    }

    fn shown(&self, which: &Selection) -> Vec<Shown> {
        shown(&self.all, which, &self.scope.requester, self.scope.killed)
    }

    fn admits(&self, which: &Selection, m: &Shown) -> bool {
        let now = NOW;
        let h = &m.header;
        match which {
            Selection::All => true,
            Selection::New => !is_member(&self.sequences, &Name::seen(), m),
            Selection::Sequence(name) => is_member(&self.sequences, name, m),
            Selection::Mine => h.dst.names("N7LEM"),
            Selection::Numbered(numbered) => m.places.iter().any(|p| names(numbered, p)),
            Selection::Area(area) => m.places.iter().any(|p| p.area == *area),
            Selection::Serial(id) => h.id == *id,
            Selection::Listed(listed) => listed.iter().any(|entry| m.places.contains(&entry.name)),
            Selection::From(call) => h.from.is(call.as_bstr()),
            Selection::To(call) => h.dst.names(call.as_bstr()),
            Selection::At(bbs) => matches!(
                &h.dst,
                message::Destination::Station { at: Some(at), .. } if at.is_named(bbs.as_bstr())
            ),
            Selection::Kind(kind) => h.msg_type == *kind,
            Selection::Status(status) => h.status() == *status,
            Selection::Bulletins(category) => {
                h.msg_type == message::Type::Bulletin
                    && category.as_ref().is_none_or(|c| h.dst.names(c.as_bstr()))
            }
            Selection::OlderThan(days) => {
                h.created < now - jiff::SignedDuration::from_hours(24 * i64::from(*days))
            }
            Selection::Since(date) => {
                h.created >= date.to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap().timestamp()
            }
            Selection::And(a, b) => self.admits(a, m) && self.admits(b, m),
            Selection::Or(a, b) => self.admits(a, m) || self.admits(b, m),
            Selection::Not(a) => !self.admits(a, m),
            Selection::Reversed(a) => self.admits(a, m),
            Selection::Last(..) => unreachable!("a last-of selection is not a filter"),
        }
    }

    fn naive(&self, which: &Selection) -> Vec<(message::Id, message::Name)> {
        let mut listed: Vec<(message::Id, message::Name)> = self
            .shown(which)
            .into_iter()
            .filter(|m| self.admits(which, m))
            .map(|m| (m.header.id, m.listed_as))
            .collect();
        if reversed(which) {
            listed.reverse();
        }
        listed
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
            prop_assert_eq!(case.listed(&which), case.naive(&which), "{:?}", which);
            Ok(())
        })
        .unwrap();
}

#[test]
fn and_is_intersection_in_the_order_of_its_first_selection() {
    runner()
        .run(
            &(any_selection(), any_selection(), mail_marked_alike(), any::<bool>()),
            |(a, b, all, killed)| {
                let case = Case::new(all, killed);
                let of_b = case.picked(&b);
                let expected: Vec<message::Id> =
                    case.picked(&a).into_iter().filter(|id| of_b.contains(id)).collect();
                prop_assert_eq!(case.picked(&and(&a, &b)), expected);
                prop_assert_eq!(
                    sorted(case.picked(&and(&a, &b))),
                    sorted(case.picked(&and(&b, &a)))
                );
                prop_assert_eq!(case.picked(&and(&a, &Selection::All)), case.picked(&a));
                prop_assert_eq!(case.picked(&and(&a, &not(&a))), Vec::<message::Id>::new());
                Ok(())
            },
        )
        .unwrap();
}

#[test]
fn or_is_union_in_id_order_and_commutes() {
    runner()
        .run(
            &(any_selection(), any_selection(), mail_marked_alike(), any::<bool>()),
            |(a, b, all, killed)| {
                let case = Case::new(all, killed);
                let (of_a, of_b) = (case.picked(&a), case.picked(&b));
                let expected: Vec<message::Id> = case
                    .all
                    .iter()
                    .map(|m| m.header.id)
                    .filter(|id| of_a.contains(id) || of_b.contains(id))
                    .collect();
                prop_assert_eq!(case.picked(&or(&a, &b)), expected);
                prop_assert_eq!(case.picked(&or(&a, &b)), case.picked(&or(&b, &a)));
                prop_assert_eq!(case.picked(&or(&a, &not(&a))), case.universe());
                prop_assert_eq!(
                    case.picked(&not(&and(&a, &b))),
                    case.picked(&or(&not(&a), &not(&b)))
                );
                prop_assert_eq!(
                    case.picked(&not(&or(&a, &b))),
                    sorted(case.picked(&and(&not(&a), &not(&b))))
                );
                Ok(())
            },
        )
        .unwrap();
}

#[test]
fn reversing_twice_and_negating_twice_change_nothing_but_order() {
    runner()
        .run(
            &(any_selection(), 0usize..8, mail_marked_alike(), any::<bool>()),
            |(a, n, all, killed)| {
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
            },
        )
        .unwrap();
}

const ODD_CALLS: &[&[u8]] = &[
    b"N7LEM",
    b"W1AW",
    b"WX",
    b"A@B",
    b"SMTP:X@Y",
    b"SMTP:nobody",
    b"@B",
    b"W1AW/4",
    b"\xDC@B",
    b"\xFF",
];
const ODD_BBSS: &[&[u8]] = &[b"GB7XYZ", b"X@Y", b"W1AW", b"X@\xDC"];
const OPERATORS: &[&str] = &["N7LEM", "W1AW", "VK2DOT"];

fn odd_header() -> impl Strategy<Value = message::New> {
    let station =
        (prop::sample::select(ODD_CALLS), prop::option::of(prop::sample::select(ODD_BBSS)))
            .prop_map(|(to, at)| urf_mail::message::testing::station(to, at.unwrap_or_default()));
    let email = Just(message::Destination::Email("user@example.com".parse().unwrap()));
    let from = prop_oneof![
        prop::sample::select(ODD_CALLS).prop_map(originator),
        Just(originator("SMTP:john@example.com")),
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
            bid: None,
            subject: message::Subject::default(),
            created,
            attachments: Vec::new(),
            held: false,
        })
}

fn odd_leaf() -> impl Strategy<Value = Selection> {
    prop_oneof![
        3 => leaf(),
        1 => prop::sample::select(ODD_CALLS).prop_map(|c| Selection::From(sender(c))),
        1 => prop::sample::select(ODD_CALLS).prop_map(|c| Selection::To(recipient(c))),
        1 => prop::sample::select(ODD_BBSS).prop_map(|b| Selection::At(message::At::new(b).unwrap())),
        1 => prop::sample::select(ODD_CALLS).prop_map(|c| Selection::Bulletins(Some(recipient(c)))),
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

#[derive(Debug, Clone, Copy)]
enum Filing {
    Nowhere,
    Filed(&'static str),
    Moved(&'static str),
}

fn filing() -> impl Strategy<Value = Filing> {
    let user = || prop::sample::select(OPERATORS);
    prop_oneof![
        2 => Just(Filing::Nowhere),
        1 => user().prop_map(Filing::Filed),
        1 => user().prop_map(Filing::Moved),
    ]
}

fn saved_by(user: &str) -> message::Area {
    urf_mail::message::testing::area(format!("{user}/SAVED"))
}

fn file(store: &Handle, id: message::Id, filing: Filing) {
    let places = store.places(id).unwrap();
    let theirs = |user: &str| {
        let user = station::Callsign::of(user).unwrap();
        places.iter().filter(|place| place.area.is_of(&user)).cloned().collect::<Vec<_>>()
    };
    let _refused_or_filed = match filing {
        Filing::Nowhere => Ok(Vec::new()),
        Filing::Filed(user) => {
            let first: Vec<message::Name> = places.iter().take(1).cloned().collect();
            store.file(&first, &saved_by(user), Requester::Station)
        }
        Filing::Moved(user) => store.move_to(&theirs(user), &saved_by(user), Requester::Station),
    };
}

struct Reader {
    call: &'static str,
    requester: Requester,
    sequences: Sequences,
}

fn reference(
    reader: &Reader,
    which: &Selection,
    stored: &[Stored],
) -> Vec<(message::Id, message::Name)> {
    let shown = shown(stored, which, &reader.requester, which.killed());
    let picked = evaluate(reader, which, &shown);
    picked.into_iter().map(|m| (m.header.id, m.listed_as)).collect()
}

fn evaluate(reader: &Reader, which: &Selection, all: &[Shown]) -> Vec<Shown> {
    let keep_shown = |f: &dyn Fn(&Shown) -> bool| -> Vec<Shown> {
        all.iter().filter(|m| f(m)).cloned().collect()
    };
    let keep = |f: &dyn Fn(&message::Header) -> bool| keep_shown(&|m| f(&m.header));
    let ids = |of: &Selection| -> Vec<message::Id> {
        evaluate(reader, of, all).into_iter().map(|m| m.header.id).collect()
    };
    let now = NOW;
    match which {
        Selection::All => all.to_vec(),
        Selection::New => keep_shown(&|m| !is_member(&reader.sequences, &Name::seen(), m)),
        Selection::Sequence(name) => keep_shown(&|m| is_member(&reader.sequences, name, m)),
        Selection::Mine => keep(&|h| h.dst.names(reader.call)),
        Selection::Numbered(numbered) => {
            keep_shown(&|m| m.places.iter().any(|place| names(numbered, place)))
        }
        Selection::Area(area) => keep_shown(&|m| m.places.iter().any(|p| p.area == *area)),
        Selection::Serial(id) => keep(&|h| h.id == *id),
        Selection::From(call) => keep(&|h| h.from.is(call.as_bstr())),
        Selection::To(call) => keep(&|h| h.dst.names(call.as_bstr())),
        Selection::At(bbs) => keep(
            &|h| matches!(&h.dst, message::Destination::Station { at: Some(at), .. } if at.is_named(bbs.as_bstr())),
        ),
        Selection::Kind(kind) => keep(&|h| h.msg_type == *kind),
        Selection::Status(status) => keep(&|h| h.status() == *status),
        Selection::Bulletins(category) => keep(&|h| {
            h.msg_type == message::Type::Bulletin
                && category.as_ref().is_none_or(|category| h.dst.names(category.as_bstr()))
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
            evaluate(reader, a, all).into_iter().filter(|m| b.contains(&m.header.id)).collect()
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
        Selection::Listed(entries) => {
            keep_shown(&|m| entries.iter().any(|entry| m.places.contains(&entry.name)))
        }
    }
}

fn made_areas_agree(
    store: &Handle,
    reader: &Reader,
    stored: &[Stored],
) -> Result<(), TestCaseError> {
    let area = saved_by(reader.call);
    let within = Selection::Area(area.clone());
    let new = Selection::And(Box::new(within.clone()), Box::new(Selection::New));
    let expected = AreaCounts {
        area,
        count: reference(reader, &within, stored).len(),
        new: reference(reader, &new, stored).len(),
    };
    let user = station::Callsign::of(reader.call).unwrap();
    prop_assert_eq!(store.made_areas(&user, reader.requester).unwrap(), [expected]);
    Ok(())
}

fn sent_listing_agrees(store: &Handle, call: &str, stored: &[Stored]) -> Result<(), TestCaseError> {
    let sender = station::Callsign::of(call).unwrap();
    let within = Selection::Area(message::Area::sent_by(&sender));
    let expected: Vec<(message::Id, message::Name)> =
        shown(stored, &within, &Requester::User(sender), false)
            .into_iter()
            .filter(|m| mentions(&within, &m.listed_as))
            .map(|m| (m.header.id, m.listed_as))
            .collect();
    let sent = store.list_sent(&sender, message::Id(0), stored.len()).unwrap();
    let sent: Vec<_> = sent.into_iter().map(|entry| (entry.header.id, entry.name)).collect();
    prop_assert_eq!(sent, expected);
    Ok(())
}

fn categories_agree(store: &Handle, stored: &[Stored]) -> Result<(), TestCaseError> {
    let mut expected: BTreeMap<BString, usize> = BTreeMap::new();
    for m in shown(stored, &Selection::All, &Requester::Anonymous, false) {
        if let Some(category) = m.header.category() {
            *expected.entry(category.as_bstr().to_owned()).or_default() += 1;
        }
    }
    let categories = store.categories(None).unwrap();
    let counts: BTreeMap<BString, usize> =
        categories.into_iter().map(|c| (c.name.as_bstr().to_owned(), c.count)).collect();
    prop_assert_eq!(counts, expected);
    Ok(())
}

#[test]
fn a_listing_has_what_a_reference_evaluator_picks_from_the_headers_it_reads() {
    let written = (odd_header(), any::<[bool; 5]>(), filing());
    let messages = (prop::collection::vec(written, 0..24), sequences());
    let reader = (
        prop::sample::select(OPERATORS),
        prop::sample::select(vec![None, Some(Role::TrafficHandler), Some(Role::Sysop)]),
    );
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let _entered = runtime.enter();
    runner()
        .run(&(odd_selection(), messages, reader), |(which, (written, sequences), (call, role))| {
            let Served { client, stores } = served();
            let store = stores.messages;
            let roles: Roles = role.into_iter().collect();
            let requester = Requester::logged_in(station::Callsign::of(call).unwrap(), roles);
            let partner = "W1AW".parse::<station::Id>().unwrap();
            for user in OPERATORS {
                let saved = saved_by(user).try_into().unwrap();
                store.make_area(&saved, Requester::Station).unwrap();
            }
            let written: Vec<(message::Id, [bool; 5])> = written
                .into_iter()
                .map(|(new, status, filing)| {
                    let id = store.create_message(new, "").unwrap();
                    file(&store, id, filing);
                    (id, status)
                })
                .collect();
            mark_all(&store, call, &sequences);
            for (id, [read, forwarded, done, held, killed]) in written {
                if read {
                    store.mark_read(id, NOW).unwrap();
                }
                if forwarded {
                    store.enqueue_for_remotes(id, vec![partner], NOW).unwrap();
                    store.confirm_sent(id, &partner, NOW).unwrap();
                }
                if done {
                    store.mark_done(id).unwrap();
                }
                if held {
                    store.hold_message(id).unwrap();
                }
                if killed {
                    store.kill_message(id).unwrap();
                }
            }
            let reader = Reader { call, requester, sequences };
            let stored: Vec<Stored> = store
                .all_headers()
                .unwrap()
                .into_iter()
                .map(|header| Stored { places: store.places(header.id).unwrap(), header })
                .collect();
            made_areas_agree(&store, &reader, &stored)?;
            sent_listing_agrees(&store, call, &stored)?;
            categories_agree(&store, &stored)?;
            let expected = reference(&reader, &which, &stored);
            let scope = Scope { requester, killed: which.killed() };
            let selected: Vec<(message::Id, message::Name)> = runtime
                .block_on(client.messages.select(&which, &scope))
                .unwrap()
                .into_iter()
                .map(|entry| (entry.header.id, entry.name))
                .collect();
            prop_assert_eq!(selected, expected, "{:?}", which);
            Ok(())
        })
        .unwrap();
}
