// SPDX-License-Identifier: ISC

use super::*;
use crate::station::testing::who;

fn cost(ticks: u32) -> Announcement {
    Announcement::Cost(NonZeroU32::new(ticks).expect("a cost is at least 1"))
}

fn entry(callsign: &str, lowest: Ssid, highest: Ssid, announcement: Announcement) -> Entry {
    let ssids = SsidRange::new(lowest, highest).expect("the lowest first");
    Entry { callsign: who(callsign), ssids, announcement }
}

fn db0fhn() -> Entry {
    entry("DB0FHN", Ssid::S0, Ssid::S15, cost(123))
}

fn kz2x() -> Entry {
    entry("KZ2X", Ssid::S1, Ssid::S2, cost(450))
}

fn routes(entries: Vec<Entry>, suffix: Option<Suffix>) -> Message {
    Message::Routes(Routes { entries, suffix })
}

#[track_caller]
fn assert_wire(message: &Message, octets: &[u8]) {
    assert_eq!(message.encode(), octets);
    assert_eq!(Message::parse(octets).as_ref(), Ok(message));
}

#[track_caller]
fn assert_malformed(octets: &[u8], at: usize) {
    assert_eq!(Message::parse(octets), Err(Error::Malformed { at }));
}

#[test]
fn a_hello_is_the_highest_ssid_two_spaces_and_the_flags() {
    let hello = Hello { highest: Ssid::S10, flags: Flags::new().with_extended(true) };
    assert_wire(&Message::Hello(hello), &[0x30, 0x3A, 0x20, 0x20, 0x22, 0x0D]);
}

#[test]
fn a_hello_is_read_from_its_first_five_octets() {
    let hello = Message::Hello(Hello { highest: Ssid::S15, flags: Flags::new() });
    assert_eq!(Message::parse(b"0?   "), Ok(hello.clone()));
    assert_eq!(Message::parse(b"0?   and more\r\n"), Ok(hello));
}

#[test]
fn the_flags_of_a_hello_are_0x20_with_a_bit_for_each_thing_offered() {
    assert_eq!(Flags::new().into_bits(), 0x20);
    assert_eq!(Flags::new().with_compression(true).into_bits(), 0x21);
    assert_eq!(Flags::new().with_extended(true).into_bits(), 0x22);
    let both = Flags::from_bits(0x23);
    assert!(both.extended());
    assert!(both.compression());
    let neither = Flags::from_bits(0x20);
    assert!(!neither.extended());
    assert!(!neither.compression());
}

#[test]
fn flags_nobody_has_defined_are_written_back_as_they_came() {
    let hello = Hello { highest: Ssid::S0, flags: Flags::from_bits(0xC6) };
    assert_wire(&Message::Hello(hello), &[0x30, 0x30, 0x20, 0x20, 0xC6, 0x0D]);
}

#[test]
fn a_hello_whose_ssid_is_not_0x30_to_0x3f_cannot_be_read() {
    assert_malformed(b"0/  \"\r", 1);
    assert_malformed(b"0@  \"\r", 1);
}

#[test]
fn a_hello_without_its_two_spaces_or_its_flags_cannot_be_read() {
    assert_malformed(b"05x \"\r", 2);
    assert_malformed(b"05 x\"\r", 3);
    assert_malformed(b"05  ", 4);
}

#[test]
fn a_link_time_is_the_mean_round_trip_in_ticks() {
    assert_wire(&Message::LinkTime(Ticks(37)), b"137\r");
    assert_wire(&Message::LinkTime(Ticks(0)), b"10\r");
    assert_wire(&Message::LinkTime(Ticks(4_294_967_295)), b"14294967295\r");
}

#[test]
fn a_number_may_have_any_count_of_digits() {
    let octets = b"1000000000000000000000037\r";
    assert_eq!(Message::parse(octets), Ok(Message::LinkTime(Ticks(37))));
}

