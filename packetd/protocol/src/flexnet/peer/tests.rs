// SPDX-License-Identifier: ISC

use super::*;
use crate::flexnet::wire::Announcement;
use urf::station::Ssid;
use urf::station::testing::{id, who};

const LOWERED: Ceiling = Ceiling { highest_cost: 2000, resend: false };

fn ssids(lowest: Ssid, highest: Ssid) -> SsidRange {
    SsidRange::new(lowest, highest).expect("the lowest first")
}

fn kz2x(remote: &str, role: Role) -> Peer {
    Peer::new(who("KZ2X"), ssids(Ssid::S0, Ssid::S10), id(remote), role, Ticks(0))
}

fn our_hello() -> Message {
    Message::Hello(Hello { highest: Ssid::S10, flags: Flags::from_bits(0x20) })
}

fn their_hello() -> Message {
    Message::Hello(Hello { highest: Ssid::S15, flags: Flags::from_bits(0x20) })
}

fn entry(callsign: &str, ticks: u32) -> Entry {
    let cost = NonZeroU32::new(ticks).expect("a cost is at least 1");
    Entry {
        callsign: who(callsign),
        ssids: ssids(Ssid::S0, Ssid::S7),
        announcement: Announcement::Cost(cost),
    }
}

fn withdrawal() -> Entry {
    Entry { announcement: Announcement::Withdrawal, ..entry("HB9AK", 1) }
}

fn routes(entries: &[Entry], suffix: Option<Suffix>) -> Message {
    let mut messages = Routes::pack(entries.iter().copied(), suffix);
    assert_eq!(messages.len(), 1);
    Message::Routes(messages.remove(0))
}

fn ask() -> Message {
    routes(&[], Some(Suffix::AskForTurn))
}

fn give() -> Message {
    routes(&[], Some(Suffix::GiveTurn))
}

fn sends(messages: impl Into<Vec<Message>>) -> Effects {
    Effects { messages: messages.into(), table: vec![], link: None }
}

fn sends_entries(messages: impl Into<Vec<Message>>, entries: &[Entry]) -> Effects {
    Effects { messages: messages.into(), table: vec![News::Sent(entries.to_vec())], link: None }
}

fn sends_ceiling(messages: impl Into<Vec<Message>>) -> Effects {
    Effects { messages: messages.into(), table: vec![News::CeilingSent(LOWERED)], link: None }
}

fn tells(news: impl Into<Vec<News>>) -> Effects {
    Effects { messages: vec![], table: news.into(), link: None }
}

fn cost(ticks: u32) -> Effects {
    tells([News::Cost(NonZeroU32::new(ticks).expect("a cost is at least 1"))])
}

fn nothing() -> Effects {
    Effects { messages: vec![], table: vec![], link: None }
}

fn places() -> Effects {
    Effects { messages: vec![], table: vec![], link: Some(LinkRequest::Place) }
}

fn fails() -> Effects {
    Effects { messages: vec![], table: vec![News::Forget], link: Some(LinkRequest::Drop) }
}

fn drops() -> Effects {
    Effects { messages: vec![], table: vec![], link: Some(LinkRequest::Drop) }
}

fn leaves() -> Effects {
    Effects { messages: vec![], table: vec![], link: Some(LinkRequest::Leave) }
}

fn owing(peer: &mut Peer, now: u32, owed: &[Entry]) -> Effects {
    peer.tick(Tick { now: Ticks(now), waiting: 0, ceiling: None, owed })
}

fn idle(peer: &mut Peer, now: u32) -> Effects {
    owing(peer, now, &[])
}

fn owing_ceiling(peer: &mut Peer, now: u32, waiting: usize) -> Effects {
    peer.tick(Tick { now: Ticks(now), waiting, ceiling: Some(LOWERED), owed: &[] })
}

fn read(peer: &mut Peer, now: u32, message: &Message) -> Effects {
    peer.read(Ticks(now), message)
}

fn answered(remote: &str) -> Peer {
    let mut peer = kz2x(remote, Role::Active);
    peer.came_up(Ticks(0), Caller::Remote);
    peer
}

fn placed(remote: &str) -> Peer {
    let mut peer = kz2x(remote, Role::Active);
    peer.came_up(Ticks(0), Caller::Local { took: Ticks(20) });
    peer
}

fn probing(remote: &str) -> Peer {
    let mut peer = answered(remote);
    assert_eq!(idle(&mut peer, 0), sends([our_hello()]));
    let range = ssids(id(remote).ssid(), Ssid::S15);
    assert_eq!(read(&mut peer, 10, &their_hello()), tells([News::Forget, News::Range(range)]));
    assert_eq!(idle(&mut peer, 10), sends([Message::Probe]));
    peer
}

fn exchanging(remote: &str) -> Peer {
    let mut peer = probing(remote);
    assert_eq!(read(&mut peer, 14, &Message::LinkTime(Ticks(0))), cost(4));
    peer
}

#[test]
fn a_node_that_answered_greets_at_once_and_only_once() {
    let mut peer = answered("N7LEM");
    assert_eq!(idle(&mut peer, 0), sends([our_hello()]));
    assert_eq!(idle(&mut peer, 1), nothing());
}

