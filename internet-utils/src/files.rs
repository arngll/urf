// SPDX-License-Identifier: ISC

use std::path::Path;

use messagesd_client::message::{self, Requester};
use urf::mail;
use urf::store::StoreError;
use urf::types::message::{self as types, Area, Header, Id, Name};
use urf::types::station;

/// Why a message file is not served at a path.
#[derive(Debug, thiserror::Error)]
pub enum NotServed {
    #[error("no such message")]
    NoSuchFile,
    #[error("not yours to read")]
    NotYours,
    #[error("not a directory")]
    NotADirectory,
    #[error(transparent)]
    Store(StoreError),
}

impl From<StoreError> for NotServed {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::NotYours(_) => Self::NotYours,
            error => Self::Store(error),
        }
    }
}

/// The header of the message that a file path names, if the path and the
/// requester are allowed to read it.
pub(crate) fn header_at(
    messages: &message::Handle,
    filed: Filed<'_>,
    requester: Requester,
) -> Result<Header, NotServed> {
    let number = mail::file::number(filed.file()).ok_or(NotServed::NoSuchFile)?;
    let area = match filed {
        Filed::Bulletin { category, .. } => {
            Area::addressed_to(&category.into()).ok_or(NotServed::NoSuchFile)?
        }
        Filed::Personal { .. } => Area::of_user(user(&requester)?),
        Filed::Sent { .. } => Area::sent_by(user(&requester)?),
    };
    let hdr =
        messages.get_named(&Name { area, number }, requester)?.ok_or(NotServed::NoSuchFile)?;
    let belongs = match filed {
        Filed::Bulletin { category, .. } => {
            hdr.msg_type == types::Type::Bulletin && hdr.dst.names(category)
        }
        Filed::Personal { .. } => hdr.msg_type == types::Type::Personal,
        Filed::Sent { .. } => true,
    };
    if belongs { Ok(hdr) } else { Err(NotServed::NotYours) }
}

fn user(requester: &Requester) -> Result<&station::Callsign, NotServed> {
    requester.callsign().ok_or(NotServed::NotYours)
}

/// A virtual path, broken into its logical parts.
#[derive(Debug, PartialEq, Eq)]
pub enum VPath<'a> {
    Root,
    Bulletins,
    BulletinCategory(&'a str),
    Personal,
    Sent,
    Message(Filed<'a>),
    NotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filed<'a> {
    Bulletin { category: &'a str, file: &'a str },
    Personal { file: &'a str },
    Sent { file: &'a str },
}

impl<'a> Filed<'a> {
    pub(crate) fn file(self) -> &'a str {
        match self {
            Self::Bulletin { file, .. } | Self::Personal { file } | Self::Sent { file } => file,
        }
    }
}

pub fn classify_path(path: &Path) -> VPath<'_> {
    let mut components: Vec<&str> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            std::path::Component::RootDir => None,
            _ => None,
        })
        .collect();

    // Remove trailing empty component from paths like "/bulletins/"
    if components.last() == Some(&"") {
        components.pop();
    }

    match components.as_slice() {
        [] => VPath::Root,
        ["bulletins"] => VPath::Bulletins,
        ["bulletins", cat] => VPath::BulletinCategory(cat),
        ["bulletins", category, file] => VPath::Message(Filed::Bulletin { category, file }),
        ["personal"] => VPath::Personal,
        ["personal", file] => VPath::Message(Filed::Personal { file }),
        ["sent"] => VPath::Sent,
        ["sent", file] => VPath::Message(Filed::Sent { file }),
        _ => VPath::NotFound,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File { size: u64, created: jiff::Timestamp },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
}

impl Entry {
    fn dir(name: impl Into<String>) -> Self {
        Self { name: name.into(), kind: Kind::Dir }
    }

    fn file(types::Entry { name, header }: &types::Entry) -> Self {
        Self { name: mail::file::name(name.number, header), kind: Kind::file(header) }
    }
}

impl Kind {
    fn file(hdr: &Header) -> Self {
        Self::File { size: hdr.body_length as u64, created: hdr.created }
    }
}

pub fn stat(
    messages: &message::Handle,
    path: &Path,
    requester: Requester,
) -> Result<Kind, NotServed> {
    match classify_path(path) {
        VPath::Root
        | VPath::Bulletins
        | VPath::BulletinCategory(_)
        | VPath::Personal
        | VPath::Sent => Ok(Kind::Dir),
        VPath::Message(filed) => Ok(Kind::file(&header_at(messages, filed, requester)?)),
        VPath::NotFound => Err(NotServed::NoSuchFile),
    }
}

