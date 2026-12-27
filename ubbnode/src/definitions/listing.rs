// SPDX-License-Identifier: ISC

use unicode_width::UnicodeWidthChar;
use urf_mail::message::{Destination, Entry};
use urf_mail::octets;

/// A list of message headers as the BBS shows it, or "No messages."
pub(crate) fn message_list(entries: &[Entry]) -> String {
    if entries.is_empty() {
        return "No messages.\n".into();
    }
    let mut out = String::new();
    out.push_str(&listing_line("ID", "Typ", "Stat", "From", "To", "Subject"));
    for Entry { name, header } in entries {
        let to = match &header.dst {
            Destination::Station { to, .. } => octets::lossy(to),
            Destination::Email(address) => address.to_string(),
        };
        out.push_str(&listing_line(
            name.number,
            header.msg_type,
            header.status(),
            cut(&octets::lossy(&header.from.to_bstring()), 10),
            cut(&to, 10),
            cut(&octets::lossy(&header.subject), 40),
        ));
    }
    out
}

fn listing_line(
    id: impl std::fmt::Display,
    kind: impl std::fmt::Display,
    status: impl std::fmt::Display,
    from: &str,
    to: &str,
    subject: &str,
) -> String {
    format!("{id:>5} {kind:<3} {status:<4} {from:<10} {to:<10} {subject}\n")
}

pub(crate) fn cut(s: &str, max: usize) -> &str {
    let mut width = 0;
    for (i, ch) in s.char_indices() {
        width += ch.width().unwrap_or(1);
        if width > max {
            return &s[..i];
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listing_shows_the_number_in_its_area_and_whom_each_message_is_to() {
        use urf_mail::message::testing::{NOW, entry, header};
        use urf_mail::message::{Header, Type};
        let letter = header(1041, Type::Personal, "N7LEM", "K1ABC", "Hi", NOW);
        let email = Header {
            dst: Destination::Email("John.Doe@example.com".parse().unwrap()),
            ..header(1042, Type::Personal, "N7LEM", "K1ABC", "Lunch", NOW)
        };
        let listed = [
            entry("N7LEM/SENT/11", letter.clone()),
            entry("N7LEM/SENT/12", email),
            entry("K1ABC/7", letter),
        ];
        assert_eq!(
            message_list(&listed),
            concat!(
                "   ID Typ Stat From       To         Subject\n",
                "   11 P   N    N7LEM      K1ABC      Hi\n",
                "   12 P   N    N7LEM      John.Doe@e Lunch\n",
                "    7 P   N    N7LEM      K1ABC      Hi\n",
            )
        );
    }

    #[test]
    fn a_listing_shows_the_octets_of_a_message_that_are_not_utf_8() {
        use urf_mail::message::testing::{NOW, entry, header, originator, station};
        use urf_mail::message::{Header, Type};
        let bulletin = Header {
            from: originator(b"j\xF6rg"),
            dst: station(b"m\xFCnchen-ost", ""),
            subject: b"Tr\xE8s bien".into(),
            ..header(7, Type::Bulletin, "N7LEM", "WX", "", NOW)
        };
        assert_eq!(
            message_list(&[entry("WX/7", bulletin)]),
            [
                &b"   ID Typ Stat From       To         Subject\n"[..],
                b"    7 B   N    J\xF6RG       M\xFCNCHEN-OS Tr\xE8s bien\n",
            ]
            .concat()
        );
    }
}
