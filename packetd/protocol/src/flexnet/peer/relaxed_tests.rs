// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;
use crate::tests::strategy;
use urf::flexnet::codec::Announcement;
use urf::station::testing::{id, who};

const OUR_HELLO: &[u8] = b"0:   \r";
const HELLO: &[u8] = b"0?   \r";
const HELLO_WITHOUT_FLAGS: &[u8] = b"0?%!\r";
const PROBE: &[u8] = &{
    let mut probe = [b' '; 201];
    probe[0] = b'2';
    probe[200] = b'\r';
    probe
};

const ROUNDS_TO_REST: usize = 200;
const ROUNDS_AT_REST: usize = 50;

fn ssids(lowest: Ssid, highest: Ssid) -> SsidRange {
    SsidRange::new(lowest, highest).expect("the lowest first")
}

fn entry(callsign: &str, ticks: u32) -> Entry {
    Entry {
        callsign: who(callsign),
        ssids: ssids(Ssid::S0, Ssid::S7),
        announcement: NonZeroU32::new(ticks).map_or(Announcement::Withdrawal, Announcement::Cost),
    }
}

fn hears(peer: &mut Peer, now: u32, octets: &[u8]) -> Effects {
    match Message::parse_under(peer.rules(), octets) {
        Ok(message) => peer.read(Ticks(now), &message),
        Err(_) => Effects::default(),
    }
}

fn tick(peer: &mut Peer, now: u32, owed: &[Entry]) -> Effects {
    peer.tick(Tick { now: Ticks(now), waiting: 0, ceiling: None, owed })
}

#[track_caller]
fn sends(peer: &mut Peer, now: u32, owed: &[Entry]) -> Vec<Vec<u8>> {
    let effects = tick(peer, now, owed);
    assert_eq!(effects.link, None);
    effects.messages.iter().map(Message::encode).collect()
}

fn nothing() -> Effects {
    Effects::default()
}

fn no_message() -> Vec<Vec<u8>> {
    Vec::new()
}

fn tells(news: impl Into<Vec<News>>) -> Effects {
    Effects { table: news.into(), ..Effects::default() }
}

fn begins() -> Effects {
    tells([News::Forget, News::Range(ssids(Ssid::S0, Ssid::S15))])
}

fn cost(ticks: u32) -> Effects {
    tells([News::Cost(NonZeroU32::new(ticks).expect("a cost is at least 1"))])
}

fn hb9ak_at_60() -> Effects {
    tells([News::Announced(vec![entry("HB9AK", 60)])])
}

fn fails() -> Effects {
    Effects { link: Some(LinkRequest::Drop), ..tells([News::Forget]) }
}

fn leaves() -> Effects {
    Effects { link: Some(LinkRequest::Leave), ..Effects::default() }
}

fn of(callsign: &str, remote: &str, rules: Rules) -> Peer {
    let range = ssids(Ssid::S0, Ssid::S10);
    Peer::new(who(callsign), range, id(remote), Role::Active, Ticks(0)).held_to(rules)
}

fn answered(remote: &str, rules: Rules) -> Peer {
    let mut peer = of("KZ2X", remote, rules);
    peer.came_up(Ticks(0), Caller::Remote);
    peer
}

fn probing(remote: &str, rules: Rules, hello: &[u8]) -> Peer {
    let mut peer = answered(remote, rules);
    assert_eq!(sends(&mut peer, 0, &[]), [OUR_HELLO]);
    assert_eq!(hears(&mut peer, 10, hello), begins());
    assert_eq!(sends(&mut peer, 10, &[]), [PROBE]);
    peer
}

fn exchanging(remote: &str, rules: Rules) -> Peer {
    let mut peer = probing(remote, rules, HELLO);
    assert_eq!(hears(&mut peer, 14, b"10\r"), cost(4));
    peer
}

fn that_sorts_higher() -> Peer {
    exchanging("N7LEM", Rules::Relaxed)
}

fn that_sorts_lower() -> Peer {
    exchanging("DB0FHN", Rules::Relaxed)
}