#[test]
fn a_node_that_placed_the_link_greets_after_the_neighbor() {
    let mut peer = placed("N7LEM");
    assert_eq!(idle(&mut peer, 0), nothing());
    assert_eq!(idle(&mut peer, 599), nothing());
    let range = ssids(Ssid::S0, Ssid::S15);
    assert_eq!(read(&mut peer, 599, &their_hello()), tells([News::Forget, News::Range(range)]));
    assert_eq!(idle(&mut peer, 599), sends([our_hello()]));
    assert_eq!(idle(&mut peer, 600), nothing());
}

#[test]
fn the_range_goes_from_the_address_the_link_is_to_up_to_the_ssid_in_the_hello() {
    let mut peer = answered("N7LEM-4");
    let hello = Message::Hello(Hello { highest: Ssid::S9, flags: Flags::from_bits(0x20) });
    let range = ssids(Ssid::S4, Ssid::S9);
    assert_eq!(read(&mut peer, 1, &hello), tells([News::Forget, News::Range(range)]));
}

#[test]
fn a_hello_whose_ssid_is_under_the_address_the_link_is_to_gives_a_range_of_that_address() {
    let mut peer = answered("N7LEM-4");
    let hello = Message::Hello(Hello { highest: Ssid::S3, flags: Flags::from_bits(0x20) });
    let range = ssids(Ssid::S4, Ssid::S4);
    assert_eq!(read(&mut peer, 1, &hello), tells([News::Forget, News::Range(range)]));
}

fn flags_in_the_hello_of(callsign: &str) -> u8 {
    let range = ssids(Ssid::S0, Ssid::S10);
    let mut peer = Peer::new(who(callsign), range, id("N7LEM"), Role::Active, Ticks(0));
    peer.came_up(Ticks(0), Caller::Remote);
    let effects = idle(&mut peer, 0);
    let [Message::Hello(hello)] = effects.messages[..] else {
        panic!("expected a hello, not {effects:?}");
    };
    hello.flags.into_bits()
}

#[test]
fn a_node_is_extended_when_its_last_digit_is_not_among_its_first_three_characters() {
    assert_eq!(flags_in_the_hello_of("N7LEM"), 0x20);
    assert_eq!(flags_in_the_hello_of("DB0FHN"), 0x20);
    assert_eq!(flags_in_the_hello_of("3DA0AB"), 0x22);
}

#[test]
fn a_node_whose_callsign_has_no_digit_is_extended() {
    assert_eq!(flags_in_the_hello_of("FLXNET"), 0x22);
}

fn extended() -> Peer {
    let range = ssids(Ssid::S0, Ssid::S10);
    let mut peer = Peer::new(who("3DA0AB"), range, id("N7LEM"), Role::Active, Ticks(0));
    peer.came_up(Ticks(0), Caller::Remote);
    peer
}

#[test]
fn an_extended_node_leaves_a_link_whose_other_end_is_not() {
    assert_eq!(read(&mut extended(), 1, &their_hello()), leaves());
}

#[test]
fn a_second_hello_that_an_extended_node_refuses_fails_the_link() {
    let mut peer = extended();
    let hello = Message::Hello(Hello { highest: Ssid::S15, flags: Flags::from_bits(0x22) });
    let range = ssids(Ssid::S0, Ssid::S15);
    assert_eq!(read(&mut peer, 1, &hello), tells([News::Forget, News::Range(range)]));
    assert_eq!(read(&mut peer, 2, &their_hello()), fails());
}

#[test]
fn an_extended_node_begins_with_another() {
    let hello = Message::Hello(Hello { highest: Ssid::S15, flags: Flags::from_bits(0x22) });
    let range = ssids(Ssid::S0, Ssid::S15);
    assert_eq!(read(&mut extended(), 1, &hello), tells([News::Forget, News::Range(range)]));
}

#[test]
fn a_node_that_is_not_extended_begins_with_one_that_is() {
    let hello = Message::Hello(Hello { highest: Ssid::S15, flags: Flags::from_bits(0x22) });
    let range = ssids(Ssid::S0, Ssid::S15);
    assert_eq!(read(&mut answered("N7LEM"), 1, &hello), tells([News::Forget, News::Range(range)]));
}

#[test]
fn the_node_whose_callsign_sorts_lower_has_the_first_turn() {
    let mut peer = exchanging("N7LEM");
    let owed = [entry("DB0FHN", 123)];
    assert_eq!(owing(&mut peer, 20, &owed), nothing());
    assert_eq!(owing(&mut peer, 30, &owed), sends_entries([routes(&owed, None)], &owed));
}

#[test]
fn the_node_whose_callsign_sorts_higher_asks_for_the_turn() {
    let mut peer = exchanging("DB0FHN");
    assert_eq!(owing(&mut peer, 20, &[entry("N7LEM", 123)]), sends([ask()]));
}

