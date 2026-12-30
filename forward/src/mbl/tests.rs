// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;
use urf_mail::message::testing::{originator, recipient};

fn wanted() -> proposal::Header {
    proposal::Header {
        msg_type: message::Type::Bulletin,
        from: originator("W8AAA"),
        to: recipient("WANT"),
        at_bbs: message::At::new("USA"),
        bid: message::Bid::new("1029_N0XYZ").unwrap(),
    }
}

#[test]
fn a_send_line_names_the_sender_and_the_bid_of_what_is_sent() {
    assert_eq!(parse_send_line("SB WANT @ USA < W8AAA $1029_N0XYZ"), Some(Ok(wanted())));
}

#[test]
fn a_send_line_may_have_its_marks_joined_to_the_names_and_be_in_lowercase() {
    assert_eq!(parse_send_line("sb want @usa <w8aaa $1029_N0XYZ"), Some(Ok(wanted())));
}

#[test]
fn a_recipient_ends_at_the_first_mark() {
    assert_eq!(parse_send_line("SB WANT@USA < W8AAA $1029_N0XYZ"), Some(Ok(wanted())));
    assert_eq!(parse_send_line("SB WANT@ USA < W8AAA $1029_N0XYZ"), Some(Ok(wanted())));
    let header = proposal::Header { at_bbs: None, ..wanted() };
    assert_eq!(parse_send_line("SB WANT<W8AAA $1029_N0XYZ"), Some(Ok(header.clone())));
    assert_eq!(parse_send_line("SB WANT$1029_N0XYZ < W8AAA"), Some(Ok(header)));
}

#[test]
fn a_send_line_without_a_bbs_is_for_a_message_at_no_bbs() {
    let header = proposal::Header { at_bbs: None, ..wanted() };
    assert_eq!(parse_send_line("SB WANT < W8AAA $1029_N0XYZ"), Some(Ok(header)));
}

#[test]
fn a_send_line_without_a_type_is_for_a_personal_message_and_st_for_traffic() {
    let sent = |command: &str| {
        let line = format!("{command} WANT @ USA < W8AAA $1029_N0XYZ");
        parse_send_line(line).map(|read| read.unwrap().msg_type)
    };
    assert_eq!(sent("S"), Some(message::Type::Personal));
    assert_eq!(sent("SP"), Some(message::Type::Personal));
    assert_eq!(sent("ST"), Some(message::Type::Traffic));
    assert_eq!(sent("SR"), None);
}

fn refusal(line: impl AsRef<[u8]>) -> String {
    parse_send_line(line).unwrap().unwrap_err().to_string()
}

#[test]
fn a_send_line_that_lacks_a_name_says_which() {
    assert_eq!(refusal("SB WANT @ USA $1029_N0XYZ"), "MISSING SENDER");
    assert_eq!(refusal("SB WANT @ USA $1029_N0XYZ <"), "MISSING SENDER");
    assert_eq!(refusal("SB WANT @ USA < W8AAA"), "MISSING BID");
    assert_eq!(refusal("SB WANT @ USA < W8AAA $"), "MISSING BID");
    assert_eq!(refusal("SB WANT < W8AAA $1029_N0XYZ @"), "MISSING BBS");
}

#[test]
fn a_send_line_whose_first_name_begins_with_a_mark_lacks_a_recipient() {
    assert_eq!(refusal("SB @ USA < W8AAA $1029_N0XYZ"), "MISSING RECIPIENT");
    assert_eq!(refusal("SB <W8AAA $1029_N0XYZ"), "MISSING RECIPIENT");
}

#[test]
fn a_line_that_marks_neither_a_sender_nor_a_bid_is_a_persons_command() {
    for line in ["S", "SB", "SP VK2DOT", "st VK2DOT@N7LEM", "SB WANT @ USA"] {
        assert_eq!(parse_send_line(line), None, "{line:?}");
    }
}

#[test]
fn a_send_line_with_a_word_that_is_no_name_says_which() {
    assert_eq!(refusal("SB WA\0NT @ USA < W8AAA $1029_N0XYZ"), "INVALID RECIPIENT");
    assert_eq!(refusal("SB WANT @ USA < W8\0AAA $1029_N0XYZ"), "INVALID SENDER");
    assert_eq!(refusal("SB WANT @ U\0SA < W8AAA $1029_N0XYZ"), "INVALID BBS");
    assert_eq!(refusal("SB WANT @ USA < W8AAA $1029_N0XYZ_LONG"), "INVALID BID");
}

#[test]
fn a_send_line_with_a_word_that_nothing_marks_is_refused() {
    assert_eq!(refusal("SB WANT @ USA < W8AAA $1029_N0XYZ more"), "EXTRA WORD");
}

fn word(longest: usize) -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(prop_oneof![0x21u8..0x7f, 0x80u8..], 1..=longest)
}

fn word_without_marks(longest: usize) -> impl Strategy<Value = Vec<u8>> {
    word(longest).prop_filter("has a mark", |word| !word.iter().any(|octet| b"@<$".contains(octet)))
}

fn header() -> impl Strategy<Value = proposal::Header> {
    let kinds = vec![message::Type::Personal, message::Type::Bulletin, message::Type::Traffic];
    (
        prop::sample::select(kinds),
        word(6),
        word_without_marks(6),
        prop::option::of(word(40)),
        word(message::Bid::MAX_LEN),
    )
        .prop_map(|(msg_type, from, to, at, bid)| proposal::Header {
            msg_type,
            from: originator(from),
            to: recipient(to),
            at_bbs: at.map(|at| message::At::new(at).unwrap()),
            bid: message::Bid::new(bid).unwrap(),
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_send_line_written_reads_back(header in header()) {
        prop_assert_eq!(parse_send_line(send_line(&header)), Some(Ok(header)));
    }

    #[test]
    fn any_octets_are_a_send_line_or_are_not(line in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = parse_send_line(&line);
    }
}