#[test]
fn a_hello_without_flags_begins_the_exchange_with_a_relaxed_neighbor() {
    let _ = probing("N7LEM", Rules::Relaxed, HELLO_WITHOUT_FLAGS);
}

#[test]
fn a_hello_without_flags_from_any_other_neighbor_is_ignored_and_the_link_is_left() {
    let mut peer = answered("N7LEM", Rules::Strict);
    assert_eq!(sends(&mut peer, 0, &[]), [OUR_HELLO]);
    assert_eq!(hears(&mut peer, 10, HELLO_WITHOUT_FLAGS), nothing());
    assert_eq!(sends(&mut peer, 599, &[]), no_message());
    assert_eq!(tick(&mut peer, 600, &[]), leaves());
}

#[test]
fn a_hello_without_flags_on_a_link_we_placed_is_answered_with_ours() {
    let mut peer = of("KZ2X", "N7LEM", Rules::Relaxed);
    peer.came_up(Ticks(0), Caller::Local { took: Ticks(20) });
    assert_eq!(sends(&mut peer, 0, &[]), no_message());
    assert_eq!(hears(&mut peer, 1, HELLO_WITHOUT_FLAGS), begins());
    assert_eq!(sends(&mut peer, 1, &[]), [OUR_HELLO]);
    assert_eq!(sends(&mut peer, 50, &[]), no_message());
    assert_eq!(sends(&mut peer, 51, &[]), [PROBE]);
}

fn extended() -> Peer {
    let mut peer = of("3DA0AB", "N7LEM", Rules::Relaxed);
    peer.came_up(Ticks(0), Caller::Remote);
    peer
}

#[test]
fn an_extended_node_begins_with_a_relaxed_neighbor_whose_hello_has_no_flags() {
    assert_eq!(hears(&mut extended(), 1, HELLO_WITHOUT_FLAGS), begins());
}

#[test]
fn an_extended_node_leaves_a_relaxed_neighbor_whose_flags_say_it_is_not() {
    assert_eq!(hears(&mut extended(), 1, HELLO), leaves());
}

#[test]
fn a_second_hello_is_answered_when_600_ticks_have_passed_since_our_last() {
    let mut peer = probing("N7LEM", Rules::Relaxed, HELLO_WITHOUT_FLAGS);
    assert_eq!(hears(&mut peer, 599, HELLO_WITHOUT_FLAGS), begins());
    assert_eq!(sends(&mut peer, 599, &[]), [PROBE]);
    assert_eq!(hears(&mut peer, 600, HELLO_WITHOUT_FLAGS), begins());
    assert_eq!(sends(&mut peer, 600, &[]), [OUR_HELLO, PROBE]);
    assert_eq!(hears(&mut peer, 1199, HELLO_WITHOUT_FLAGS), begins());
    assert_eq!(sends(&mut peer, 1199, &[]), [PROBE]);
    assert_eq!(hears(&mut peer, 1200, HELLO_WITHOUT_FLAGS), begins());
    assert_eq!(sends(&mut peer, 1200, &[]), [OUR_HELLO, PROBE]);
}

#[test]
fn a_second_hello_of_any_other_neighbor_is_never_answered() {
    let mut peer = probing("N7LEM", Rules::Strict, HELLO);
    assert_eq!(hears(&mut peer, 600, HELLO), begins());
    assert_eq!(sends(&mut peer, 600, &[]), [PROBE]);
}

#[test]
fn entries_are_learned_while_we_have_the_turn_and_we_keep_it() {
    let mut peer = that_sorts_higher();
    let owed = [entry("DB0FHN", 123)];
    assert_eq!(sends(&mut peer, 20, &owed), no_message());
    assert_eq!(hears(&mut peer, 21, b"3HB9AK 0760 \r"), hb9ak_at_60());
    assert_eq!(sends(&mut peer, 30, &owed), [b"3DB0FHN07123 \r"]);
}

#[test]
fn entries_are_learned_while_we_end_our_turn_and_we_still_end_it() {
    let mut peer = that_sorts_higher();
    assert_eq!(hears(&mut peer, 20, b"3+\r"), nothing());
    assert_eq!(hears(&mut peer, 20, b"3HB9AK 0760 \r"), hb9ak_at_60());
    assert_eq!(sends(&mut peer, 20, &[entry("DB0FHN", 123)]), [b"3DB0FHN07123 -\r"]);
}