#[test]
fn of_two_addresses_of_one_callsign_the_lower_ssid_has_the_first_turn() {
    let mut peer = exchanging("KZ2X-11");
    let owed = [entry("DB0FHN", 123)];
    assert_eq!(owing(&mut peer, 20, &owed), nothing());
    assert_eq!(owing(&mut peer, 30, &owed), sends_entries([routes(&owed, None)], &owed));
}

#[test]
fn of_two_addresses_of_one_callsign_the_higher_ssid_asks_for_the_turn() {
    let range = ssids(Ssid::S11, Ssid::S15);
    let mut peer = Peer::new(who("KZ2X"), range, id("KZ2X-2"), Role::Active, Ticks(0));
    peer.came_up(Ticks(0), Caller::Local { took: Ticks(20) });
    let _ = read(&mut peer, 5, &their_hello());
    let hello = Message::Hello(Hello { highest: Ssid::S15, flags: Flags::from_bits(0x20) });
    assert_eq!(owing(&mut peer, 5, &[entry("DB0FHN", 123)]), sends([hello, ask()]));
}

#[test]
fn a_node_asks_once_and_sends_when_it_is_given_the_turn() {
    let mut peer = exchanging("DB0FHN");
    let owed = [entry("N7LEM", 123)];
    assert_eq!(owing(&mut peer, 20, &owed), sends([ask()]));
    assert_eq!(owing(&mut peer, 21, &owed), nothing());
    assert_eq!(read(&mut peer, 25, &give()), nothing());
    assert_eq!(owing(&mut peer, 25, &owed), nothing());
    assert_eq!(owing(&mut peer, 35, &owed), sends_entries([routes(&owed, None)], &owed));
}

#[test]
fn a_node_that_waits_for_the_turn_takes_the_entries_that_come_before_it() {
    let mut peer = exchanging("DB0FHN");
    assert_eq!(owing(&mut peer, 20, &[entry("N7LEM", 123)]), sends([ask()]));
    let theirs = [entry("HB9AK", 60)];
    assert_eq!(
        read(&mut peer, 25, &routes(&theirs, Some(Suffix::GiveTurn))),
        tells([News::Announced(theirs.to_vec())])
    );
}

#[test]
fn a_node_that_is_asked_sends_everything_at_once_and_gives_the_turn() {
    let mut peer = exchanging("N7LEM");
    let owed = [entry("DB0FHN", 123), entry("HB9AK", 60)];
    assert_eq!(read(&mut peer, 20, &ask()), nothing());
    assert_eq!(
        owing(&mut peer, 20, &owed),
        sends_entries([routes(&owed, Some(Suffix::GiveTurn))], &owed)
    );
    assert_eq!(owing(&mut peer, 21, &owed), sends([ask()]));
}

#[test]
fn a_node_that_is_asked_and_has_nothing_gives_the_turn_with_no_entry() {
    let mut peer = exchanging("N7LEM");
    assert_eq!(read(&mut peer, 20, &ask()), nothing());
    assert_eq!(idle(&mut peer, 20), sends([give()]));
    assert_eq!(idle(&mut peer, 21), nothing());
}

#[test]
fn a_node_that_is_given_the_turn_unasked_gives_it_straight_back() {
    let mut peer = exchanging("DB0FHN");
    assert_eq!(read(&mut peer, 20, &give()), nothing());
    assert_eq!(idle(&mut peer, 20), sends([give()]));
    assert_eq!(idle(&mut peer, 21), nothing());
}

#[test]
fn a_node_that_is_given_the_turn_unasked_sends_what_it_has_with_it() {
    let mut peer = exchanging("DB0FHN");
    let owed = [entry("N7LEM", 123)];
    assert_eq!(read(&mut peer, 20, &give()), nothing());
    assert_eq!(
        owing(&mut peer, 20, &owed),
        sends_entries([routes(&owed, Some(Suffix::GiveTurn))], &owed)
    );
}

#[test]
fn entries_from_the_neighbor_go_to_the_table() {
    let mut peer = exchanging("DB0FHN");
    let theirs = [entry("HB9AK", 60), withdrawal()];
    assert_eq!(
        read(&mut peer, 20, &routes(&theirs, None)),
        tells([News::Announced(theirs.to_vec())])
    );
}

#[test]
fn a_semicolon_pauses_new_routes_and_a_colon_ends_the_pause() {
    let mut peer = exchanging("N7LEM");
    let pause = routes(&[], Some(Suffix::Pause));
    let resume = routes(&[], Some(Suffix::Resume));
    assert_eq!(read(&mut peer, 20, &pause), tells([News::Pause]));
    assert_eq!(read(&mut peer, 21, &resume), tells([News::Resume]));
}

#[test]
fn a_semicolon_after_entries_is_told_after_them_and_leaves_the_turn_alone() {
    let mut peer = exchanging("DB0FHN");
    let theirs = [entry("HB9AK", 60)];
    assert_eq!(
        read(&mut peer, 20, &routes(&theirs, Some(Suffix::Pause))),
        tells([News::Announced(theirs.to_vec()), News::Pause])
    );
    assert_eq!(owing(&mut peer, 20, &[entry("N7LEM", 123)]), sends([ask()]));
}

