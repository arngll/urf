// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};

use bstr::BString;
use jiff::{SignedDuration, Timestamp};
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;
use urf::station;
use urf_mail::message::{self, testing};
use urf_mail::octets;
use urf_store::error::StoreError;

use super::super::Handle;
use crate::store::Error;
use messagesd_client::Refusal;
use messagesd_client::message::{LIST_LIMIT, Requester};

const TOS: [&[u8]; 5] = [b"N7LEM", b"VK2DOT", b"WX", b"ALL", b"M\xDCLLER"];
const ATS: [&[u8]; 3] = [b"", b"N0ARY.CA.USA", b"M\xDCNCHEN.DEU"];
const BIDS: [&[u8]; 5] = [b"2_N7LEM", b"3_N7LEM", b"W1AW-B", b"X1", b"X\xFF"];
const REMOTES: [&str; 3] = ["N0ARY", "W1AW-2", "VK2DOT"];
const IDS: u32 = 12;

#[derive(Debug, Clone)]
enum Op {
    Create { new: message::New, body: String },
    Kill(u32),
    Unkill(u32),
    KillByIds(Vec<u32>),
    Hold(u32),
    Unhold(u32, Timestamp),
    MarkRead(u32, Timestamp),
    MarkUnread(u32),
    MarkDone(u32),
    Route(u32, Vec<usize>, Timestamp),
    Enqueue(u32, Vec<usize>, Timestamp),
    ConfirmSent(u32, usize, Timestamp),
    UnrouteUnsent,
    Housekeeping(SignedDuration, Timestamp),
    SetNextId(u32),
    Reopen,
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome<T> {
    Done(T),
    DuplicateBid(message::Bid),
    NotFound(u32),
    NextIdTaken { wanted: u32, max: u32 },
    Refused,
}

fn outcome<T>(result: Result<T, impl Into<Error>>) -> Outcome<T> {
    match result.map_err(Into::into) {
        Ok(value) => Outcome::Done(value),
        Err(Error::Refused(Refusal::DuplicateBid(bid))) => Outcome::DuplicateBid(bid),
        Err(Error::Refused(Refusal::NotFound(id))) => Outcome::NotFound(id.0),
        Err(Error::Refused(Refusal::NextIdTaken { wanted, max })) => {
            Outcome::NextIdTaken { wanted: wanted.0, max: max.0 }
        }
        Err(_) => Outcome::Refused,
    }
}

fn timestamp() -> impl Strategy<Value = Timestamp> {
    (1_600_000_000i64..1_600_000_400, prop_oneof![Just(0i32), Just(500_000_000), 0..1_000_000_000])
        .prop_map(|(secs, nanos)| Timestamp::new(secs, nanos).unwrap())
}

fn new_message() -> impl Strategy<Value = message::New> {
    (
        prop_oneof![
            Just(message::Type::Personal),
            Just(message::Type::Bulletin),
            Just(message::Type::Traffic)
        ],
        0..TOS.len(),
        0..ATS.len(),
        proptest::option::of(0..BIDS.len()),
        proptest::collection::vec(any::<u8>(), 0..12),
        timestamp(),
        any::<bool>(),
    )
        .prop_map(|(msg_type, to, at, bid, subject, created, held)| message::New {
            msg_type,
            from: testing::originator("W1AW"),
            dst: message::Destination::Station {
                to: testing::recipient(TOS[to]),
                at: message::At::new(ATS[at]),
            },
            bid: bid.and_then(|bid| message::Bid::new(BIDS[bid])),
            subject: subject.into(),
            created,
            attachments: Vec::new(),
            held,
        })
}

fn op() -> impl Strategy<Value = Op> {
    let id = 1..=IDS;
    let remotes = proptest::collection::vec(0..REMOTES.len(), 0..3);
    prop_oneof![
        6 => (new_message(), ".{0,24}").prop_map(|(new, body)| Op::Create { new, body }),
        2 => id.clone().prop_map(Op::Kill),
        1 => id.clone().prop_map(Op::Unkill),
        1 => proptest::collection::vec(id.clone(), 0..4).prop_map(Op::KillByIds),
        1 => id.clone().prop_map(Op::Hold),
        1 => (id.clone(), timestamp()).prop_map(|(id, at)| Op::Unhold(id, at)),
        2 => (id.clone(), timestamp()).prop_map(|(id, at)| Op::MarkRead(id, at)),
        1 => id.clone().prop_map(Op::MarkUnread),
        1 => id.clone().prop_map(Op::MarkDone),
        3 => (id.clone(), remotes.clone(), timestamp())
            .prop_map(|(id, remotes, at)| Op::Route(id, remotes, at)),
        1 => (id.clone(), remotes, timestamp())
            .prop_map(|(id, remotes, at)| Op::Enqueue(id, remotes, at)),
        3 => (id.clone(), 0..REMOTES.len(), timestamp())
            .prop_map(|(id, remote, at)| Op::ConfirmSent(id, remote, at)),
        1 => Just(Op::UnrouteUnsent),
        1 => (0i64..400, timestamp()).prop_map(|(age, now)| {
            Op::Housekeeping(SignedDuration::from_secs(age), now)
        }),
        1 => (1..=IDS + 4).prop_map(Op::SetNextId),
        2 => Just(Op::Reopen),
    ]
}

#[derive(Debug, Clone)]
struct Message {
    header: message::Header,
    places: Vec<message::Name>,
    body: String,
    routed: bool,
}

#[derive(Debug, Default)]
struct Model {
    messages: BTreeMap<u32, Message>,
    numbers: BTreeMap<BString, u32>,
    bids: BTreeMap<BString, Timestamp>,
    next: Option<u32>,
    queue: BTreeSet<(String, u32)>,
    past: u32,
}

fn remote(index: usize) -> station::Id {
    REMOTES[index].parse().unwrap()
}

impl Model {
    fn max_id(&self) -> u32 {
        self.messages.keys().next_back().copied().unwrap_or(0).max(self.past)
    }