#[test]
fn a_plus_while_we_do_not_have_the_turn_is_answered_with_a_minus_and_no_entry() {
    let mut peer = that_sorts_lower();
    let owed = [entry("N7LEM", 123)];
    assert_eq!(hears(&mut peer, 20, b"3+\r"), nothing());
    assert_eq!(hears(&mut peer, 20, b"3+\r"), nothing());
    assert_eq!(sends(&mut peer, 20, &owed), [b"3-\r"]);
    assert_eq!(sends(&mut peer, 21, &owed), [b"3+\r"]);
}

#[test]
fn the_answer_to_a_plus_out_of_turn_waits_for_room_on_the_link() {
    let mut peer = that_sorts_lower();
    assert_eq!(hears(&mut peer, 20, b"3+\r"), nothing());
    let full = Tick { now: Ticks(20), waiting: 6, ceiling: None, owed: &[] };
    assert_eq!(peer.tick(full), nothing());
    assert_eq!(sends(&mut peer, 21, &[]), [b"3-\r"]);
    assert_eq!(sends(&mut peer, 22, &[]), no_message());
}

#[test]
fn a_plus_while_we_wait_for_the_turn_is_not_answered_and_we_go_on_waiting() {
    let mut peer = that_sorts_lower();
    let owed = [entry("N7LEM", 123)];
    assert_eq!(sends(&mut peer, 20, &owed), [b"3+\r"]);
    assert_eq!(hears(&mut peer, 21, b"3+\r"), nothing());
    assert_eq!(sends(&mut peer, 21, &owed), no_message());
    assert_eq!(hears(&mut peer, 22, b"3-\r"), nothing());
    assert_eq!(sends(&mut peer, 22, &owed), no_message());
    assert_eq!(sends(&mut peer, 32, &owed), [b"3N7LEM 07123 \r"]);
}

#[test]
fn a_second_plus_while_we_end_our_turn_gets_no_answer_of_its_own() {
    let mut peer = that_sorts_higher();
    assert_eq!(hears(&mut peer, 20, b"3+\r"), nothing());
    assert_eq!(hears(&mut peer, 20, b"3+\r"), nothing());
    assert_eq!(sends(&mut peer, 20, &[]), [b"3-\r"]);
    assert_eq!(sends(&mut peer, 21, &[]), no_message());
}

#[test]
fn a_plus_with_entries_gives_the_entries_and_ends_our_turn() {
    let mut peer = that_sorts_higher();
    assert_eq!(hears(&mut peer, 20, b"3HB9AK 0760 +\r"), hb9ak_at_60());
    assert_eq!(sends(&mut peer, 20, &[]), [b"3-\r"]);
}

#[test]
fn a_minus_while_we_have_the_turn_changes_nothing() {
    let mut peer = that_sorts_higher();
    let owed = [entry("DB0FHN", 123)];
    assert_eq!(sends(&mut peer, 20, &owed), no_message());
    assert_eq!(hears(&mut peer, 21, b"3-\r"), nothing());
    assert_eq!(sends(&mut peer, 30, &owed), [b"3DB0FHN07123 \r"]);
}

#[test]
fn a_minus_while_we_end_our_turn_changes_nothing() {
    let mut peer = that_sorts_higher();
    assert_eq!(hears(&mut peer, 20, b"3+\r"), nothing());
    assert_eq!(hears(&mut peer, 20, b"3-\r"), nothing());
    assert_eq!(sends(&mut peer, 20, &[]), [b"3-\r"]);
    assert_eq!(sends(&mut peer, 21, &[]), no_message());
}