pub fn list(
    messages: &message::Handle,
    path: &Path,
    requester: Requester,
) -> Result<Vec<Entry>, NotServed> {
    let entries = match classify_path(path) {
        VPath::Root => {
            let own: &[&str] =
                if requester.callsign().is_some() { &["personal", "sent"] } else { &[] };
            return Ok(["bulletins"].iter().chain(own).map(|name| Entry::dir(*name)).collect());
        }
        VPath::Bulletins => {
            let categories = messages.categories(None)?;
            return Ok(categories.into_iter().map(|c| Entry::dir(c.name.to_string())).collect());
        }
        VPath::BulletinCategory(category) => {
            messages.list_bulletins(category, Id(0), message::LIST_LIMIT)?
        }
        VPath::Personal => messages.list_for_user(user(&requester)?, Id(0), message::LIST_LIMIT)?,
        VPath::Sent => messages.list_sent(user(&requester)?, Id(0), message::LIST_LIMIT)?,
        VPath::Message(_) | VPath::NotFound => return Err(NotServed::NotADirectory),
    };
    Ok(entries.iter().map(Entry::file).collect())
}

pub fn contents(
    messages: &message::Handle,
    path: &Path,
    requester: Requester,
    node_id: &station::Id,
) -> Result<Vec<u8>, NotServed> {
    let VPath::Message(filed) = classify_path(path) else {
        return Err(NotServed::NoSuchFile);
    };
    let hdr = header_at(messages, filed, requester)?;
    let body = messages.read_body(hdr.id, requester)?;
    Ok(crate::rfc822::render(&hdr, &body, node_id).into_bytes())
}

#[cfg(any(test, feature = "test-util"))]
pub mod testing {
    use urf::types::message::{New, Type};

    use super::*;

    pub(crate) fn stored(store: &message::Handle, msg_type: Type, to: &str, body: &str) {
        let new = New {
            msg_type,
            from: "W1AW".into(),
            dst: urf::types::message::testing::station(to, ""),
            subject: "x".into(),
            created: jiff::Timestamp::UNIX_EPOCH,
            ..Default::default()
        };
        store.create_message(new, body).unwrap();
    }

    pub fn filed() -> message::Handle {
        let store = messagesd::test_util::served().client.messages;
        stored(&store, Type::Personal, "K1ABC", "their secret");
        stored(&store, Type::Bulletin, "WX", "weather");
        store
    }
}

#[cfg(test)]
mod tests {
    use urf::types::message::Type;
    use urf::types::message::testing::{area, name};

    use super::*;

    fn seeded() -> message::Handle {
        let store = testing::filed();
        testing::stored(&store, Type::Personal, "N7LEM", "hello");
        store
    }

    const ANYONE: Requester = Requester::Anonymous;

    fn user(call: &str) -> Requester {
        Requester::User(station::Callsign::new(call).unwrap())
    }

    fn dir(name: &str) -> Entry {
        Entry { name: name.to_owned(), kind: Kind::Dir }
    }

    fn file(name: &str, size: u64) -> Entry {
        Entry {
            name: name.to_owned(),
            kind: Kind::File { size, created: jiff::Timestamp::UNIX_EPOCH },
        }
    }

    fn listed(store: &message::Handle, path: &str, requester: Requester) -> Vec<Entry> {
        list(store, Path::new(path), requester).unwrap()
    }

    #[test]
    fn the_root_lists_the_users_own_area_and_the_bulletin_areas() {
        let store = seeded();
        assert_eq!(listed(&store, "/", ANYONE), [dir("WX")]);
        assert_eq!(listed(&store, "/", user("N7LEM")), [dir("N7LEM"), dir("WX")]);
        assert_eq!(listed(&store, "/", user("KZ2X")), [dir("KZ2X"), dir("WX")]);
    }

    #[test]
    fn the_root_lists_a_users_own_area_once_when_it_has_bulletins_too() {
        let store = seeded();
        testing::stored(&store, Type::Bulletin, "N7LEM", "hi all");
        assert_eq!(listed(&store, "/", user("N7LEM")), [dir("N7LEM"), dir("WX")]);
        assert_eq!(listed(&store, "/", ANYONE), [dir("N7LEM"), dir("WX")]);
    }

    #[test]
    fn a_bulletin_area_lists_its_bulletins_under_its_name_in_any_case() {
        let store = seeded();
        for path in ["/WX", "/WX/", "/wx"] {
            assert_eq!(listed(&store, path, ANYONE), [file("1_x.txt", 7)], "{path}");
        }
    }

