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

fn requester(operator: Option<&station::Callsign>) -> Requester {
    operator.map_or(Requester::Anonymous, |operator| Requester::User(*operator))
}

/// The header of the message that a file path names, if the path and the
/// operator are allowed to read it.
pub(crate) fn header_at(
    messages: &message::Handle,
    filed: Filed<'_>,
    operator: Option<&station::Callsign>,
) -> Result<urf::types::message::Header, NotServed> {
    let number = mail::file::number(filed.file()).ok_or(NotServed::NoSuchFile)?;
    let area = match filed {
        Filed::Bulletin { category, .. } => match Area::from(category) {
            Area::Sent(_) => return Err(NotServed::NotYours),
            to => to,
        },
        Filed::Personal { .. } => Area::of_user(operator.ok_or(NotServed::NotYours)?),
        Filed::Sent { .. } => sent_by(operator.ok_or(NotServed::NotYours)?),
    };
    let hdr = messages
        .get_named(&Name { area, number }, requester(operator))?
        .ok_or(NotServed::NoSuchFile)?;
    let served = match filed {
        Filed::Bulletin { category, .. } => {
            hdr.msg_type == urf::types::message::Type::Bulletin && hdr.dst.names(category)
        }
        Filed::Personal { .. } => {
            hdr.msg_type == urf::types::message::Type::Personal
                && operator.is_some_and(|operator| hdr.readable_by(operator, false))
        }
        Filed::Sent { .. } => true,
    };
    if !served {
        return Err(NotServed::NotYours);
    }
    Ok(hdr)
}

fn sent_by(operator: &station::Callsign) -> Area {
    Area::Sent(operator.as_str().into())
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
    operator: Option<&station::Callsign>,
) -> Result<Kind, NotServed> {
    match classify_path(path) {
        VPath::Root
        | VPath::Bulletins
        | VPath::BulletinCategory(_)
        | VPath::Personal
        | VPath::Sent => Ok(Kind::Dir),
        VPath::Message(filed) => Ok(Kind::file(&header_at(messages, filed, operator)?)),
        VPath::NotFound => Err(NotServed::NoSuchFile),
    }
}

pub fn list(
    messages: &message::Handle,
    path: &Path,
    operator: Option<&station::Callsign>,
) -> Result<Vec<Entry>, NotServed> {
    let entries = match classify_path(path) {
        VPath::Root => {
            let own: &[&str] = if operator.is_some() { &["personal", "sent"] } else { &[] };
            return Ok(["bulletins"].iter().chain(own).map(|name| Entry::dir(*name)).collect());
        }
        VPath::Bulletins => {
            let categories = messages.categories(None)?;
            return Ok(categories.into_iter().map(|c| Entry::dir(c.name.to_string())).collect());
        }
        VPath::BulletinCategory(category) => {
            messages.list_bulletins(category, Id(0), message::LIST_LIMIT)?
        }
        VPath::Personal => {
            let operator = operator.ok_or(NotServed::NotYours)?;
            messages.list_for_user(operator, Id(0), message::LIST_LIMIT)?
        }
        VPath::Sent => {
            let operator = operator.ok_or(NotServed::NotYours)?;
            messages.list_sent(operator, Id(0), message::LIST_LIMIT)?
        }
        VPath::Message(_) | VPath::NotFound => return Err(NotServed::NotADirectory),
    };
    Ok(entries.iter().map(Entry::file).collect())
}