#[test]
fn an_unasked_minus_is_given_back_with_what_we_have_once_in_600_ticks() {
    let mut peer = that_sorts_lower();
    assert_eq!(hears(&mut peer, 20, b"3-\r"), nothing());
    assert_eq!(sends(&mut peer, 20, &[entry("N7LEM", 123)]), [b"3N7LEM 07123 -\r"]);
    assert_eq!(hears(&mut peer, 21, b"3-\r"), nothing());
    assert_eq!(sends(&mut peer, 21, &[]), no_message());
    assert_eq!(hears(&mut peer, 619, b"3-\r"), nothing());
    assert_eq!(sends(&mut peer, 619, &[]), [PROBE]);
    assert_eq!(hears(&mut peer, 620, b"3-\r"), nothing());
    assert_eq!(sends(&mut peer, 620, &[]), [b"3-\r"]);
}

#[test]
fn a_second_hello_does_not_let_a_minus_be_given_back_sooner() {
    let mut peer = that_sorts_lower();
    assert_eq!(hears(&mut peer, 20, b"3-\r"), nothing());
    assert_eq!(sends(&mut peer, 20, &[]), [b"3-\r"]);
    assert_eq!(hears(&mut peer, 30, HELLO), begins());
    assert_eq!(sends(&mut peer, 30, &[]), [PROBE]);
    assert_eq!(hears(&mut peer, 31, b"3-\r"), nothing());
    assert_eq!(sends(&mut peer, 31, &[]), no_message());
}

#[test]
fn an_unasked_minus_of_any_other_neighbor_is_given_back_every_time() {
    let mut peer = exchanging("DB0FHN", Rules::Strict);
    for now in [20, 21, 22] {
        assert_eq!(hears(&mut peer, now, b"3-\r"), nothing());
        assert_eq!(sends(&mut peer, now, &[]), [b"3-\r"]);
    }
}

#[test]
fn what_is_out_of_turn_fails_the_link_to_any_other_neighbor() {
    let fails_on = |remote, octets: &[u8]| {
        let mut peer = exchanging(remote, Rules::Strict);
        assert_eq!(hears(&mut peer, 20, octets), fails());
    };
    fails_on("N7LEM", b"3HB9AK 0760 \r");
    fails_on("N7LEM", b"3HB9AK 0760 +\r");
    fails_on("N7LEM", b"3-\r");
    fails_on("DB0FHN", b"3+\r");
}

#[test]
fn a_relaxed_neighbor_that_never_gives_the_turn_fails_the_link() {
    let mut peer = that_sorts_lower();
    let owed = [entry("N7LEM", 123)];
    assert_eq!(sends(&mut peer, 20, &owed), [b"3+\r"]);
    assert_eq!(sends(&mut peer, 3019, &owed), [PROBE]);
    assert_eq!(tick(&mut peer, 3020, &owed), fails());
}

#[test]
fn a_relaxed_neighbor_that_never_answers_a_probe_fails_the_link() {
    let mut peer = probing("N7LEM", Rules::Relaxed, HELLO_WITHOUT_FLAGS);
    assert_eq!(sends(&mut peer, 3009, &[]), no_message());
    assert_eq!(tick(&mut peer, 3010, &[]), fails());
}

#[test]
fn a_link_time_of_600_is_asked_for_again_after_300_ticks_five_times_and_then_used() {
    let mut peer = probing("N7LEM", Rules::Relaxed, HELLO_WITHOUT_FLAGS);
    for answer in [14, 318, 622, 926, 1230] {
        assert_eq!(hears(&mut peer, answer, b"1600\r"), nothing());
        assert_eq!(sends(&mut peer, answer + 299, &[]), no_message());
        assert_eq!(sends(&mut peer, answer + 300, &[]), [PROBE]);
    }
    assert_eq!(hears(&mut peer, 1534, b"1600\r"), cost(302));
    assert_eq!(sends(&mut peer, 4733, &[]), no_message());
    assert_eq!(sends(&mut peer, 4734, &[]), [PROBE]);
}

#[test]
fn a_link_time_of_599_is_used_at_once() {
    let mut peer = probing("N7LEM", Rules::Relaxed, HELLO_WITHOUT_FLAGS);
    assert_eq!(hears(&mut peer, 14, b"1599\r"), cost(302));
}