#[test]
fn entries_that_arrive_while_the_node_has_the_turn_fail_the_link() {
    let mut peer = exchanging("N7LEM");
    assert_eq!(read(&mut peer, 20, &routes(&[entry("HB9AK", 60)], None)), fails());
}

#[test]
fn entries_that_arrive_while_the_node_ends_its_turn_fail_the_link() {
    let mut peer = exchanging("N7LEM");
    assert_eq!(read(&mut peer, 20, &ask()), nothing());
    assert_eq!(read(&mut peer, 20, &routes(&[entry("HB9AK", 60)], None)), fails());
}

#[test]
fn a_plus_to_a_node_that_does_not_have_the_turn_fails_the_link() {
    let mut peer = exchanging("DB0FHN");
    assert_eq!(read(&mut peer, 20, &ask()), fails());
}

#[test]
fn a_plus_to_a_node_that_waits_for_the_turn_fails_the_link() {
    let mut peer = exchanging("DB0FHN");
    assert_eq!(owing(&mut peer, 20, &[entry("N7LEM", 123)]), sends([ask()]));
    assert_eq!(read(&mut peer, 21, &ask()), fails());
}

#[test]
fn a_second_plus_fails_the_link() {
    let mut peer = exchanging("N7LEM");
    assert_eq!(read(&mut peer, 20, &ask()), nothing());
    assert_eq!(read(&mut peer, 20, &ask()), fails());
}

#[test]
fn a_plus_with_entries_fails_the_link_whoever_has_the_turn() {
    let message = routes(&[entry("HB9AK", 60)], Some(Suffix::AskForTurn));
    assert_eq!(read(&mut exchanging("N7LEM"), 20, &message), fails());
    assert_eq!(read(&mut exchanging("DB0FHN"), 20, &message), fails());
}

#[test]
fn a_minus_to_a_node_that_has_the_turn_fails_the_link() {
    let mut peer = exchanging("N7LEM");
    assert_eq!(read(&mut peer, 20, &give()), fails());
}

#[test]
fn a_minus_to_a_node_that_ends_its_turn_fails_the_link() {
    let mut peer = exchanging("DB0FHN");
    assert_eq!(read(&mut peer, 20, &give()), nothing());
    assert_eq!(read(&mut peer, 20, &give()), fails());
}

#[test]
fn a_link_that_goes_down_after_the_hello_is_forgotten_and_placed_again_1800_ticks_later() {
    let mut peer = exchanging("N7LEM");
    assert_eq!(peer.went_down(Ticks(20)), tells([News::Forget]));
    assert_eq!(idle(&mut peer, 1819), nothing());
    assert_eq!(idle(&mut peer, 1820), places());
}

#[test]
fn a_link_that_goes_down_before_the_hello_has_nothing_to_forget() {
    for mut peer in [answered("N7LEM"), placed("N7LEM")] {
        assert_eq!(peer.went_down(Ticks(20)), nothing());
        assert_eq!(idle(&mut peer, 1819), nothing());
        assert_eq!(idle(&mut peer, 1820), places());
    }
}

#[test]
fn a_link_that_goes_down_when_the_node_has_dropped_it_changes_nothing() {
    let mut peer = exchanging("N7LEM");
    assert_eq!(read(&mut peer, 20, &give()), fails());
    assert_eq!(peer.went_down(Ticks(50)), nothing());
    assert_eq!(idle(&mut peer, 1819), nothing());
    assert_eq!(idle(&mut peer, 1820), places());
}

#[test]
fn a_turn_that_does_not_come_in_3000_ticks_fails_the_link() {
    let mut peer = exchanging("DB0FHN");
    assert_eq!(owing(&mut peer, 20, &[entry("N7LEM", 123)]), sends([ask()]));
    assert_eq!(idle(&mut peer, 3019), sends([Message::Probe]));
    assert_eq!(idle(&mut peer, 3020), fails());
}

#[test]
fn a_probe_without_an_answer_for_3000_ticks_fails_the_link() {
    let mut peer = probing("N7LEM");
    assert_eq!(idle(&mut peer, 3009), nothing());
    assert_eq!(idle(&mut peer, 3010), fails());
}

#[test]
fn a_node_that_answered_leaves_the_link_when_no_hello_comes_in_600_ticks() {
    let mut peer = answered("N7LEM");
    assert_eq!(idle(&mut peer, 0), sends([our_hello()]));
    assert_eq!(idle(&mut peer, 599), nothing());
    assert_eq!(idle(&mut peer, 600), leaves());
}

#[test]
fn a_node_that_placed_the_link_leaves_it_when_no_hello_comes_in_600_ticks() {
    let mut peer = placed("N7LEM");
    assert_eq!(idle(&mut peer, 599), nothing());
    assert_eq!(idle(&mut peer, 600), leaves());
}

fn greeted_and_left() -> Peer {
    let mut peer = answered("N7LEM");
    assert_eq!(idle(&mut peer, 0), sends([our_hello()]));
    assert_eq!(idle(&mut peer, 600), leaves());
    peer
}