#[test]
fn a_link_time_that_is_not_a_number_and_a_carriage_return_cannot_be_read() {
    assert_malformed(b"1\r", 1);
    assert_malformed(b"1-37\r", 1);
    assert_malformed(b"1+37\r", 1);
    assert_malformed(b"137", 3);
    assert_malformed(b"137 \r", 3);
    assert_malformed(b"137\r\n", 4);
}

#[test]
fn a_number_too_large_to_hold_makes_the_message_unreadable() {
    assert_malformed(b"14294967296\r", 1);
    assert_malformed(b"44294967296 \r", 1);
    assert_malformed(b"3DB0FHN0?4294967296 \r", 9);
}

#[test]
fn a_probe_is_201_octets() {
    let mut octets = [b' '; 201];
    octets[0] = b'2';
    octets[200] = b'\r';
    assert_wire(&Message::Probe, &octets);
}

#[test]
fn any_message_that_begins_with_2_is_a_probe() {
    assert_eq!(Message::parse(b"2"), Ok(Message::Probe));
    assert_eq!(Message::parse(b"2 anything at all"), Ok(Message::Probe));
}

#[test]
fn a_routes_message_is_its_entries() {
    assert_wire(&routes(vec![db0fhn(), kz2x()], None), b"3DB0FHN0?123 KZ2X  12450 \r");
}

#[test]
fn a_suffix_of_plus_asks_for_the_turn() {
    assert_wire(&routes(vec![], Some(Suffix::AskForTurn)), b"3+\r");
}

#[test]
fn a_suffix_of_minus_gives_the_turn() {
    assert_wire(&routes(vec![db0fhn()], Some(Suffix::GiveTurn)), b"3DB0FHN0?123 -\r");
    assert_wire(&routes(vec![], Some(Suffix::GiveTurn)), b"3-\r");
}

#[test]
fn a_suffix_of_colon_lets_new_routes_be_sent_again() {
    assert_wire(&routes(vec![], Some(Suffix::Resume)), b"3:\r");
}

#[test]
fn a_suffix_of_semicolon_stops_new_routes() {
    assert_wire(&routes(vec![], Some(Suffix::Pause)), b"3;\r");
}

#[test]
fn a_cost_of_0_withdraws_the_destination() {
    let withdrawn = entry("DB0FHN", Ssid::S3, Ssid::S3, Announcement::Withdrawal);
    assert_wire(&routes(vec![withdrawn], None), b"3DB0FHN330 \r");
}

#[test]
fn a_cost_above_10000_is_read_as_it_came() {
    let dear = entry("DB0FHN", Ssid::S0, Ssid::S15, cost(10_001));
    assert_wire(&routes(vec![dear], None), b"3DB0FHN0?10001 \r");
}

#[test]
fn an_entry_whose_ssids_are_not_0x30_to_0x3f_is_left_out() {
    let kept = routes(vec![kz2x()], Some(Suffix::GiveTurn));
    assert_eq!(Message::parse(b"3DB0FHN/?123 KZ2X  12450 -\r"), Ok(kept.clone()));
    assert_eq!(Message::parse(b"3DB0FHN0@123 KZ2X  12450 -\r"), Ok(kept));
}

#[test]
fn an_entry_whose_highest_ssid_is_under_its_lowest_is_left_out() {
    let octets = b"3KZ2X  12450 DB0FHN54123 \r";
    assert_eq!(Message::parse(octets), Ok(routes(vec![kz2x()], None)));
}

#[test]
fn an_entry_whose_callsign_is_lower_case_is_read_in_upper_case() {
    let octets = b"3db0fhn0?123 KZ2X  12450 \r";
    assert_eq!(Message::parse(octets), Ok(routes(vec![db0fhn(), kz2x()], None)));
}

#[test]
fn an_entry_whose_callsign_is_blank_or_not_padded_with_spaces_at_its_end_is_left_out() {
    let kept = routes(vec![kz2x()], None);
    assert_eq!(Message::parse(b"3      0?123 KZ2X  12450 \r"), Ok(kept.clone()));
    assert_eq!(Message::parse(b"3  KZ2X0?123 KZ2X  12450 \r"), Ok(kept.clone()));
    assert_eq!(Message::parse(b"3KZ 2X 0?123 KZ2X  12450 \r"), Ok(kept.clone()));
    assert_eq!(Message::parse(b"3KZ2X\t\t0?123 KZ2X  12450 \r"), Ok(kept));
}

