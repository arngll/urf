// SPDX-License-Identifier: ISC

use bstr::{BStr, BString, ByteSlice};
use urf_mail::message::{Destination, Entry};
use urf_mail::octets;

const HEADINGS: &str = "   ID Typ Stat From       To         Subject\n";

/// A list of message headers as the BBS shows it, or "No messages."
pub(crate) fn message_list(entries: &[Entry]) -> BString {
    if entries.is_empty() {
        return "No messages.\n".into();
    }
    std::iter::once(HEADINGS.into())
        .chain(entries.iter().map(listing_line))
        .collect::<Vec<_>>()
        .concat()
        .into()
}

fn listing_line(Entry { name, header }: &Entry) -> BString {
    let to = match &header.dst {
        Destination::Station { to, .. } => to.as_bstr().to_owned(),
        Destination::Email(address) => address.to_string().into(),
    };
    let numbered = format!("{:>5} {:<3} {:<4} ", name.number, header.msg_type, header.status());
    let from = column(header.from.to_bstring().as_bstr(), 10);
    let subject = octets::cut(&header.subject, 40);
    [numbered.as_bytes(), &from, b" ", &column(to.as_bstr(), 10), b" ", subject, b"\n"]
        .concat()
        .into()
}

fn column(text: &BStr, width: usize) -> BString {
    octets::padded(octets::cut(text, width), width)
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
