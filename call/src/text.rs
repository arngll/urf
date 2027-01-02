// SPDX-License-Identifier: ISC

const CODE_PAGE_437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»\
                             ░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
                             αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

#[derive(Debug, Default)]
pub(crate) struct Decoder {
    unfinished: Vec<u8>,
}

impl Decoder {
    pub(crate) fn decode(&mut self, octets: &[u8]) -> String {
        let mut all = std::mem::take(&mut self.unfinished);
        all.extend_from_slice(octets);
        let mut text = String::new();
        for line in all.split_inclusive(|octet| matches!(octet, b'\r' | b'\n')) {
            match std::str::from_utf8(line) {
                Ok(line) => text.push_str(line),
                Err(why) if why.error_len().is_none() => {
                    let (whole, unfinished) = line.split_at(why.valid_up_to());
                    text.push_str(&String::from_utf8_lossy(whole));
                    self.unfinished = unfinished.to_vec();
                }
                Err(_) => text.extend(line.iter().map(|octet| in_code_page_437(*octet))),
            }
        }
        text
    }

    pub(crate) fn finish(&mut self) -> String {
        self.unfinished.drain(..).map(in_code_page_437).collect()
    }
}

fn in_code_page_437(octet: u8) -> char {
    let upper = octet.checked_sub(0x80).map(usize::from);
    upper.and_then(|at| CODE_PAGE_437.chars().nth(at)).unwrap_or(char::from(octet))
}

pub(crate) fn shown(octets: &[u8]) -> String {
    let mut decoder = Decoder::default();
    let text = decoder.decode(octets) + &decoder.finish();
    text.chars().map(|ch| if ch == '\t' { ' ' } else { ch }).filter(|ch| !ch.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_page_437_has_a_character_for_each_octet_above_ascii() {
        assert_eq!(CODE_PAGE_437.chars().count(), 128);
        assert_eq!(in_code_page_437(0x80), 'Ç');
        assert_eq!(in_code_page_437(0xB0), '░');
        assert_eq!(in_code_page_437(0xC4), '─');
        assert_eq!(in_code_page_437(0xDB), '█');
        assert_eq!(in_code_page_437(0xE1), 'ß');
        assert_eq!(in_code_page_437(0xFE), '■');
    }

    #[test]
    fn a_line_in_utf_8_is_read_as_such_and_any_other_line_as_code_page_437() {
        let mut decoder = Decoder::default();
        assert_eq!(decoder.decode("Grüße".as_bytes()), "Grüße");
        assert_eq!(decoder.decode(b"Gr\x81\xe1e"), "Grüße");
        assert_eq!(decoder.decode(b"\xda\xc4\xc4\xbf\rGr\xc3\xbc\xc3\x9fe"), "┌──┐\rGrüße");
    }

    #[test]
    fn a_character_divided_between_two_arrivals_is_read_whole() {
        let mut decoder = Decoder::default();
        assert_eq!(decoder.decode(b"Gr\xc3"), "Gr");
        assert_eq!(decoder.decode(b"\xbc\xc3\x9fe"), "üße");
        assert_eq!(decoder.decode(b"\xe2\x94"), "");
        assert_eq!(decoder.decode(b"\x80"), "─");
    }

    #[test]
    fn an_octet_that_began_no_character_is_read_when_the_next_one_shows_it() {
        let mut decoder = Decoder::default();
        assert_eq!(decoder.decode(b"\xc4"), "");
        assert_eq!(decoder.decode(b"\r"), "─\r");
        assert_eq!(decoder.decode(b"\xc4"), "");
        assert_eq!(decoder.finish(), "─");
        assert_eq!(decoder.finish(), "");
    }

    #[test]
    fn a_control_character_is_not_shown_and_a_tab_is_a_space() {
        assert_eq!(shown(b"\x1b[2Jno\troom\x07\r\n"), "[2Jno room");
        assert_eq!(shown("\u{9b}2J".as_bytes()), "2J");
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;

        fn divided(octets: &[u8], at: usize) -> String {
            let (first, second) = octets.split_at(at % (octets.len() + 1));
            let mut decoder = Decoder::default();
            decoder.decode(first) + &decoder.decode(second) + &decoder.finish()
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn any_octets_are_shown_wherever_they_are_divided(
                octets in prop::collection::vec(any::<u8>(), 0..64),
                at in any::<usize>(),
            ) {
                divided(&octets, at);
            }

            #[test]
            fn text_in_utf_8_reads_the_same_wherever_it_is_divided(
                text in any::<String>(),
                at in any::<usize>(),
            ) {
                prop_assert_eq!(divided(text.as_bytes(), at), text);
            }
        }
    }
}