#[test]
fn a_routes_message_with_an_entry_that_has_no_cost_cannot_be_read() {
    assert_malformed(b"3KZ2X  12450 DB0FHN0? \r", 21);
}

#[test]
fn a_routes_message_with_an_entry_that_has_no_space_after_its_cost_cannot_be_read() {
    assert_malformed(b"3KZ2X  12450 DB0FHN0?123\r", 24);
}

#[test]
fn an_entry_that_would_be_left_out_still_needs_its_cost_and_space() {
    assert_malformed(b"3KZ 2X 0? KZ2X  12450 \r", 9);
    assert_malformed(b"3KZ 2X 0?123KZ2X  12450 \r", 12);
}

#[test]
fn a_routes_message_without_its_carriage_return_cannot_be_read() {
    assert_malformed(b"3", 1);
    assert_malformed(b"3DB0FHN0?123 ", 13);
}

fn encoded(messages: Vec<Routes>) -> Vec<Vec<u8>> {
    messages.into_iter().map(|message| Message::Routes(message).encode()).collect()
}

#[test]
fn nothing_to_send_is_no_message_and_a_suffix_alone_is_one() {
    assert_eq!(encoded(Routes::pack([], None)), Vec::<Vec<u8>>::new());
    assert_eq!(encoded(Routes::pack([], Some(Suffix::GiveTurn))), [b"3-\r"]);
}

#[test]
fn a_new_message_starts_once_the_one_before_has_passed_202_octets() {
    let eleven_octets = entry("DB0FHN", Ssid::S0, Ssid::S15, cost(12));
    let messages = Routes::pack([eleven_octets; 20], Some(Suffix::GiveTurn));
    assert_eq!(
        encoded(messages),
        [format!("3{}\r", "DB0FHN0?12 ".repeat(19)).into_bytes(), b"3DB0FHN0?12 -\r".to_vec(),]
    );
}

#[test]
fn a_message_that_passes_202_octets_with_the_last_entry_is_the_last() {
    let eleven_octets = entry("DB0FHN", Ssid::S0, Ssid::S15, cost(12));
    let messages = Routes::pack([eleven_octets; 19], Some(Suffix::GiveTurn));
    assert_eq!(encoded(messages), [format!("3{}-\r", "DB0FHN0?12 ".repeat(19)).into_bytes()]);
}

#[test]
fn a_message_of_exactly_202_octets_takes_one_more_entry() {
    let ten_octets = entry("DB0FHN", Ssid::S0, Ssid::S15, cost(1));
    let eleven_octets = entry("KZ2X", Ssid::S1, Ssid::S2, cost(45));
    let mut entries = vec![eleven_octets];
    entries.extend([ten_octets; 21]);
    assert_eq!(
        encoded(Routes::pack(entries, None)),
        [
            format!("3KZ2X  1245 {}\r", "DB0FHN0?1 ".repeat(20)).into_bytes(),
            b"3DB0FHN0?1 \r".to_vec(),
        ]
    );
}

#[test]
fn a_message_is_full_once_it_has_passed_202_octets() {
    let ten_octets = entry("DB0FHN", Ssid::S0, Ssid::S15, cost(1));
    let eleven_octets = entry("KZ2X", Ssid::S1, Ssid::S2, cost(45));
    let twelve_octets = entry("KZ2X", Ssid::S1, Ssid::S2, cost(450));
    let mut entries = vec![ten_octets; 19];
    entries.push(eleven_octets);
    assert!(!Routes { entries, suffix: None }.is_full());
    let mut entries = vec![ten_octets; 19];
    entries.push(twelve_octets);
    assert!(Routes { entries, suffix: None }.is_full());
}