    #[test]
    fn a_bulletin_area_whose_bulletins_are_all_killed_is_no_directory() {
        let store = seeded();
        store.kill_by_ids(&[Id(2)], Requester::Station).unwrap();
        assert_eq!(listed(&store, "/", ANYONE), []);
        let wx = Path::new("/WX");
        assert!(matches!(list(&store, wx, ANYONE), Err(NotServed::NotADirectory)));
        assert!(matches!(stat(&store, wx, ANYONE), Err(NotServed::NoSuchFile)));
    }

    #[test]
    fn a_users_own_area_lists_the_directory_sent_and_then_their_mail() {
        let store = seeded();
        for path in ["/N7LEM", "/n7lem"] {
            assert_eq!(
                listed(&store, path, user("N7LEM")),
                [dir("SENT"), file("1_x.txt", 5)],
                "{path}"
            );
        }
        assert_eq!(listed(&store, "/KZ2X", user("KZ2X")), [dir("SENT")]);
    }

    #[test]
    fn a_users_own_area_lists_the_bulletins_in_it_among_their_mail_by_number() {
        let store = seeded();
        testing::stored(&store, Type::Bulletin, "N7LEM", "hi all");
        testing::stored(&store, Type::Personal, "N7LEM", "bye");
        assert_eq!(
            listed(&store, "/N7LEM", user("N7LEM")),
            [dir("SENT"), file("1_x.txt", 5), file("2_x.txt", 6), file("3_x.txt", 3)]
        );
        assert_eq!(listed(&store, "/N7LEM", user("KZ2X")), [file("2_x.txt", 6)]);
    }

    #[test]
    fn sent_lists_all_the_user_sent_by_its_number_there() {
        let store = seeded();
        assert_eq!(
            listed(&store, "/W1AW/SENT", user("W1AW")),
            [file("1_x.txt", 12), file("2_x.txt", 7), file("3_x.txt", 5)]
        );
        assert_eq!(listed(&store, "/n7lem/sent", user("N7LEM")), []);
        store.kill_by_ids(&[Id(2)], Requester::Station).unwrap();
        assert_eq!(
            listed(&store, "/W1AW/SENT", user("W1AW")),
            [file("1_x.txt", 12), file("3_x.txt", 5)]
        );
    }

    #[test]
    fn another_users_sent_area_and_what_is_in_it_do_not_exist() {
        let store = seeded();
        for requester in [ANYONE, user("N7LEM")] {
            let sent = Path::new("/W1AW/SENT");
            assert!(matches!(list(&store, sent, requester), Err(NotServed::NotADirectory)));
            for path in ["/W1AW/SENT", "/W1AW/SENT/1_x.txt", "/W1AW/SENT/2_x.txt"] {
                assert!(
                    matches!(stat(&store, Path::new(path), requester), Err(NotServed::NoSuchFile)),
                    "{path}"
                );
            }
        }
    }

    #[test]
    fn a_sent_file_is_served_to_its_sender() {
        let store = seeded();
        let node = station::Id::parse("N7LEM").unwrap();
        let path = Path::new("/W1AW/SENT/3_x.txt");
        assert_eq!(
            String::from_utf8(contents(&store, path, user("W1AW"), &node).unwrap()).unwrap(),
            "From: <w1aw@n7lem>\r\n\
             To: <n7lem@n7lem>\r\n\
             Subject: x\r\n\
             Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
             Message-ID: <3@n7lem>\r\n\
             \r\n\
             hello"
        );
        assert_eq!(
            stat(&store, path, user("W1AW")).unwrap(),
            Kind::File { size: 5, created: jiff::Timestamp::UNIX_EPOCH }
        );
    }

    #[test]
    fn a_message_or_an_unknown_path_is_not_a_directory() {
        let store = seeded();
        for path in ["/WX/1_x.txt", "/nonexistent", "/K1ABC", "/N7LEM", "/WX/NE", "/WX/x.txt"] {
            assert!(
                matches!(list(&store, Path::new(path), ANYONE), Err(NotServed::NotADirectory)),
                "{path}"
            );
        }
    }

    #[test]
    fn stat_says_a_directory_a_message_file_or_no_such_file() {
        let store = seeded();
        for path in ["/", "/WX", "/wx", "/N7LEM", "/N7LEM/SENT"] {
            assert_eq!(stat(&store, Path::new(path), user("N7LEM")).unwrap(), Kind::Dir, "{path}");
        }
        assert_eq!(
            stat(&store, Path::new("/WX/1_x.txt"), ANYONE).unwrap(),
            Kind::File { size: 7, created: jiff::Timestamp::UNIX_EPOCH }
        );
        for path in ["/nonexistent", "/N7LEM", "/K1ABC", "/SENT", "/WX/NE"] {
            assert!(
                matches!(stat(&store, Path::new(path), ANYONE), Err(NotServed::NoSuchFile)),
                "{path}"
            );
        }
    }