#[test]
fn a_node_that_left_a_link_asks_for_it_1800_ticks_later_and_does_not_greet_twice_on_it() {
    let mut peer = greeted_and_left();
    assert_eq!(idle(&mut peer, 2399), nothing());
    assert_eq!(idle(&mut peer, 2400), places());
    peer.came_up(Ticks(2400), Caller::Remote);
    assert_eq!(idle(&mut peer, 2400), nothing());
    assert_eq!(idle(&mut peer, 2999), nothing());
    assert_eq!(idle(&mut peer, 3000), leaves());
}

#[test]
fn a_hello_that_comes_on_a_link_the_node_has_left_begins_the_exchange() {
    let mut peer = greeted_and_left();
    peer.came_up(Ticks(700), Caller::Remote);
    let range = ssids(Ssid::S0, Ssid::S15);
    assert_eq!(read(&mut peer, 700, &their_hello()), tells([News::Forget, News::Range(range)]));
    assert_eq!(idle(&mut peer, 700), sends([Message::Probe]));
}

#[test]
fn a_node_that_left_a_link_without_greeting_greets_when_it_takes_it_up_again() {
    let mut peer = placed("N7LEM");
    assert_eq!(idle(&mut peer, 600), leaves());
    assert_eq!(idle(&mut peer, 2400), places());
    peer.came_up(Ticks(2400), Caller::Remote);
    assert_eq!(idle(&mut peer, 2400), sends([our_hello()]));
}

#[test]
fn a_node_that_left_a_link_greets_on_a_new_one() {
    let mut peer = greeted_and_left();
    peer.link_is_new();
    peer.came_up(Ticks(700), Caller::Remote);
    assert_eq!(idle(&mut peer, 700), sends([our_hello()]));

    let mut peer = greeted_and_left();
    assert_eq!(idle(&mut peer, 2400), places());
    peer.came_up(Ticks(2404), Caller::Local { took: Ticks(4) });
    let range = ssids(Ssid::S0, Ssid::S15);
    assert_eq!(read(&mut peer, 2410, &their_hello()), tells([News::Forget, News::Range(range)]));
    assert_eq!(idle(&mut peer, 2410), sends([our_hello()]));
}

#[test]
fn a_link_that_is_said_to_be_new_after_the_node_greeted_on_it_is_not_greeted_on_again() {
    let mut peer = answered("N7LEM");
    assert_eq!(idle(&mut peer, 0), sends([our_hello()]));
    peer.link_is_new();
    assert_eq!(idle(&mut peer, 1), nothing());
}

#[test]
fn an_active_neighbor_is_called_at_once_and_again_1800_ticks_after_its_link_failed() {
    let mut peer = kz2x("N7LEM", Role::Active);
    assert_eq!(idle(&mut peer, 0), places());
    assert_eq!(idle(&mut peer, 1), nothing());
    assert_eq!(peer.went_down(Ticks(5)), nothing());
    assert_eq!(idle(&mut peer, 1804), nothing());
    assert_eq!(idle(&mut peer, 1805), places());
}

#[test]
fn a_link_that_takes_more_than_600_ticks_to_come_up_is_failed() {
    let mut peer = kz2x("N7LEM", Role::Active);
    assert_eq!(idle(&mut peer, 0), places());
    assert_eq!(idle(&mut peer, 600), nothing());
    assert_eq!(idle(&mut peer, 601), drops());
    assert_eq!(idle(&mut peer, 2400), nothing());
    assert_eq!(idle(&mut peer, 2401), places());
}

#[test]
fn a_passive_neighbor_is_never_called_and_is_answered_again_at_once() {
    let mut peer = kz2x("N7LEM", Role::Passive);
    assert_eq!(idle(&mut peer, 0), nothing());
    peer.came_up(Ticks(10), Caller::Remote);
    assert_eq!(idle(&mut peer, 10), sends([our_hello()]));
    assert_eq!(peer.went_down(Ticks(20)), nothing());
    assert_eq!(idle(&mut peer, 1820), nothing());
    peer.came_up(Ticks(1821), Caller::Remote);
    assert_eq!(idle(&mut peer, 1821), sends([our_hello()]));
}

#[test]
fn a_reset_is_begun_again_as_the_node_that_answered() {
    let mut peer = placed("N7LEM");
    let _ = read(&mut peer, 5, &their_hello());
    assert_eq!(idle(&mut peer, 5), sends([our_hello()]));
    assert_eq!(peer.was_reset(Ticks(100)), tells([News::Forget]));
    assert_eq!(read(&mut peer, 100, &Message::Probe), nothing());
    assert_eq!(idle(&mut peer, 100), sends([our_hello(), Message::LinkTime(Ticks(0))]));
    let range = ssids(Ssid::S0, Ssid::S15);
    assert_eq!(read(&mut peer, 110, &their_hello()), tells([News::Forget, News::Range(range)]));
    assert_eq!(idle(&mut peer, 110), sends([Message::Probe]));
}