#[test]
fn ticks_add_and_subtract() {
    assert_eq!(Ticks(1800) + Ticks(5), Ticks(1805));
    assert_eq!(Ticks(1805) - Ticks(5), Ticks(1800));
}

#[test]
fn a_ceiling_that_ends_in_a_space_is_only_the_cost() {
    let ceiling = Ceiling { highest_cost: 3000, resend: false };
    assert_wire(&Message::Ceiling(ceiling), b"43000 \r");
}

#[test]
fn a_ceiling_that_ends_in_an_exclamation_mark_has_every_route_sent_again() {
    let ceiling = Ceiling { highest_cost: 2625, resend: true };
    assert_wire(&Message::Ceiling(ceiling), b"42625!\r");
}

#[test]
fn a_ceiling_without_its_cost_or_its_ending_cannot_be_read() {
    assert_malformed(b"4 \r", 1);
    assert_malformed(b"43000\r", 5);
    assert_malformed(b"43000?\r", 5);
    assert_malformed(b"43000 ", 6);
    assert_malformed(b"43000 !\r", 6);
}

#[test]
fn a_message_that_begins_with_any_other_octet_is_unknown() {
    assert_eq!(Message::parse(b"6DB0FHN\r"), Err(Error::Unknown(b'6')));
    assert_eq!(Message::parse(b"7\r"), Err(Error::Unknown(b'7')));
    assert_eq!(Message::parse(&[0x00, 0x0D]), Err(Error::Unknown(0x00)));
}

#[test]
fn no_octets_are_no_message() {
    assert_malformed(b"", 0);
}

#[test]
fn an_error_says_what_is_wrong() {
    assert_eq!(Error::Unknown(b'6').to_string(), "unknown FlexNet message: first octet 0x36");
    assert_eq!(Error::Malformed { at: 9 }.to_string(), "FlexNet message cannot be read at octet 9");
}

fn relaxed(octets: &[u8]) -> Result<Message, Error> {
    Message::parse_under(Rules::Relaxed, octets)
}

#[test]
fn a_hello_without_flags_is_read_under_relaxed_rules_alone() {
    let hello = Message::HelloWithoutFlags(Ssid::S15);
    assert_eq!(hello.encode(), b"0?%!\r");
    for octets in [&b"0?%!\r"[..], b"0?  \r", b"0?%\r", b"0?\r"] {
        assert_eq!(relaxed(octets), Ok(hello.clone()));
    }
    assert_malformed(b"0?%!\r", 2);
    assert_malformed(b"0?\r", 2);
}

#[test]
fn the_flags_of_a_hello_are_its_fifth_octet_under_relaxed_rules() {
    let hello =
        |flags| Ok(Message::Hello(Hello { highest: Ssid::S15, flags: Flags::from_bits(flags) }));
    assert_eq!(relaxed(b"0?%!\x22\r"), hello(0x22));
    assert_eq!(relaxed(b"0?%!\x20 and more\r"), hello(0x20));
    assert_eq!(relaxed(b"0?   \r"), hello(0x20));
    assert_eq!(relaxed(b"0?   "), hello(0x20));
    assert_malformed(b"0?%!\x22\r", 2);
}

#[test]
fn a_hello_needs_its_ssid_and_its_carriage_return_under_relaxed_rules() {
    assert_eq!(relaxed(b"0@%!\r"), Err(Error::Malformed { at: 1 }));
    assert_eq!(relaxed(b"0?%!"), Err(Error::Malformed { at: 2 }));
}

#[test]
fn a_link_time_above_4095_counts_as_4095_under_relaxed_rules() {
    for octets in [&b"14095\r"[..], b"14096\r", b"14294967296\r"] {
        assert_eq!(relaxed(octets), Ok(Message::LinkTime(Ticks(4095))));
    }
    assert_eq!(relaxed(b"14094\r"), Ok(Message::LinkTime(Ticks(4094))));
    assert_eq!(Message::parse(b"14096\r"), Ok(Message::LinkTime(Ticks(4096))));
}

