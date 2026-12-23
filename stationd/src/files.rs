// SPDX-License-Identifier: ISC

use std::path::Path;

use urf::mail;
use urf::store::message;
use urf::types::message::{Header, Id};
use urf::types::station;

/// Why a message file is not served at a path.
#[derive(Debug, thiserror::Error)]
pub(crate) enum NotServed {
    #[error("no such message")]
    NoSuchFile,
    #[error("not yours to read")]
    NotYours,
    #[error("not a directory")]
    NotADirectory,
    #[error(transparent)]
    Store(#[from] urf::store::error::StoreError),
}

/// The header of the message that a file path names, if the path and the
/// operator are allowed to read it.
pub(crate) fn header_at(
    messages: &message::Handle,
    filed: Filed<'_>,
    operator: Option<&station::Callsign>,
) -> Result<urf::types::message::Header, NotServed> {
    let id = mail::file::id(filed.file()).ok_or(NotServed::NoSuchFile)?;
    let hdr = messages.get_header(id)?.ok_or(NotServed::NoSuchFile)?;
    let served = match filed {
        Filed::Bulletin { category, .. } => {
            hdr.msg_type == urf::types::message::Type::Bulletin && hdr.dst.names(category)
        }
        Filed::Personal { .. } => {
            hdr.msg_type == urf::types::message::Type::Personal
                && operator.is_some_and(|operator| hdr.readable_by(operator, false))
        }
    };
    if !served {
        return Err(NotServed::NotYours);
    }
    Ok(hdr)
}

/// A virtual path, broken into its logical parts.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum VPath<'a> {
    Root,
    Bulletins,
    BulletinCategory(&'a str),
    Personal,
    Message(Filed<'a>),
    NotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filed<'a> {
    Bulletin { category: &'a str, file: &'a str },
    Personal { file: &'a str },
}

impl<'a> Filed<'a> {
    pub(crate) fn file(self) -> &'a str {
        match self {
            Self::Bulletin { file, .. } | Self::Personal { file } => file,
        }
    }
}

pub(crate) fn classify_path(path: &Path) -> VPath<'_> {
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
        _ => VPath::NotFound,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Dir,
    File { size: u64, created: jiff::Timestamp },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) kind: Kind,
}

impl Entry {
    fn dir(name: impl Into<String>) -> Self {
        Self { name: name.into(), kind: Kind::Dir }
    }

    fn file(hdr: &Header) -> Self {
        Self { name: mail::file::name(hdr), kind: Kind::file(hdr) }
    }
}

impl Kind {
    fn file(hdr: &Header) -> Self {
        Self::File { size: hdr.body_length as u64, created: hdr.created }
    }
}

pub(crate) fn stat(
    messages: &message::Handle,
    path: &Path,
    operator: Option<&station::Callsign>,
) -> Result<Kind, NotServed> {
    match classify_path(path) {
        VPath::Root | VPath::Bulletins | VPath::BulletinCategory(_) | VPath::Personal => {
            Ok(Kind::Dir)
        }
        VPath::Message(filed) => Ok(Kind::file(&header_at(messages, filed, operator)?)),
        VPath::NotFound => Err(NotServed::NoSuchFile),
    }
}

pub(crate) fn list(
    messages: &message::Handle,
    path: &Path,
    operator: Option<&station::Callsign>,
) -> Result<Vec<Entry>, NotServed> {
    let headers = match classify_path(path) {
        VPath::Root => {
            let personal = operator.map(|_| Entry::dir("personal"));
            return Ok([Some(Entry::dir("bulletins")), personal].into_iter().flatten().collect());
        }
        VPath::Bulletins => {
            let categories = messages.categories()?;
            return Ok(categories.into_iter().map(|c| Entry::dir(c.name.to_string())).collect());
        }
        VPath::BulletinCategory(category) => {
            messages.list_bulletins(category, Id(0), message::LIST_LIMIT)?
        }
        VPath::Personal => {
            let operator = operator.ok_or(NotServed::NotYours)?;
            messages.list_for_user(operator, Id(0), message::LIST_LIMIT)?
        }
        VPath::Message(_) | VPath::NotFound => return Err(NotServed::NotADirectory),
    };
    Ok(headers.iter().map(Entry::file).collect())
}

pub(crate) fn contents(
    messages: &message::Handle,
    path: &Path,
    operator: Option<&station::Callsign>,
    node_id: &station::Id,
) -> Result<Vec<u8>, NotServed> {
    let VPath::Message(filed) = classify_path(path) else {
        return Err(NotServed::NoSuchFile);
    };
    let hdr = header_at(messages, filed, operator)?;
    let body = messages.read_body(hdr.id)?;
    Ok(crate::rfc822::render(&hdr, &body, node_id).into_bytes())
}

#[cfg(test)]
pub(crate) mod testing {
    use urf::types::message::{New, Type};

    use super::*;

    pub(crate) fn stored(store: &message::Handle, msg_type: Type, to: &str, body: &str) -> Id {
        let new = New {
            msg_type,
            from: "W1AW".into(),
            dst: urf::test_util::station(to, ""),
            subject: "x".into(),
            created: jiff::Timestamp::UNIX_EPOCH,
            ..Default::default()
        };
        store.create_message(new, body).unwrap()
    }

    pub(crate) fn filed() -> (message::Handle, Id, Id) {
        let store =
            message::Handle::open(Path::new(":memory:"), &urf::test_util::test_call()).unwrap();
        let theirs = stored(&store, Type::Personal, "K1ABC", "their secret");
        let bulletin = stored(&store, Type::Bulletin, "WX", "weather");
        (store, theirs, bulletin)
    }
}

#[cfg(test)]
mod tests {
    use urf::types::message::Type;

    use super::*;

    fn seeded() -> (message::Handle, Id, Id) {
        let (store, _, bulletin) = testing::filed();
        let mine = testing::stored(&store, Type::Personal, "N7LEM", "hello");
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
    fn a_category_whose_bulletins_are_all_killed_is_not_listed() {
        let (store, bulletin, _) = seeded();
        store.kill_by_ids(&[bulletin]).unwrap();
        assert_eq!(list(&store, Path::new("/bulletins/"), None).unwrap(), []);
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
    fn classify_not_found() {
        assert_eq!(classify_path(Path::new("/nonexistent")), VPath::NotFound);
        assert_eq!(classify_path(Path::new("/bulletins/WX/42/extra")), VPath::NotFound);
    }
}