#[test]
fn a_second_hello_starts_the_turns_over_and_is_not_answered() {
    let mut peer = exchanging("DB0FHN");
    let owed = [entry("N7LEM", 123)];
    assert_eq!(owing(&mut peer, 20, &owed), sends([ask()]));
    let range = ssids(Ssid::S0, Ssid::S15);
    assert_eq!(read(&mut peer, 25, &their_hello()), tells([News::Forget, News::Range(range)]));
    assert_eq!(idle(&mut peer, 25), sends([Message::Probe]));
    assert_eq!(owing(&mut peer, 26, &owed), sends([ask()]));
}

#[test]
fn a_second_hello_forgets_a_probe_without_an_answer() {
    let mut peer = probing("N7LEM");
    let _ = read(&mut peer, 3000, &their_hello());
    assert_eq!(idle(&mut peer, 3010), sends([Message::Probe]));
    assert_eq!(read(&mut peer, 3014, &Message::LinkTime(Ticks(0))), cost(4));
}

#[test]
fn the_node_that_placed_the_link_probes_50_ticks_after_a_second_hello() {
    let mut peer = placed("N7LEM");
    let _ = read(&mut peer, 5, &their_hello());
    assert_eq!(idle(&mut peer, 5), sends([our_hello()]));
    assert_eq!(idle(&mut peer, 55), sends([Message::Probe]));
    let _ = read(&mut peer, 60, &their_hello());
    assert_eq!(idle(&mut peer, 109), nothing());
    assert_eq!(idle(&mut peer, 110), sends([Message::Probe]));
}

#[test]
fn a_second_hello_keeps_the_samples_of_the_link_time() {
    let mut peer = exchanging("N7LEM");
    let _ = read(&mut peer, 20, &their_hello());
    assert_eq!(read(&mut peer, 20, &Message::Probe), nothing());
    assert_eq!(idle(&mut peer, 20), sends([Message::LinkTime(Ticks(4)), Message::Probe]));
}

#[test]
fn of_what_comes_before_the_hello_only_a_probe_has_an_effect() {
    let mut peer = answered("N7LEM");
    assert_eq!(read(&mut peer, 0, &routes(&[entry("HB9AK", 60)], None)), nothing());
    assert_eq!(read(&mut peer, 0, &ask()), nothing());
    assert_eq!(read(&mut peer, 0, &Message::LinkTime(Ticks(9))), nothing());
    assert_eq!(read(&mut peer, 0, &Message::Ceiling(LOWERED)), nothing());
    assert_eq!(read(&mut peer, 0, &Message::Probe), nothing());
    assert_eq!(idle(&mut peer, 0), sends([our_hello(), Message::LinkTime(Ticks(0))]));
}

#[test]
fn a_probe_that_comes_before_the_hello_is_answered_after_the_nodes_own_hello() {
    let mut peer = placed("N7LEM");
    assert_eq!(read(&mut peer, 1, &Message::Probe), nothing());
    assert_eq!(idle(&mut peer, 1), nothing());
    let _ = read(&mut peer, 2, &their_hello());
    assert_eq!(idle(&mut peer, 2), sends([our_hello(), Message::LinkTime(Ticks(40))]));
}

#[test]
fn the_node_that_placed_the_link_starts_from_twice_the_time_it_took_to_come_up() {
    let mut peer = placed("N7LEM");
    let _ = read(&mut peer, 100, &their_hello());
    assert_eq!(idle(&mut peer, 100), sends([our_hello()]));
    assert_eq!(idle(&mut peer, 149), nothing());
    assert_eq!(idle(&mut peer, 150), sends([Message::Probe]));
    assert_eq!(read(&mut peer, 151, &Message::Probe), nothing());
    assert_eq!(idle(&mut peer, 151), sends([Message::LinkTime(Ticks(40))]));

    assert_eq!(read(&mut peer, 163, &Message::LinkTime(Ticks(30))), cost(29));
    assert_eq!(read(&mut peer, 164, &Message::Probe), nothing());
    assert_eq!(idle(&mut peer, 164), sends([Message::LinkTime(Ticks(27))]));
    assert_eq!(idle(&mut peer, 1218), nothing());
    assert_eq!(idle(&mut peer, 1219), sends([Message::Probe]));
}

#[test]
fn a_link_time_that_no_probe_asked_for_changes_the_cost_and_adds_no_sample() {
    let mut peer = exchanging("N7LEM");
    assert_eq!(read(&mut peer, 20, &Message::LinkTime(Ticks(9))), cost(7));
    assert_eq!(read(&mut peer, 21, &Message::Probe), nothing());
    assert_eq!(idle(&mut peer, 21), sends([Message::LinkTime(Ticks(4))]));
    assert_eq!(idle(&mut peer, 269), nothing());
    assert_eq!(idle(&mut peer, 270), sends([Message::Probe]));
}

#[test]
fn an_answer_in_the_same_tick_is_a_sample_of_1_and_the_cost_is_1() {
    let mut peer = probing("N7LEM");
    assert_eq!(read(&mut peer, 10, &Message::LinkTime(Ticks(0))), cost(1));
    assert_eq!(idle(&mut peer, 169), nothing());
    assert_eq!(idle(&mut peer, 170), sends([Message::Probe]));
}