#[test]
fn a_link_time_of_600_is_used_at_once_when_our_own_mean_is_300() {
    let mut peer = probing("N7LEM", Rules::Relaxed, HELLO_WITHOUT_FLAGS);
    assert_eq!(hears(&mut peer, 309, b"1600\r"), nothing());
    let mut peer = probing("N7LEM", Rules::Relaxed, HELLO_WITHOUT_FLAGS);
    assert_eq!(hears(&mut peer, 310, b"1600\r"), cost(450));
}

#[test]
fn a_link_time_of_600_is_used_at_once_from_a_neighbor_whose_hello_had_flags() {
    for rules in [Rules::Relaxed, Rules::Strict] {
        let mut peer = probing("N7LEM", rules, HELLO);
        assert_eq!(hears(&mut peer, 14, b"1600\r"), cost(302));
    }
}

#[test]
fn a_link_time_of_600_that_no_probe_asked_for_is_not_used_and_brings_no_probe() {
    let mut peer = probing("N7LEM", Rules::Relaxed, HELLO_WITHOUT_FLAGS);
    assert_eq!(hears(&mut peer, 14, b"10\r"), cost(4));
    assert_eq!(hears(&mut peer, 20, b"1600\r"), nothing());
    assert_eq!(sends(&mut peer, 269, &[]), no_message());
    assert_eq!(sends(&mut peer, 270, &[]), [PROBE]);
}

#[test]
fn a_link_time_above_4095_counts_as_4095_from_a_relaxed_neighbor_alone() {
    let mut peer = probing("N7LEM", Rules::Relaxed, HELLO);
    assert_eq!(hears(&mut peer, 14, b"18000\r"), cost(2050));
    let mut peer = probing("N7LEM", Rules::Strict, HELLO);
    assert_eq!(hears(&mut peer, 14, b"18000\r"), cost(4002));
}

fn ceiling(highest_cost: u32, resend: bool) -> Effects {
    tells([News::Ceiling(Ceiling { highest_cost, resend })])
}

#[test]
fn a_ceiling_without_its_last_character_is_taken_from_a_relaxed_neighbor_alone() {
    assert_eq!(hears(&mut that_sorts_higher(), 20, b"43000\r"), ceiling(3000, false));
    let mut peer = exchanging("N7LEM", Rules::Strict);
    assert_eq!(hears(&mut peer, 20, b"43000\r"), nothing());
}

#[test]
fn a_ceiling_above_10000_counts_as_10000_from_a_relaxed_neighbor_alone() {
    assert_eq!(hears(&mut that_sorts_higher(), 20, b"410001!\r"), ceiling(10_000, true));
    let mut peer = exchanging("N7LEM", Rules::Strict);
    assert_eq!(hears(&mut peer, 20, b"410001!\r"), ceiling(10_001, true));
}

#[test]
fn a_bad_entry_of_a_relaxed_neighbor_is_skipped_and_the_rest_and_the_plus_count() {
    let mut peer = that_sorts_higher();
    assert_eq!(hears(&mut peer, 20, b"3DB0ODW0? HB9AK 0760 +\r"), hb9ak_at_60());
    assert_eq!(sends(&mut peer, 20, &[]), [b"3-\r"]);
}

#[test]
fn a_bad_entry_of_any_other_neighbor_makes_the_message_unreadable() {
    let mut peer = exchanging("N7LEM", Rules::Strict);
    assert_eq!(hears(&mut peer, 20, b"3DB0ODW0? HB9AK 0760 +\r"), nothing());
    assert_eq!(sends(&mut peer, 20, &[]), no_message());
}

#[test]
fn a_cost_above_10000_withdraws_what_a_relaxed_neighbor_announced() {
    let withdrawn = tells([News::Announced(vec![entry("HB9AK", 0)])]);
    assert_eq!(hears(&mut that_sorts_lower(), 20, b"3HB9AK 0710001 \r"), withdrawn);
    let mut peer = exchanging("DB0FHN", Rules::Strict);
    let as_it_came = tells([News::Announced(vec![entry("HB9AK", 10_001)])]);
    assert_eq!(hears(&mut peer, 20, b"3HB9AK 0710001 \r"), as_it_came);
}