#[test]
fn a_ceiling_may_lack_its_last_character_under_relaxed_rules() {
    let ceiling = |resend| Ok(Message::Ceiling(Ceiling { highest_cost: 3000, resend }));
    assert_eq!(relaxed(b"43000\r"), ceiling(false));
    assert_eq!(relaxed(b"43000 \r"), ceiling(false));
    assert_eq!(relaxed(b"43000!\r"), ceiling(true));
    assert_eq!(relaxed(b"43000?\r"), Err(Error::Malformed { at: 5 }));
}

#[test]
fn a_ceiling_above_10000_counts_as_10000_under_relaxed_rules() {
    let highest = Ok(Message::Ceiling(Ceiling { highest_cost: 10_000, resend: true }));
    assert_eq!(relaxed(b"410000!\r"), highest);
    assert_eq!(relaxed(b"410001!\r"), highest);
    assert_eq!(relaxed(b"44294967296!\r"), highest);
    let as_it_came = Ok(Message::Ceiling(Ceiling { highest_cost: 10_001, resend: true }));
    assert_eq!(Message::parse(b"410001!\r"), as_it_came);
}

#[test]
fn an_entry_that_cannot_be_read_is_skipped_to_the_next_space_under_relaxed_rules() {
    let asking = Ok(routes(vec![kz2x()], Some(Suffix::AskForTurn)));
    assert_eq!(relaxed(b"3DB0FHN0? KZ2X  12450 +\r"), asking);
    assert_eq!(relaxed(b"3W1AW  0?1x3 KZ2X  12450 +\r"), asking);
    assert_eq!(relaxed(b"3KZ2X  12450 DB0FHN0? +\r"), asking);
    assert_malformed(b"3DB0FHN0? KZ2X  12450 +\r", 9);
    assert_malformed(b"3W1AW  0?1x3 KZ2X  12450 +\r", 10);
}

#[test]
fn a_last_entry_without_its_space_is_skipped_and_the_suffix_counts_under_relaxed_rules() {
    let giving = Ok(routes(vec![kz2x()], Some(Suffix::GiveTurn)));
    assert_eq!(relaxed(b"3KZ2X  12450 DB0FHN0?123-\r"), giving);
    assert_eq!(relaxed(b"3KZ2X  12450 DB0-\r"), giving);
    assert_malformed(b"3KZ2X  12450 DB0FHN0?123-\r", 24);
}

#[test]
fn an_entry_left_out_under_the_rules_is_left_out_under_relaxed_rules() {
    let giving = Ok(routes(vec![kz2x()], Some(Suffix::GiveTurn)));
    assert_eq!(relaxed(b"3DB0FHN/?123 KZ2X  12450 -\r"), giving);
    assert_eq!(relaxed(b"3DB0FHN54123 KZ2X  12450 -\r"), giving);
}

#[test]
fn a_routes_message_may_be_empty_and_needs_its_carriage_return_under_relaxed_rules() {
    assert_eq!(relaxed(b"3\r"), Ok(routes(vec![], None)));
    assert_eq!(relaxed(b"3+\r"), Ok(routes(vec![], Some(Suffix::AskForTurn))));
    assert_eq!(relaxed(b"3KZ2X  12450 +"), Err(Error::Malformed { at: 1 }));
}

#[test]
fn a_cost_above_10000_withdraws_the_destination_under_relaxed_rules() {
    let withdrawn = entry("DB0FHN", Ssid::S0, Ssid::S15, Announcement::Withdrawal);
    let dearest = entry("DB0FHN", Ssid::S0, Ssid::S15, cost(10_000));
    assert_eq!(relaxed(b"3DB0FHN0?10000 \r"), Ok(routes(vec![dearest], None)));
    assert_eq!(relaxed(b"3DB0FHN0?10001 \r"), Ok(routes(vec![withdrawn], None)));
    assert_eq!(relaxed(b"3DB0FHN0?4294967296 \r"), Ok(routes(vec![withdrawn], None)));
}