    #[test]
    fn a_file_is_the_message_of_its_number_in_the_directorys_area() {
        let store = seeded();
        testing::stored(&store, Type::Bulletin, "WX", "gale warning");
        testing::stored(&store, Type::Bulletin, "N7LEM", "hi all");
        let found = |path: &str| {
            let VPath::Message(name) = classify_path(Path::new(path)) else {
                panic!("{path} is not a message's");
            };
            header_at(&store, &name, user("N7LEM"))
                .map(|header| header.id)
                .map_err(|e| e.to_string())
        };
        assert_eq!(found("/N7LEM/1_x.txt"), Ok(Id(3)));
        assert_eq!(found("/n7lem/2_x.txt"), Ok(Id(5)));
        assert_eq!(found("/WX/1_x.txt"), Ok(Id(2)));
        assert_eq!(found("/wx/2_x.txt"), Ok(Id(4)));
        assert_eq!(found("/K1ABC/1_x.txt"), Err("not yours to read".to_owned()));
        for absent in ["/WX/3_x.txt", "/N7LEM/3_x.txt", "/N7LEM/SENT/1_x.txt"] {
            assert_eq!(found(absent), Err("no such message".to_owned()), "{absent}");
        }
        store.kill_by_ids(&[Id(2)], Requester::Station).unwrap();
        assert_eq!(found("/WX/1_x.txt"), Ok(Id(2)));
    }

    fn refusal_of(path: &str, requester: Requester) -> String {
        let node = station::Id::parse("N7LEM").unwrap();
        contents(&seeded(), Path::new(path), requester, &node).unwrap_err().to_string()
    }

    #[test]
    fn a_personal_message_is_not_served_to_a_reader_who_has_not_logged_in() {
        assert_eq!(refusal_of("/K1ABC/1_x.txt", ANYONE), "not yours to read");
    }

    #[test]
    fn a_personal_message_is_not_served_to_another_user() {
        assert_eq!(refusal_of("/K1ABC/1_x.txt", user("N7LEM")), "not yours to read");
    }

    #[test]
    fn a_personal_message_is_not_served_as_a_bulletin_even_to_the_sysop() {
        let sysop = Requester::Sysop(station::Callsign::new("N7LEM").unwrap());
        assert_eq!(refusal_of("/K1ABC/1_x.txt", sysop), "not yours to read");
    }

    #[test]
    fn contents_are_the_message_rendered_for_the_station() {
        let store = seeded();
        let node = station::Id::parse("N7LEM").unwrap();
        let bulletin = Path::new("/WX/1_x.txt");
        assert_eq!(
            String::from_utf8(contents(&store, bulletin, ANYONE, &node).unwrap()).unwrap(),
            "From: <w1aw@n7lem>\r\n\
             To: <wx@n7lem>\r\n\
             Subject: x\r\n\
             Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
             Message-ID: <2@n7lem>\r\n\
             \r\n\
             weather"
        );
        assert!(matches!(
            contents(&store, Path::new("/WX"), ANYONE, &node),
            Err(NotServed::NoSuchFile)
        ));
    }

    #[test]
    fn classify_root() {
        assert_eq!(classify_path(Path::new("/")), VPath::Root);
        assert_eq!(classify_path(Path::new("")), VPath::Root);
    }

    #[test]
    fn a_path_names_an_area_or_a_message_by_its_number_in_one() {
        let at = |path| classify_path(Path::new(path));
        assert_eq!(at("/WX"), VPath::Area(area("/WX")));
        assert_eq!(at("/wx/"), VPath::Area(area("/WX")));
        assert_eq!(at("/N7LEM/SENT"), VPath::Area(area("/N7LEM/SENT")));
        assert_eq!(at("/WX/42_weather.txt"), VPath::Message(name("/WX/42")));
        assert_eq!(at("/n7lem/7_hello.txt"), VPath::Message(name("/N7LEM/7")));
        assert_eq!(at("/N7LEM/SENT/7_hello.txt"), VPath::Message(name("/N7LEM/SENT/7")));
    }

    #[test]
    fn a_file_with_no_message_number_is_no_message() {
        assert_eq!(classify_path(Path::new("/WX/0_x.txt")), VPath::Area(area("/WX/0_X.TXT")));
        assert_eq!(classify_path(Path::new("/7_hello.txt")), VPath::Area(area("/7_HELLO.TXT")));
    }

    #[test]
    fn a_path_with_an_empty_level_is_nothing() {
        assert_eq!(classify_path(Path::new("/ ")), VPath::NotFound);
        assert_eq!(classify_path(Path::new("/ /7_hello.txt")), VPath::NotFound);
    }
}