#[derive(Debug, Clone, Copy)]
enum Action {
    Says(&'static [u8]),
    Hears,
    Change,
    Tick,
}

#[derive(Debug)]
struct Heedless {
    asked: bool,
    learned: usize,
}

impl Heedless {
    fn answer(&mut self, message: &Message) -> Option<&'static [u8]> {
        match message {
            Message::Probe => Some(b"1600\r"),
            Message::Routes(routes) => {
                self.learned += routes.entries().len();
                match routes.suffix() {
                    Some(Suffix::AskForTurn) => Some(b"3-\r"),
                    Some(Suffix::GiveTurn) if !std::mem::take(&mut self.asked) => Some(b"3-\r"),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

#[derive(Debug)]
struct Joined {
    now: u32,
    peer: Peer,
    owed: Vec<Entry>,
    changed: usize,
    neighbor: Heedless,
    to_peer: VecDeque<&'static [u8]>,
    to_neighbor: VecDeque<Message>,
}

impl Joined {
    fn new(peer: Peer) -> Self {
        Self {
            now: 20,
            peer,
            owed: Vec::new(),
            changed: 0,
            neighbor: Heedless { asked: false, learned: 0 },
            to_peer: VecDeque::new(),
            to_neighbor: VecDeque::new(),
        }
    }

    fn next(&mut self, action: Action) {
        match action {
            Action::Says(octets) => {
                self.neighbor.asked |= octets.ends_with(b"+\r");
                self.to_peer.push_back(octets);
            }
            Action::Hears => {
                let heard = self.to_neighbor.pop_front();
                self.to_peer.extend(heard.and_then(|message| self.neighbor.answer(&message)));
            }
            Action::Change => {
                self.changed += 1;
                self.owed.push(entry("W1AW", 123));
            }
            Action::Tick => self.tick(),
        }
    }

    fn tick(&mut self) {
        self.now += 1;
        while let Some(octets) = self.to_peer.pop_front() {
            assert_eq!(hears(&mut self.peer, self.now, octets).link, None);
        }
        let waiting = self.to_neighbor.len();
        let effects =
            self.peer.tick(Tick { now: Ticks(self.now), waiting, ceiling: None, owed: &self.owed });
        assert_eq!(effects.link, None);
        for news in effects.table {
            if let News::Sent(entries) = news {
                self.owed.drain(..entries.len());
            }
        }
        self.to_neighbor.extend(effects.messages);
    }

    fn round(&mut self) -> bool {
        self.next(Action::Tick);
        let has_routes = self.to_neighbor.iter().any(|sent| matches!(sent, Message::Routes(_)));
        while !self.to_neighbor.is_empty() {
            self.next(Action::Hears);
        }
        has_routes
    }
}

fn action() -> impl Strategy<Value = Action> {
    let says = prop::sample::select(vec![
        &b"3+\r"[..],
        b"3-\r",
        b"3HB9AK 0760 \r",
        b"3HB9AK 0760 +\r",
        b"3HB9AK 0760 -\r",
        HELLO_WITHOUT_FLAGS,
    ]);
    prop_oneof![
        2 => says.prop_map(Action::Says),
        3 => Just(Action::Hears),
        1 => Just(Action::Change),
        3 => Just(Action::Tick),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn a_neighbor_that_takes_no_heed_of_turns_never_fails_the_link_and_the_two_come_to_rest(
        sorts_higher in any::<bool>(),
        actions in prop::collection::vec(action(), 0..200),
    ) {
        let remote = if sorts_higher { "N7LEM" } else { "DB0FHN" };
        let mut joined = Joined::new(probing(remote, Rules::Relaxed, HELLO_WITHOUT_FLAGS));
        for action in actions {
            joined.next(action);
        }
        for _ in 0..ROUNDS_TO_REST {
            joined.round();
        }
        prop_assert_eq!(&joined.owed, &[]);
        prop_assert_eq!(joined.neighbor.learned, joined.changed);
        for _ in 0..ROUNDS_AT_REST {
            prop_assert!(!joined.round());
        }
    }
}