#[test]
fn a_sample_is_never_over_4095() {
    let mut peer = probing("N7LEM");
    assert_eq!(read(&mut peer, 5010, &Message::LinkTime(Ticks(0))), cost(4095));
}

#[test]
fn a_cost_of_95_puts_the_next_probe_3168_ticks_after_the_answer() {
    let mut peer = probing("N7LEM");
    assert_eq!(read(&mut peer, 105, &Message::LinkTime(Ticks(0))), cost(95));
    assert_eq!(idle(&mut peer, 3272), nothing());
    assert_eq!(idle(&mut peer, 3273), sends([Message::Probe]));
}

#[test]
fn a_cost_of_96_or_more_puts_the_next_probe_3200_ticks_after_the_answer() {
    let mut peer = probing("N7LEM");
    assert_eq!(read(&mut peer, 106, &Message::LinkTime(Ticks(0))), cost(96));
    assert_eq!(idle(&mut peer, 3305), nothing());
    assert_eq!(idle(&mut peer, 3306), sends([Message::Probe]));

    let mut peer = probing("N7LEM");
    assert_eq!(read(&mut peer, 210, &Message::LinkTime(Ticks(0))), cost(200));
    assert_eq!(idle(&mut peer, 3409), nothing());
    assert_eq!(idle(&mut peer, 3410), sends([Message::Probe]));
}

#[track_caller]
fn assert_sampled(peer: &mut Peer, now: u32, sample: u32, expected: u32) {
    assert_eq!(idle(peer, now), sends([Message::Probe]));
    assert_eq!(read(peer, now + sample, &Message::LinkTime(Ticks(0))), cost(expected));
}

#[test]
fn a_mean_is_rounded_to_the_nearest_tick() {
    let mut peer = probing("N7LEM");
    assert_eq!(read(&mut peer, 20, &Message::LinkTime(Ticks(0))), cost(10));
    assert_sampled(&mut peer, 4_000, 10, 10);
    assert_sampled(&mut peer, 8_000, 11, 10);
    assert_sampled(&mut peer, 12_000, 12, 11);
}

#[test]
fn the_mean_is_of_the_last_sixteen_samples() {
    let mut peer = probing("N7LEM");
    assert_eq!(read(&mut peer, 170, &Message::LinkTime(Ticks(0))), cost(160));
    for nth in 1..15 {
        assert_eq!(idle(&mut peer, nth * 4_000), sends([Message::Probe]));
        let _ = read(&mut peer, nth * 4_000 + 16, &Message::LinkTime(Ticks(0)));
    }
    assert_sampled(&mut peer, 60_000, 16, 25);
    assert_sampled(&mut peer, 64_000, 16, 16);
}

#[test]
fn a_ceiling_owed_is_sent_after_the_hello_and_reported() {
    let mut peer = placed("N7LEM");
    let _ = read(&mut peer, 5, &their_hello());
    assert_eq!(
        owing_ceiling(&mut peer, 5, 0),
        sends_ceiling([our_hello(), Message::Ceiling(LOWERED)])
    );
    assert_eq!(idle(&mut peer, 6), nothing());
}

#[test]
fn a_ceiling_owed_is_not_sent_before_the_nodes_own_hello() {
    let mut peer = placed("N7LEM");
    assert_eq!(owing_ceiling(&mut peer, 1, 0), nothing());
}

#[test]
fn a_ceiling_that_has_no_room_is_not_reported() {
    let mut peer = placed("N7LEM");
    let _ = read(&mut peer, 5, &their_hello());
    assert_eq!(owing_ceiling(&mut peer, 5, 5), sends([our_hello()]));
    assert_eq!(owing_ceiling(&mut peer, 6, 6), nothing());
    assert_eq!(owing_ceiling(&mut peer, 7, 5), sends_ceiling([Message::Ceiling(LOWERED)]));
}

#[test]
fn a_ceiling_is_reported_before_the_entries_sent_after_it() {
    let mut peer = exchanging("N7LEM");
    assert_eq!(read(&mut peer, 20, &ask()), nothing());
    let owed = [entry("DB0FHN", 123)];
    assert_eq!(
        peer.tick(Tick { now: Ticks(20), waiting: 0, ceiling: Some(LOWERED), owed: &owed }),
        Effects {
            messages: vec![Message::Ceiling(LOWERED), routes(&owed, Some(Suffix::GiveTurn))],
            table: vec![News::CeilingSent(LOWERED), News::Sent(owed.to_vec())],
            link: None,
        }
    );
}

#[test]
fn the_neighbors_ceiling_goes_to_the_table() {
    let mut peer = exchanging("N7LEM");
    let ceiling = Ceiling { highest_cost: 2625, resend: true };
    assert_eq!(read(&mut peer, 20, &Message::Ceiling(ceiling)), tells([News::Ceiling(ceiling)]));
}

