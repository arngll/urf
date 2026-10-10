// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use proptest::prelude::*;
use tokio::time::Instant;
use urf::types::station;

use super::*;
use crate::chat::message::Topic;
use crate::chat::types::{LinkId, Preferences, User, UserId, Via};

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn user(call: &str, node: &str, topic: &str, via: Via) -> User {
    User {
        id: id(call),
        name: call.to_string(),
        qth: String::new(),
        node: id(node),
        topic: Topic::new(topic),
        prefs: Preferences::default(),
        time_connected: Instant::now(),
        via,
    }
}

fn key(call: &str, node: &str) -> (station::Id, station::Id) {
    (id(call), id(node))
}

fn count(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

#[test]
fn a_topic_s_subscribers_are_its_local_users_and_the_links_with_a_user_in_it() {
    let mut roster = Roster::default();
    roster.insert(key("K1LOC", "N7LEM"), user("K1LOC", "N7LEM", "General", Via::Local(UserId(1))));
    roster.insert(key("W1AW", "VK2DOT"), user("W1AW", "VK2DOT", "General", Via::Link(LinkId(0))));
    roster.insert(key("G4ABC", "VK2DOT"), user("G4ABC", "VK2DOT", "General", Via::Link(LinkId(0))));

    assert_eq!(
        roster.subscribers(&Topic::new("general")),
        Some(&Subscribers {
            local: BTreeSet::from([UserId(1)]),
            links: BTreeMap::from([(LinkId(0), count(2))]),
        })
    );

    roster.edit(&key("W1AW", "VK2DOT"), |user| user.topic = Topic::new("DX"));
    roster.remove(&key("K1LOC", "N7LEM"));

    assert_eq!(
        roster.subscribers(&Topic::new("General")),
        Some(&Subscribers {
            local: BTreeSet::new(),
            links: BTreeMap::from([(LinkId(0), count(1))])
        })
    );
    assert_eq!(
        roster.subscribers(&Topic::new("DX")),
        Some(&Subscribers {
            local: BTreeSet::new(),
            links: BTreeMap::from([(LinkId(0), count(1))])
        })
    );

    let gone = roster.forget(LinkId(0));

    assert_eq!(gone.iter().map(|user| user.id).collect::<Vec<_>>(), vec![id("G4ABC"), id("W1AW")]);
    assert_eq!(roster.subscribers(&Topic::new("General")), None);
    assert_eq!(roster.subscribers(&Topic::new("DX")), None);
}

#[derive(Debug, Clone)]
enum Op {
    Insert(usize, usize, Option<u32>),
    Remove(usize),
    Move(usize, usize),
    Forget(u32),
}

const CALLS: [&str; 4] = ["K1AAA", "K2BBB", "K3CCC", "K4DDD"];
const TOPICS: [&str; 3] = ["General", "DX", "dx"];

fn link() -> impl Strategy<Value = Option<u32>> {
    prop_oneof![Just(None), (0u32..=2).prop_map(Some)]
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0..CALLS.len(), 0..TOPICS.len(), link()).prop_map(|(u, t, l)| Op::Insert(u, t, l)),
        (0..CALLS.len()).prop_map(Op::Remove),
        (0..CALLS.len(), 0..TOPICS.len()).prop_map(|(u, t)| Op::Move(u, t)),
        (0u32..=2).prop_map(Op::Forget),
    ]
}

fn computed(roster: &Roster) -> BTreeMap<Topic, Subscribers> {
    let mut topics = BTreeMap::<Topic, Subscribers>::new();
    for user in roster.values() {
        let subscribers = topics.entry(user.topic.clone()).or_default();
        match user.via {
            Via::Local(local) => {
                subscribers.local.insert(local);
            }
            Via::Link(link) => {
                subscribers
                    .links
                    .entry(link)
                    .and_modify(|n| *n = n.checked_add(1).unwrap())
                    .or_insert(NonZeroUsize::MIN);
            }
        }
    }
    topics
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn the_subscribers_of_every_topic_are_always_those_its_users_make(
        ops in prop::collection::vec(op(), 0..40)
    ) {
        let mut roster = Roster::default();
        for op in ops {
            match op {
                Op::Insert(u, t, link) => {
                    let via = link.map_or(Via::Local(UserId(u32::try_from(u).unwrap())), |n| {
                        Via::Link(LinkId(n))
                    });
                    roster.insert(key(CALLS[u], "VK2DOT"), user(CALLS[u], "VK2DOT", TOPICS[t], via));
                }
                Op::Remove(u) => {
                    roster.remove(&key(CALLS[u], "VK2DOT"));
                }
                Op::Move(u, t) => {
                    roster.edit(&key(CALLS[u], "VK2DOT"), |user| user.topic = Topic::new(TOPICS[t]));
                }
                Op::Forget(link) => {
                    roster.forget(LinkId(link));
                }
            }
            let indexed: BTreeMap<Topic, Subscribers> =
                roster.topics().map(|(topic, subscribers)| (topic.clone(), subscribers.clone())).collect();
            prop_assert_eq!(indexed, computed(&roster));
        }
    }
}