    fn next_id(&self) -> u32 {
        self.next.unwrap_or_else(|| self.max_id() + 1)
    }

    fn change(&mut self, id: u32, f: impl FnOnce(&mut Message)) {
        if let Some(message) = self.messages.get_mut(&id) {
            f(message);
        }
    }

    fn mark(&mut self, id: u32, f: impl FnOnce(&mut Message)) -> Outcome<()> {
        match self.messages.get_mut(&id) {
            Some(message) => {
                f(message);
                Outcome::Done(())
            }
            None => Outcome::NotFound(id),
        }
    }

    fn create(&mut self, new: &message::New, body: &str) -> Outcome<u32> {
        let mut id = self.next_id();
        let bid = match &new.bid {
            Some(bid) if self.bids.contains_key(bid.as_bstr()) => {
                return Outcome::DuplicateBid(bid.clone());
            }
            Some(bid) => bid.clone(),
            None => {
                while self.bids.contains_key(&BString::from(format!("{id}_N7LEM"))) {
                    id += 1;
                }
                message::Bid::new(&format!("{id}_N7LEM")).unwrap()
            }
        };
        self.bids.insert(bid.as_bstr().to_owned(), new.created);
        let places = message::areas_of(&new.from, &new.dst)
            .into_iter()
            .map(|area| {
                let number = self.numbers.entry(area.path()).or_default();
                *number += 1;
                message::Name { area, number: message::Number::new(*number).unwrap() }
            })
            .collect();
        let header = message::Header {
            id: message::Id(id),
            msg_type: new.msg_type,
            from: new.from.clone(),
            dst: new.dst.clone(),
            bid,
            subject: new.subject.clone(),
            body_length: body.len(),
            created: new.created,
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            killed: false,
            readable_at: (!new.held).then_some(new.created),
            done: false,
        };
        self.messages.insert(id, Message { header, places, body: body.to_owned(), routed: false });
        self.next = Some(id + 1);
        Outcome::Done(id)
    }

    fn enqueue(&mut self, id: u32, remotes: &[usize]) -> bool {
        if !remotes.is_empty() && !self.messages.contains_key(&id) {
            return false;
        }
        for &r in remotes {
            self.queue.insert((remote(r).to_string(), id));
        }
        true
    }