pub fn contents(
    messages: &message::Handle,
    path: &Path,
    operator: Option<&station::Callsign>,
    node_id: &station::Id,
) -> Result<Vec<u8>, NotServed> {
    let VPath::Message(filed) = classify_path(path) else {
        return Err(NotServed::NoSuchFile);
    };
    let hdr = header_at(messages, filed, operator)?;
    let body = messages.read_body(hdr.id, requester(operator))?;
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

    #[test]
    fn the_root_lists_personal_and_sent_only_to_an_operator() {
        let store = seeded();
        assert_eq!(list(&store, Path::new("/"), ANYONE).unwrap(), [dir("bulletins")]);
        assert_eq!(
            list(&store, Path::new("/"), user("N7LEM")).unwrap(),
            [dir("bulletins"), dir("personal"), dir("sent")]
        );
    }

    #[test]
    fn bulletins_list_their_categories_and_a_category_its_bulletins() {
        let store = seeded();
        assert_eq!(list(&store, Path::new("/bulletins/"), ANYONE).unwrap(), [dir("WX")]);
        assert_eq!(list(&store, Path::new("/bulletins/WX"), ANYONE).unwrap(), [file("1_x.txt", 7)]);
    }

    #[test]
    fn a_category_whose_bulletins_are_all_killed_is_not_listed() {
        let store = seeded();
        store.kill_by_ids(&[Id(2)], Requester::Station).unwrap();
        assert_eq!(list(&store, Path::new("/bulletins/"), ANYONE).unwrap(), []);
    }

    #[test]
    fn personal_lists_the_operators_own_messages_and_nothing_without_one() {
        let store = seeded();
        assert_eq!(
            list(&store, Path::new("/personal"), user("N7LEM")).unwrap(),
            [file("1_x.txt", 5)]
        );
        assert!(matches!(list(&store, Path::new("/personal"), ANYONE), Err(NotServed::NotYours)));
    }

    #[test]
    fn sent_lists_all_the_operator_sent_by_its_number_there_and_nothing_without_one() {
        let store = seeded();
        let sent = |requester: Requester| list(&store, Path::new("/sent"), requester);
        assert_eq!(
            sent(user("W1AW")).unwrap(),
            [file("1_x.txt", 12), file("2_x.txt", 7), file("3_x.txt", 5)]
        );
        assert_eq!(sent(user("N7LEM")).unwrap(), []);
        assert!(matches!(sent(ANYONE), Err(NotServed::NotYours)));
        store.kill_by_ids(&[Id(2)], Requester::Station).unwrap();
        assert_eq!(sent(user("W1AW")).unwrap(), [file("1_x.txt", 12), file("3_x.txt", 5)]);
    }

    #[test]
    fn a_sent_file_is_served_to_its_sender_only() {
        let store = seeded();
        let node = station::Id::parse("N7LEM").unwrap();
        let path = Path::new("/sent/3_x.txt");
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
        assert!(matches!(stat(&store, path, user("N7LEM")), Err(NotServed::NoSuchFile)));
        assert!(matches!(stat(&store, path, ANYONE), Err(NotServed::NotYours)));
    }

    #[test]
    fn a_sent_area_is_not_a_bulletin_category() {
        let store = seeded();
        for requester in [ANYONE, user("N7LEM"), user("W1AW")] {
            assert_eq!(list(&store, Path::new("/bulletins/W1AW.SENT"), requester).unwrap(), []);
            for path in ["/bulletins/W1AW.SENT/1_x.txt", "/bulletins/W1AW.SENT/2_x.txt"] {
                assert!(
                    matches!(stat(&store, Path::new(path), requester), Err(NotServed::NotYours)),
                    "{path}"
                );
            }
        }
    }

    #[test]
    fn a_message_or_an_unknown_path_is_not_a_directory() {
        let store = seeded();
        for path in ["/bulletins/WX/1_x.txt", "/nonexistent"] {
            assert!(
                matches!(list(&store, Path::new(path), ANYONE), Err(NotServed::NotADirectory)),
                "{path}"
            );
        }
    }

    #[test]
    fn stat_says_a_directory_a_message_file_or_no_such_file() {
        let store = seeded();
        assert_eq!(stat(&store, Path::new("/bulletins/WX"), ANYONE).unwrap(), Kind::Dir);
        assert_eq!(
            stat(&store, Path::new("/bulletins/WX/1_x.txt"), ANYONE).unwrap(),
            Kind::File { size: 7, created: jiff::Timestamp::UNIX_EPOCH }
        );
        assert!(matches!(
            stat(&store, Path::new("/nonexistent"), ANYONE),
            Err(NotServed::NoSuchFile)
        ));
    }

    #[test]
    fn a_file_is_the_message_of_its_number_in_the_directorys_area() {
        let store = seeded();
        testing::stored(&store, Type::Bulletin, "WX", "gale warning");
        testing::stored(&store, Type::Bulletin, "N7LEM", "hi all");
        let found = |path: &str| {
            header_at(
                &store,
                match classify_path(Path::new(path)) {
                    VPath::Message(filed) => filed,
                    other => panic!("{path}: {other:?}"),
                },
                user("N7LEM"),
            )
            .map(|header| header.id)
            .map_err(|e| e.to_string())
        };
        assert_eq!(found("/personal/1_x.txt"), Ok(Id(3)));
        assert_eq!(found("/bulletins/WX/1_x.txt"), Ok(Id(2)));
        assert_eq!(found("/bulletins/wx/2_x.txt"), Ok(Id(4)));
        assert_eq!(found("/bulletins/N7LEM/2_x.txt"), Ok(Id(5)));
        for theirs in ["/bulletins/K1ABC/1_x.txt", "/bulletins/N7LEM/1_x.txt", "/personal/2_x.txt"]
        {
            assert_eq!(found(theirs), Err("not yours to read".to_owned()), "{theirs}");
        }
        for absent in ["/bulletins/WX/3_x.txt", "/bulletins/WX/0_x.txt", "/personal/x.txt"] {
            assert_eq!(found(absent), Err("no such message".to_owned()), "{absent}");
        }
        store.kill_by_ids(&[Id(2)], Requester::Station).unwrap();
        assert_eq!(found("/bulletins/WX/1_x.txt"), Ok(Id(2)));
    }

    fn refusal_of(path: &str, requester: Requester) -> String {
        let node = station::Id::parse("N7LEM").unwrap();
        contents(&seeded(), Path::new(path), requester, &node).unwrap_err().to_string()
    }

    #[test]
    fn a_personal_message_is_not_served_to_a_reader_who_has_not_logged_in() {
        assert_eq!(refusal_of("/bulletins/K1ABC/1_x.txt", ANYONE), "not yours to read");
        assert_eq!(refusal_of("/personal/1_x.txt", ANYONE), "not yours to read");
    }

    #[test]
    fn a_personal_message_is_not_served_to_another_user() {
        assert_eq!(refusal_of("/bulletins/K1ABC/1_x.txt", user("N7LEM")), "not yours to read");
    }

    #[test]
    fn a_personal_message_is_not_served_as_a_bulletin_even_to_the_sysop() {
        let sysop = Requester::Sysop(station::Callsign::new("N7LEM").unwrap());
        assert_eq!(refusal_of("/bulletins/K1ABC/1_x.txt", sysop), "not yours to read");
    }

    #[test]
    fn contents_are_the_message_rendered_for_the_station() {
        let store = seeded();
        let node = station::Id::parse("N7LEM").unwrap();
        let bulletin = Path::new("/bulletins/WX/1_x.txt");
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
            contents(&store, Path::new("/bulletins"), ANYONE, &node),
            Err(NotServed::NoSuchFile)
        ));
    }

    #[test]
    fn classify_root() {
        assert_eq!(classify_path(Path::new("/")), VPath::Root);
        assert_eq!(classify_path(Path::new("")), VPath::Root);
    }

    #[test]
    fn classify_bulletins() {
        assert_eq!(classify_path(Path::new("/bulletins")), VPath::Bulletins);
        assert_eq!(classify_path(Path::new("/bulletins/")), VPath::Bulletins);
    }

    #[test]
    fn classify_bulletin_category() {
        assert_eq!(classify_path(Path::new("/bulletins/WX")), VPath::BulletinCategory("WX"));
    }

    #[test]
    fn classify_bulletin_message() {
        assert_eq!(
            classify_path(Path::new("/bulletins/WX/42_weather.txt")),
            VPath::Message(Filed::Bulletin { category: "WX", file: "42_weather.txt" })
        );
    }

    #[test]
    fn classify_personal() {
        assert_eq!(classify_path(Path::new("/personal")), VPath::Personal);
    }

    #[test]
    fn classify_personal_message() {
        assert_eq!(
            classify_path(Path::new("/personal/7_hello.txt")),
            VPath::Message(Filed::Personal { file: "7_hello.txt" })
        );
    }

    #[test]
    fn classify_sent() {
        assert_eq!(classify_path(Path::new("/sent")), VPath::Sent);
        assert_eq!(classify_path(Path::new("/sent/")), VPath::Sent);
        assert_eq!(
            classify_path(Path::new("/sent/7_hello.txt")),
            VPath::Message(Filed::Sent { file: "7_hello.txt" })
        );
        assert_eq!(classify_path(Path::new("/sent/N7LEM/7_hello.txt")), VPath::NotFound);
    }

    #[test]
    fn classify_not_found() {
        assert_eq!(classify_path(Path::new("/nonexistent")), VPath::NotFound);
        assert_eq!(classify_path(Path::new("/bulletins/WX/42/extra")), VPath::NotFound);
    }
}