fn with_everything_due() -> Peer {
    let mut peer = placed("DB0FHN");
    assert_eq!(read(&mut peer, 5, &Message::Probe), nothing());
    let _ = read(&mut peer, 6, &their_hello());
    peer
}

#[test]
fn what_is_due_at_once_goes_as_hello_ceiling_answer_probe_and_routes() {
    let owed = [entry("N7LEM", 123)];
    assert_eq!(
        with_everything_due().tick(Tick {
            now: Ticks(56),
            waiting: 0,
            ceiling: Some(LOWERED),
            owed: &owed
        }),
        sends_ceiling([
            our_hello(),
            Message::Ceiling(LOWERED),
            Message::LinkTime(Ticks(40)),
            Message::Probe,
            ask(),
        ])
    );
}

#[test]
fn no_more_than_six_frames_wait_on_the_link() {
    let mut peer = with_everything_due();
    let owed = [entry("N7LEM", 123)];
    let mut behind =
        |now, waiting, ceiling| peer.tick(Tick { now: Ticks(now), waiting, ceiling, owed: &owed });
    assert_eq!(behind(56, 6, Some(LOWERED)), nothing());
    assert_eq!(
        behind(57, 3, Some(LOWERED)),
        sends_ceiling([our_hello(), Message::Ceiling(LOWERED), Message::LinkTime(Ticks(40))])
    );
    assert_eq!(behind(58, 5, None), sends([Message::Probe]));
    assert_eq!(behind(59, 6, None), nothing());
    assert_eq!(behind(60, 5, None), sends([ask()]));
}

#[test]
fn a_turn_that_takes_more_than_six_messages_ends_with_the_last_of_them() {
    let mut peer = exchanging("N7LEM");
    assert_eq!(read(&mut peer, 20, &ask()), nothing());
    let full = routes(&[withdrawal(); 21], None);
    let last = routes(&[withdrawal(); 21], Some(Suffix::GiveTurn));
    assert_eq!(
        owing(&mut peer, 20, &[withdrawal(); 168]),
        sends_entries(vec![full.clone(); 6], &[withdrawal(); 126])
    );
    assert_eq!(
        owing(&mut peer, 21, &[withdrawal(); 42]),
        sends_entries([full, last], &[withdrawal(); 42])
    );
    assert_eq!(idle(&mut peer, 22), nothing());
}

#[test]
fn entries_are_gathered_for_10_ticks_from_the_first_of_them() {
    let mut peer = exchanging("N7LEM");
    let first = [entry("DB0FHN", 123)];
    let both = [entry("DB0FHN", 123), entry("HB9AK", 60)];
    assert_eq!(owing(&mut peer, 20, &first), nothing());
    assert_eq!(owing(&mut peer, 29, &both), nothing());
    assert_eq!(owing(&mut peer, 30, &both), sends_entries([routes(&both, None)], &both));
    assert_eq!(owing(&mut peer, 31, &first), nothing());
    assert_eq!(owing(&mut peer, 40, &first), nothing());
    assert_eq!(owing(&mut peer, 41, &first), sends_entries([routes(&first, None)], &first));
}

#[test]
fn a_full_message_does_not_wait_for_more_entries() {
    let mut peer = exchanging("N7LEM");
    let full = [withdrawal(); 21];
    assert_eq!(
        owing(&mut peer, 20, &[withdrawal(); 22]),
        sends_entries([routes(&full, None)], &full)
    );
    assert_eq!(owing(&mut peer, 29, &[withdrawal()]), nothing());
    assert_eq!(
        owing(&mut peer, 30, &[withdrawal()]),
        sends_entries([routes(&[withdrawal()], None)], &[withdrawal()])
    );
}

const NEITHER: Permits = Permits { new_routes: false, lower_costs: false };

#[test]
fn new_routes_and_lower_costs_wait_while_a_probe_is_due_or_unanswered() {
    let mut peer = exchanging("N7LEM");
    let both = Permits { new_routes: true, lower_costs: true };
    assert_eq!(peer.permits(Ticks(269), 0), both);
    assert_eq!(peer.permits(Ticks(270), 0), NEITHER);
    assert_eq!(idle(&mut peer, 270), sends([Message::Probe]));
    assert_eq!(peer.permits(Ticks(271), 0), NEITHER);
    assert_eq!(read(&mut peer, 274, &Message::LinkTime(Ticks(0))), cost(4));
    assert_eq!(peer.permits(Ticks(274), 0), both);
}

#[test]
fn new_routes_wait_while_a_frame_waits_on_the_link() {
    let peer = exchanging("N7LEM");
    let lower_costs_only = Permits { new_routes: false, lower_costs: true };
    assert_eq!(peer.permits(Ticks(20), 1), lower_costs_only);
}

#[test]
fn nothing_may_be_announced_before_the_hello() {
    assert_eq!(kz2x("N7LEM", Role::Active).permits(Ticks(0), 0), NEITHER);
    assert_eq!(answered("N7LEM").permits(Ticks(0), 0), NEITHER);
    assert_eq!(placed("N7LEM").permits(Ticks(0), 0), NEITHER);
}
