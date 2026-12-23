// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::telnet::{DO_LINEMODE, Request, Verb, WILL_ECHO, WONT_ECHO};
use super::{Character, Ends, Input, Stream};

const LINES: Ends<'_> = Ends { eol: b"\r\n", translated: true, telnet: false };
const TELNET: Ends<'_> = Ends { telnet: true, ..LINES };

fn read(octets: &[u8], ends: &Ends<'_>) -> (Vec<Character>, Vec<Request>) {
    let mut input = Input::default();
    let requests = octets.iter().filter_map(|&octet| input.hear(octet, ends)).collect();
    (std::iter::from_fn(|| input.next()).collect(), requests)
}

fn characters(text: &str) -> Vec<Character> {
    let character = |octet| match octet {
        b'\n' => Character::EndOfLine,
        _ => Character::Octet(octet),
    };
    text.bytes().map(character).collect()
}

#[test]
fn an_end_of_line_of_two_octets_is_one_character_and_half_of_one_is_itself() {
    assert_eq!(read(b"a\r\nb", &LINES).0, characters("a\nb"));
    assert_eq!(read(b"a\rb", &LINES).0, characters("a\rb"));
    assert_eq!(read(b"\r\r\n", &LINES).0, characters("\r\n"));
}

#[test]
fn half_an_end_of_line_waits_for_the_next_octet_or_the_end() {
    let mut input = Input::default();
    input.hear(b'\r', &LINES);
    assert_eq!(input.next(), None);
    input.end(&LINES);
    assert_eq!(input.next(), Some(Character::Octet(b'\r')));
    assert_eq!(input.next(), None);
}

#[test]
fn without_translation_every_octet_is_itself() {
    let raw = Ends { translated: false, ..LINES };
    let expected = [Character::Octet(b'\r'), Character::Octet(b'\n')];
    assert_eq!(read(b"\r\n", &raw).0, expected);
}

#[test]
fn telnet_commands_are_taken_out_and_requests_reported() {
    let octets = b"a\xff\xf1b\xff\xfa\x18\x01\xff\xff\xff\xf0c\xff\xff\xff\xfb\x18\xff\xfe\x01";
    let (heard, requests) = read(octets, &TELNET);
    let mut expected = characters("abc");
    expected.push(Character::Octet(0xff));
    assert_eq!(heard, expected);
    let will = Request { verb: Verb::Will, option: 24 };
    assert_eq!(requests, [will, Request { verb: Verb::Dont, option: 1 }]);
}

#[test]
fn a_return_and_a_null_end_a_line_in_telnet() {
    assert_eq!(read(b"a\r\0b\0", &TELNET).0, characters("a\nb\0"));
    assert_eq!(read(b"a\r\0", &LINES).0, characters("a\r\0"));
    let at_return = Ends { eol: b"\r", ..TELNET };
    assert_eq!(read(b"a\r\0b", &at_return).0, characters("a\nb"));
}

fn stream() -> Stream {
    Stream::new(0, 1, 256, b"\r\n").unwrap()
}

#[test]
fn a_stream_has_an_end_of_line_of_one_to_three_octets_and_packets_of_at_most_4096() {
    assert_eq!(stream().eol(), b"\r\n");
    assert_eq!(Stream::new(0, 1, 4096, b"\r\n\n").unwrap().eol(), b"\r\n\n");
    assert!(Stream::new(0, 1, 256, b"").is_none());
    assert!(Stream::new(0, 1, 256, b"\r\n\r\n").is_none());
    assert!(Stream::new(0, 1, 0, b"\r").is_none());
    assert!(Stream::new(0, 1, 4097, b"\r").is_none());
}

#[test]
fn the_mode_decides_which_character_ends_a_line_and_what_the_program_is_given_for_it() {
    let feed = Character::Octet(b'\n');
    let text = stream();
    assert!(text.ends().translated);
    assert_eq!(text.character(10), Character::EndOfLine);
    assert_eq!(text.character(0o21271), Character::EndOfLine);
    assert_eq!(text.value(Character::EndOfLine), 10);
    assert!(text.ends_line(feed));

    let binary = Stream { eolmode: 1, ..stream() };
    assert!(!binary.ends().translated);
    assert_eq!(binary.character(10), feed);
    assert!(binary.ends_line(feed));

    let gateway = Stream { eolmode: 2, ..stream() };
    assert!(gateway.ends().translated);
    assert_eq!(gateway.character(10), feed);
    assert_eq!(gateway.value(Character::EndOfLine), 0o21271);
    assert!(!gateway.ends_line(feed));
    assert!(gateway.ends_line(Character::EndOfLine));
}

#[test]
fn telnet_options_are_refused_but_the_two_the_stream_offers() {
    let request = |verb, option| Request { verb, option };
    let mut stream = stream();
    assert_eq!(request(Verb::Will, 24).answer(&mut stream), [255, 254, 24]);
    assert_eq!(request(Verb::Do, 3).answer(&mut stream), [255, 252, 3]);
    assert_eq!(request(Verb::Do, 1).answer(&mut stream), [255, 252, 1]);
    assert_eq!(request(Verb::Will, 34).answer(&mut stream), [255, 254, 34]);

    (stream.tn_echo, stream.tn_linemode) = (1, 1);
    assert_eq!(request(Verb::Do, 1).answer(&mut stream), []);
    assert_eq!(request(Verb::Will, 34).answer(&mut stream), [255, 250, 34, 1, 1, 255, 240]);

    assert_eq!(request(Verb::Dont, 1).answer(&mut stream), []);
    assert_eq!(request(Verb::Wont, 34).answer(&mut stream), []);
    assert_eq!((stream.tn_echo, stream.tn_linemode), (0, 0));
}

#[test]
fn what_the_stream_offers_is_written_as_telnet_commands() {
    assert_eq!(WILL_ECHO, [255, 251, 1]);
    assert_eq!(WONT_ECHO, [255, 252, 1]);
    assert_eq!(DO_LINEMODE, [255, 253, 34]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn untranslated_input_is_unchanged(octets in proptest::collection::vec(any::<u8>(), 0..64)) {
        let raw = Ends { translated: false, ..LINES };
        let expected: Vec<Character> = octets.iter().copied().map(Character::Octet).collect();
        prop_assert_eq!(read(&octets, &raw).0, expected);
    }

    #[test]
    fn telnet_input_of_any_octets_is_no_longer_than_they_are(
        octets in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        prop_assert!(read(&octets, &TELNET).0.len() <= octets.len());
    }
}
