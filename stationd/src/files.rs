// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use std::path::Path;

    use urf::store::message;
    use urf::types::message::Id;
    use urf::types::station;

    use super::*;

    fn seeded() -> (message::Handle, Id, Id) {
        use urf::types::message::New;
        use urf::types::message::Type;
        let store =
            message::Handle::open(Path::new(":memory:"), &urf::test_util::test_call()).unwrap();
        let header = |msg_type, from: &str, to: &str| New {
            msg_type,
            from: from.into(),
            dst: urf::test_util::station(to, ""),
            subject: "x".into(),
            created: jiff::Timestamp::UNIX_EPOCH,
            ..Default::default()
        };
        store.create_message(header(Type::Personal, "W1AW", "K1ABC"), "their secret").unwrap();
        let bulletin =
            store.create_message(header(Type::Bulletin, "W1AW", "WX"), "weather").unwrap();
        let mine = store.create_message(header(Type::Personal, "W1AW", "N7LEM"), "hello").unwrap();
        (store, bulletin, mine)
    }

    fn n7lem() -> station::Callsign {
        station::Callsign::new("N7LEM").unwrap()
    }

    fn dir(name: &str) -> Entry {
        Entry { name: name.to_owned(), kind: Kind::Dir }
    }

    fn file(name: String, size: u64) -> Entry {
        Entry { name, kind: Kind::File { size, created: jiff::Timestamp::UNIX_EPOCH } }
    }

    #[test]
    fn the_root_lists_personal_only_to_an_operator() {
        let (store, _, _) = seeded();
        assert_eq!(list(&store, Path::new("/"), None).unwrap(), [dir("bulletins")]);
        assert_eq!(
            list(&store, Path::new("/"), Some(&n7lem())).unwrap(),
            [dir("bulletins"), dir("personal")]
        );
    }

    #[test]
    fn bulletins_list_their_categories_and_a_category_its_bulletins() {
        let (store, bulletin, _) = seeded();
        assert_eq!(list(&store, Path::new("/bulletins/"), None).unwrap(), [dir("WX")]);
        assert_eq!(
            list(&store, Path::new("/bulletins/WX"), None).unwrap(),
            [file(format!("{bulletin}_x.txt"), 7)]
        );
    }

    #[test]
    fn personal_lists_the_operators_own_messages_and_nothing_without_one() {
        let (store, _, mine) = seeded();
        assert_eq!(
            list(&store, Path::new("/personal"), Some(&n7lem())).unwrap(),
            [file(format!("{mine}_x.txt"), 5)]
        );
        assert!(matches!(list(&store, Path::new("/personal"), None), Err(NotServed::NotYours)));
    }

    #[test]
    fn a_message_or_an_unknown_path_is_not_a_directory() {
        let (store, bulletin, _) = seeded();
        let filed = format!("/bulletins/WX/{bulletin}_x.txt");
        for path in [filed.as_str(), "/nonexistent"] {
            assert!(
                matches!(list(&store, Path::new(path), None), Err(NotServed::NotADirectory)),
                "{path}"
            );
        }
    }

    #[test]
    fn stat_says_a_directory_a_message_file_or_no_such_file() {
        let (store, bulletin, _) = seeded();
        let filed = format!("/bulletins/WX/{bulletin}_x.txt");
        assert_eq!(stat(&store, Path::new("/bulletins/WX"), None).unwrap(), Kind::Dir);
        assert_eq!(
            stat(&store, Path::new(&filed), None).unwrap(),
            Kind::File { size: 7, created: jiff::Timestamp::UNIX_EPOCH }
        );
        assert!(matches!(
            stat(&store, Path::new("/nonexistent"), None),
            Err(NotServed::NoSuchFile)
        ));
    }

    #[test]
    fn contents_are_the_message_rendered_for_the_station() {
        let (store, bulletin, _) = seeded();
        let filed = format!("/bulletins/WX/{bulletin}_x.txt");
        let node = station::Id::parse("N7LEM").unwrap();
        assert_eq!(
            String::from_utf8(contents(&store, Path::new(&filed), None, &node).unwrap()).unwrap(),
            format!(
                "From: <w1aw@n7lem>\r\n\
                 To: <wx@n7lem>\r\n\
                 Subject: x\r\n\
                 Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
                 Message-ID: <{bulletin}@n7lem>\r\n\
                 \r\n\
                 weather"
            )
        );
        assert!(matches!(
            contents(&store, Path::new("/bulletins"), None, &node),
            Err(NotServed::NoSuchFile)
        ));
    }
}