    fn confirm(&mut self, id: u32, r: usize, now: Timestamp) {
        self.queue.remove(&(remote(r).to_string(), id));
        if self.queue.iter().any(|(_, queued)| *queued == id) {
            return;
        }
        self.change(id, |m| {
            let h = &mut m.header;
            if h.forwarded_at.is_none() && !h.killed && !h.done {
                h.forwarded_at = Some(now);
            }
        });
    }

    fn unroute_unsent(&mut self) -> Vec<message::Id> {
        let ids: Vec<u32> = self
            .messages
            .iter()
            .filter(|(_, m)| {
                m.routed && m.header.forwarded_at.is_none() && !m.header.killed && !m.header.done
            })
            .map(|(&id, _)| id)
            .collect();
        for &id in &ids {
            self.queue.retain(|(_, queued)| *queued != id);
            self.change(id, |m| m.routed = false);
        }
        ids.into_iter().map(message::Id).collect()
    }

    fn housekeeping(&mut self, max_age: SignedDuration, now: Timestamp) -> (Vec<u32>, usize) {
        let purged: Vec<u32> =
            self.messages.iter().filter(|(_, m)| m.header.killed).map(|(&id, _)| id).collect();
        for id in &purged {
            let removed = self.messages.remove(id).unwrap().header;
            if removed.done || removed.msg_type == message::Type::Traffic {
                self.past = self.past.max(*id);
            }
            self.queue.retain(|(_, queued)| queued != id);
        }
        let cutoff = now - max_age;
        let before = self.bids.len();
        self.bids.retain(|_, created| *created >= cutoff);
        (purged, before - self.bids.len())
    }

    fn set_next_id(&mut self, id: u32) -> Outcome<()> {
        let max = self.max_id();
        if id <= max {
            return Outcome::NextIdTaken { wanted: id, max };
        }
        self.next = Some(id);
        Outcome::Done(())
    }

    fn entries(&self, keep: impl Fn(&message::Header) -> bool) -> Vec<message::Entry> {
        self.messages
            .values()
            .filter(|m| keep(&m.header))
            .map(|m| message::Entry { name: m.places[0].clone(), header: m.header.clone() })
            .collect()
    }

    fn headers(&self, keep: impl Fn(&message::Header) -> bool) -> Vec<message::Header> {
        self.messages.values().map(|m| &m.header).filter(|h| keep(h)).cloned().collect()
    }
}

struct Subject {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    store: Handle,
}

impl Subject {
    fn open() -> Self {
        let dir = crate::store::tmpfs_dir();
        let path = dir.path().join("messages.db");
        let store = Handle::open(&path, &urf::station::testing::id("N7LEM")).unwrap();
        Self { _dir: dir, path, store }
    }

