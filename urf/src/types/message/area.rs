// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::types::message::testing::{NOW, header, station};
    use crate::types::message::{Destination, Header, New, Type};
    use crate::types::station::testing::who;

    fn number(n: u32) -> Number {
        Number::new(n).unwrap()
    }

    fn span(first: u32, last: u32) -> Span {
        Span::new(number(first), number(last)).unwrap()
    }

    fn numbered(area: &str, spans: &[(u32, u32)]) -> Numbered {
        Numbered {
            area: area.into(),
            spans: spans.iter().map(|&(first, last)| span(first, last)).collect(),
        }
    }

    fn placed(text: &str, current: &str) -> Selection {
        let numbers = text.parse::<Numbers>().unwrap();
        Selection::Numbered(vec![numbers.placed(&current.into(), &who("N7LEM"))])
    }

    #[test]
    fn a_number_starts_at_one() {
        assert_eq!(Number::new(0), None);
        assert_eq!(number(1), Number::FIRST);
        assert_eq!(number(42).get(), 42);
        assert_eq!(number(42).to_string(), "42");
        assert_eq!("42".parse(), Ok(number(42)));
        assert!("0".parse::<Number>().is_err());
    }

    #[test]
    fn a_range_runs_from_its_first_number_to_one_no_lower() {
        assert_eq!(Span::new(number(5), number(2)), None);
        assert_eq!(Span::new(number(2), number(2)), Some(Span::from(number(2))));
        assert_eq!((span(2, 5).first(), span(2, 5).last()), (number(2), number(5)));
        assert!(!span(2, 5).contains(number(1)));
        assert!(span(2, 5).contains(number(2)));
        assert!(span(2, 5).contains(number(5)));
        assert!(!span(2, 5).contains(number(6)));
    }

    #[test]
    fn an_area_is_whom_messages_are_to_or_what_one_user_sent_to_the_internet() {
        assert_eq!(Area::from("wx"), Area::To("WX".into()));
        assert_eq!(Area::from("n7lem.sent"), Area::Sent("N7LEM".into()));
        assert_eq!(Area::from("SENT"), Area::To("SENT".into()));
        assert_eq!(Area::To("WX".into()).to_string(), "WX");
        assert_eq!(Area::Sent("N7LEM".into()).to_string(), "N7LEM.SENT");
        assert_eq!(Area::of_user(&who("N7LEM")), Area::To("N7LEM".into()));
    }

    #[test]
    fn a_users_own_sent_area_is_sent_to_them_and_named_in_full_to_anyone_else() {
        let sent = Area::Sent("N7LEM".into());
        assert_eq!(Area::typed("sent", &who("N7LEM")), sent);
        assert_eq!(Area::typed("N7LEM.SENT", &who("KZ2X")), sent);
        assert_eq!(Area::typed("wx", &who("N7LEM")), Area::To("WX".into()));
        assert_eq!(sent.shown_to(&who("N7LEM")), "SENT");
        assert_eq!(sent.shown_to(&who("KZ2X")), "N7LEM.SENT");
        assert_eq!(Area::To("WX".into()).shown_to(&who("N7LEM")), "WX");
    }

    #[test]
    fn a_message_may_not_be_addressed_to_a_sent_area() {
        for (to, reserved) in
            [("SENT", true), ("n7lem.sent", true), ("SENTRY", false), ("WX", false)]
        {
            assert_eq!(names_a_sent_area(&station(to, "")), reserved, "{to}");
        }
        assert!(!names_a_sent_area(&Destination::Email("a@b.sent".parse().unwrap())));
    }

    #[test]
    fn a_message_is_in_the_area_it_is_addressed_to_or_in_its_senders_sent_area() {
        let letter = header(1042, Type::Personal, "N7LEM", "KZ2X", "Hi", NOW);
        let letter = Header { number: number(3), ..letter };
        assert_eq!(letter.area(), Area::To("KZ2X".into()));
        assert_eq!(letter.name().to_string(), "KZ2X/3");
        let to = Destination::Email("john@example.com".parse().unwrap());
        let email = Header { dst: to.clone(), ..letter };
        assert_eq!(email.area(), Area::Sent("N7LEM".into()));
        assert_eq!(email.name().to_string(), "N7LEM.SENT/3");
        assert_eq!(email.name().shown_to(&who("N7LEM")), "SENT/3");
        let new = New { from: "N7LEM".into(), dst: to, ..Default::default() };
        assert_eq!(new.area(), Area::Sent("N7LEM".into()));
    }

    #[test]
    fn numbers_are_of_the_current_area_unless_they_name_another() {
        let of = |area, spans: &[_]| Selection::Numbered(vec![numbered(area, spans)]);
        assert_eq!(placed("3", "AX25"), of("AX25", &[(3, 3)]));
        assert_eq!(placed("1-5", "AX25"), of("AX25", &[(1, 5)]));
        assert_eq!(placed("1,3, 7-9", "AX25"), of("AX25", &[(1, 1), (3, 3), (7, 9)]));
        assert_eq!(placed("wx/3", "AX25"), of("WX", &[(3, 3)]));
        assert_eq!(placed("WX/1-5,8", "AX25"), of("WX", &[(1, 5), (8, 8)]));
        assert_eq!(placed("SENT/3", "AX25"), of("N7LEM.SENT", &[(3, 3)]));
        assert_eq!(placed("KZ2X.SENT/3", "AX25"), of("KZ2X.SENT", &[(3, 3)]));
        assert_eq!(placed("1-4000000000", "WX"), of("WX", &[(1, 4_000_000_000)]));
    }

    #[test]
    fn what_is_not_numbers_is_refused() {
        for bad in [
            "", "0", "x", "5-2", "1-", "-3", "1,,2", "0-3", "[new]", "WX/", "/3", "WX/0", "WX/x",
            "1,WX/3", "W X/3", "WX",
        ] {
            assert_eq!(
                bad.parse::<Numbers>().unwrap_err().to_string(),
                format!("{bad} is not a message list")
            );
        }
    }

    #[test]
    fn a_selection_of_numbers_is_written_as_it_would_be_typed() {
        assert_eq!(Numbers::from(number(3)).to_string(), "3");
        assert_eq!("wx/1-3,7".parse::<Numbers>().unwrap().to_string(), "WX/1-3,7");
        assert_eq!(placed("1-3,7,9-10", "WX").to_string(), "WX/1-3,7,9-10");
        assert_eq!(placed("42", "N7LEM").to_string(), "N7LEM/42");
        assert_eq!(Selection::Area("WX".into()).to_string(), "[area WX]");
        assert_eq!(Selection::Area("N7LEM.SENT".into()).to_string(), "[area N7LEM.SENT]");
    }

    #[test]
    fn a_listing_names_each_area_once_with_its_numbers_as_ranges() {
        let listed = |to: &str, n: u32| Header {
            number: number(n),
            ..header(1000 + n, Type::Bulletin, "W1AW", to, "", NOW)
        };
        let headers =
            [listed("WX", 1), listed("DX", 4), listed("WX", 2), listed("WX", 5), listed("DX", 3)];
        assert_eq!(
            numbers_of(&headers),
            [numbered("WX", &[(1, 2), (5, 5)]), numbered("DX", &[(4, 4), (3, 3)])]
        );
        assert_eq!(Selection::Listed(headers.to_vec()).to_string(), "WX/1-2,5 DX/4,3");
        assert_eq!(Selection::Listed(vec![]).to_string(), "");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn numbers_read_back_as_they_are_written(
            area in "[A-Z0-9][A-Z0-9.-]{0,9}".prop_filter("one's own", |area| area != "SENT"),
            spans in prop::collection::vec((1u32.., 0u32..1000), 1..6),
        ) {
            let spans: Vec<(u32, u32)> =
                spans.into_iter().map(|(n, more)| (n, n.saturating_add(more))).collect();
            let numbered = numbered(&area, &spans);
            let read = numbered.to_string().parse::<Numbers>().unwrap();
            prop_assert_eq!(read.placed(&"AX25".into(), &who("KZ2X")), numbered);
        }

        #[test]
        fn no_text_panics_the_parser(text in "\\PC{0,24}") {
            let _ = text.parse::<Numbers>();
        }
    }
}