    fn reopen(&mut self) {
        self.store = Handle::open(&self.path, &urf::station::testing::id("N7LEM")).unwrap();
    }
}

fn apply(op: &Op, model: &mut Model, subject: &mut Subject) -> Result<(), TestCaseError> {
    let store = &subject.store;
    let id = |n: u32| message::Id(n);
    let remotes = |rs: &[usize]| rs.iter().map(|&r| remote(r)).collect::<Vec<_>>();
    match op {
        Op::Create { new, body } => {
            let got = outcome(store.create_message(new.clone(), body)).map_done(|id| id.0);
            prop_assert_eq!(got, model.create(new, body));
        }
        Op::Kill(n) => {
            let want = model.mark(*n, |m| m.header.killed = true);
            prop_assert_eq!(outcome(store.kill_message(id(*n))), want);
        }
        Op::Unkill(n) => {
            let want = model.mark(*n, |m| m.header.killed = false);
            prop_assert_eq!(outcome(store.unkill_message(id(*n))), want);
        }
        Op::KillByIds(ns) => {
            for n in ns {
                model.change(*n, |m| m.header.killed = true);
            }
            let ids: Vec<_> = ns.iter().map(|&n| id(n)).collect();
            prop_assert_eq!(
                outcome(store.kill_by_ids(&ids, Requester::Station)),
                Outcome::Done(())
            );
        }
        Op::Hold(n) => {
            let want = model.mark(*n, |m| m.header.readable_at = None);
            prop_assert_eq!(outcome(store.hold_message(id(*n))), want);
        }
        Op::Unhold(n, at) => {
            let want = model.mark(*n, |m| {
                m.header.readable_at.get_or_insert(*at);
            });
            prop_assert_eq!(outcome(store.unhold_message(id(*n), *at)), want);
        }
        Op::MarkRead(n, at) => {
            let want = model.mark(*n, |m| m.header.read_at = Some(*at));
            prop_assert_eq!(outcome(store.mark_read(id(*n), *at)), want);
        }
        Op::MarkUnread(n) => {
            let want = model.mark(*n, |m| m.header.read_at = None);
            prop_assert_eq!(outcome(store.mark_unread(id(*n))), want);
        }
        Op::MarkDone(n) => {
            let want = model.mark(*n, |m| m.header.done = true);
            prop_assert_eq!(outcome(store.mark_done(id(*n))), want);
        }
        Op::Route(n, rs, at) => {
            let want = if model.enqueue(*n, rs) {
                model.change(*n, |m| m.routed = true);
                Outcome::Done(())
            } else {
                Outcome::Refused
            };
            prop_assert_eq!(outcome(store.enqueue_and_mark_routed(id(*n), remotes(rs), *at)), want);
        }
        Op::Enqueue(n, rs, at) => {
            let want = if model.enqueue(*n, rs) { Outcome::Done(()) } else { Outcome::Refused };
            prop_assert_eq!(outcome(store.enqueue_for_remotes(id(*n), remotes(rs), *at)), want);
        }
        Op::ConfirmSent(n, r, at) => {
            model.confirm(*n, *r, *at);
            prop_assert_eq!(
                outcome(store.confirm_sent(id(*n), &remote(*r), *at)),
                Outcome::Done(())
            );
        }
        Op::UnrouteUnsent => {
            prop_assert_eq!(outcome(store.unroute_unsent()), Outcome::Done(model.unroute_unsent()));
        }
        Op::Housekeeping(age, now) => {
            let got = outcome(store.run_housekeeping(*age, *now)).map_done(|(mut purged, n)| {
                purged.sort();
                (purged.into_iter().map(|id| id.0).collect::<Vec<_>>(), n)
            });
            prop_assert_eq!(got, Outcome::Done(model.housekeeping(*age, *now)));
        }
        Op::SetNextId(n) => {
            prop_assert_eq!(outcome(store.set_next_id(id(*n))), model.set_next_id(*n));
        }
        Op::Reopen => {
            subject.reopen();
        }
    }
    Ok(())
}

impl<T> Outcome<T> {
    fn map_done<U>(self, f: impl FnOnce(T) -> U) -> Outcome<U> {
        match self {
            Self::Done(value) => Outcome::Done(f(value)),
            Self::DuplicateBid(bid) => Outcome::DuplicateBid(bid),
            Self::NotFound(id) => Outcome::NotFound(id),
            Self::NextIdTaken { wanted, max } => Outcome::NextIdTaken { wanted, max },
            Self::Refused => Outcome::Refused,
        }
    }
}

fn send_queue(store: &Handle) -> Result<BTreeSet<(String, u32)>, StoreError> {
    store.db.read(|conn| {
        let mut stmt = conn.prepare_cached("SELECT remote_id, msg_id FROM send_queue")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
}

fn agree(model: &Model, store: &Handle) -> Result<(), TestCaseError> {
    prop_assert_eq!(store.all_headers().unwrap(), model.headers(|_| true));
    prop_assert_eq!(store.next_id().unwrap(), message::Id(model.next_id()));
    prop_assert_eq!(
        store.message_count().unwrap(),
        model.messages.values().filter(|m| !m.header.killed).count()
    );
    for bid in BIDS.iter().copied().map(BString::from).chain(model.bids.keys().cloned()) {
        prop_assert_eq!(
            store.has_bid(&message::Bid::new(&bid).unwrap()).unwrap(),
            model.bids.contains_key(&bid),
            "BID {}",
            bid
        );
    }
    prop_assert_eq!(
        store.unrouted().unwrap(),
        model
            .messages
            .iter()
            .filter(|(_, m)| !m.routed)
            .map(|(&id, _)| message::Id(id))
            .collect::<Vec<_>>()
    );
    prop_assert_eq!(&send_queue(store).unwrap(), &model.queue);
    for r in 0..REMOTES.len() {
        let mut pending = store.pending_for_remote(&remote(r)).unwrap();
        pending.sort();
        let want: Vec<_> = model
            .queue
            .iter()
            .filter(|(at, _)| *at == remote(r).to_string())
            .filter(|(_, id)| {
                let h = &model.messages[id].header;
                !h.killed && !h.held() && !h.done
            })
            .map(|(_, id)| message::Id(*id))
            .collect();
        prop_assert_eq!(pending, want);
    }
    Ok(())
}

fn views(model: &Model, store: &Handle) -> Result<(), TestCaseError> {
    let since = message::Id(0);
    for n in 1..=IDS + 1 {
        let m = model.messages.get(&n);
        prop_assert_eq!(store.get_header(message::Id(n)).unwrap(), m.map(|m| m.header.clone()));
        prop_assert_eq!(
            store.places(message::Id(n)).unwrap(),
            m.map(|m| m.places.clone()).unwrap_or_default()
        );
        prop_assert_eq!(
            outcome(store.read_body(message::Id(n))),
            m.map_or(Outcome::NotFound(n), |m| Outcome::Done(m.body.clone().into()))
        );
    }
    let live = |t: message::Type, to: &'static [u8]| {
        move |h: &message::Header| {
            h.msg_type == t && !h.killed && !h.held() && h.dst.columns().to == to
        }
    };
    for to in TOS {
        let entries = |kind| model.entries(live(kind, to));
        let personal = entries(message::Type::Personal);
        if let Some(call) = octets::parse::<station::Callsign>(to) {
            prop_assert_eq!(
                store.list_for_user(&call, since, LIST_LIMIT).unwrap(),
                personal.clone()
            );
            prop_assert_eq!(
                store.list_for_user(&call, since, 2).unwrap(),
                personal.iter().take(2).cloned().collect::<Vec<_>>()
            );
            prop_assert_eq!(
                store.count_new_for(&call).unwrap(),
                personal.iter().filter(|entry| entry.header.read_at.is_none()).count()
            );
        }
        prop_assert_eq!(
            store.list_bulletins(to, since, LIST_LIMIT).unwrap(),
            entries(message::Type::Bulletin)
        );
    }
    prop_assert_eq!(store.list_all(since, LIST_LIMIT).unwrap(), model.headers(|h| !h.killed));
    let mut bulletins =
        model.headers(|h| h.msg_type == message::Type::Bulletin && !h.killed && !h.held());
    bulletins.sort_by_key(|h| (h.readable_at, h.id));
    prop_assert_eq!(&store.bulletins_since(Timestamp::UNIX_EPOCH, since).unwrap(), &bulletins);
    for (n, h) in bulletins.iter().enumerate() {
        let later = store.bulletins_since(h.readable_at.unwrap(), h.id).unwrap();
        prop_assert_eq!(later.as_slice(), &bulletins[n + 1..]);
    }
    let unread: BTreeSet<BString> = model
        .messages
        .values()
        .map(|m| &m.header)
        .filter(|h| {
            h.msg_type == message::Type::Personal && h.read_at.is_none() && !h.killed && !h.held()
        })
        .map(|h| h.dst.columns().to)
        .collect();
    prop_assert_eq!(
        store.who_has_unread().unwrap(),
        unread.into_iter().map(|to| testing::recipient(&to)).collect::<Vec<_>>()
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn every_read_of_the_message_store_agrees_with_a_model_across_reopening(
        ops in proptest::collection::vec(op(), 1..=50)
    ) {
        let mut model = Model::default();
        let mut subject = Subject::open();
        for op in &ops {
            if matches!(op, Op::Reopen) {
                views(&model, &subject.store)?;
            }
            apply(op, &mut model, &mut subject)?;
            agree(&model, &subject.store)?;
            if matches!(op, Op::Reopen) {
                views(&model, &subject.store)?;
            }
        }
        views(&model, &subject.store)?;
    }
}
