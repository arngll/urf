// SPDX-License-Identifier: ISC

use std::path::Path;

use messagesd_client::message::{self, LIST_LIMIT, Requester};
use urf::mail;
use urf::mail::message::{self as types, Area, Header, Id, Name, Recipient, Type};
use urf::station;
use urf::store::StoreError;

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
async fn header_at(
    messages: &message::Handle,
    name: &Name,
    requester: Requester,
) -> Result<Header, NotServed> {
    let header = messages.get_named(name, requester).await?.ok_or(NotServed::NoSuchFile)?;
    let user = requester.callsign();
    let in_own_area = user.is_some_and(|user| name.area == Area::of_user(user));
    let in_sent_area = user.is_some_and(|user| name.area == Area::sent_by(user));
    let served = match header.msg_type {
        Type::Bulletin => true,
        Type::Personal => in_own_area || in_sent_area,
        Type::Traffic => in_sent_area,
    };
    if served { Ok(header) } else { Err(NotServed::NotYours) }
}

/// A virtual path, broken into its logical parts.
#[derive(Debug, PartialEq, Eq)]
enum VPath {
    Root,
    Area(Area),
    Message(Name),
    NotFound,
}

fn classify_path(path: &Path) -> VPath {
    let components: Vec<&str> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    let area = |levels: &[&str]| format!("/{}", levels.join("/")).parse::<Area>().ok();

    let classified = match components.as_slice() {
        [] => Some(VPath::Root),
        [levels @ .., file] if !levels.is_empty() => match mail::file::number(file) {
            Some(number) => area(levels).map(|area| VPath::Message(Name { area, number })),
            None => area(&components).map(VPath::Area),
        },
        levels => area(levels).map(VPath::Area),
    };
    classified.unwrap_or(VPath::NotFound)
}

#[derive(Debug)]
enum Directory<'a> {
    Own(&'a station::Callsign),
    SentBy(&'a station::Callsign),
    Bulletins(Recipient),
}

async fn directory_of<'a>(
    messages: &message::Handle,
    area: &Area,
    requester: &'a Requester,
) -> Result<Option<Directory<'a>>, StoreError> {
    if let Some(user) = requester.callsign() {
        if *area == Area::of_user(user) {
            return Ok(Some(Directory::Own(user)));
        }
        if *area == Area::sent_by(user) {
            return Ok(Some(Directory::SentBy(user)));
        }
    }
    let mut categories = messages.categories(None).await?.into_iter().map(|category| category.name);
    let category = categories.find(|name| Area::addressed_to(name).as_ref() == Some(area));
    Ok(category.map(Directory::Bulletins))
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
    fn dir(area: &Area) -> Self {
        Self { name: area.levels().last().unwrap_or_default().to_owned(), kind: Kind::Dir }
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

pub async fn stat(
    messages: &message::Handle,
    path: &Path,
    requester: Requester,
) -> Result<Kind, NotServed> {
    match classify_path(path) {
        VPath::Root => Ok(Kind::Dir),
        VPath::Area(area) => match directory_of(messages, &area, &requester).await? {
            Some(_) => Ok(Kind::Dir),
            None => Err(NotServed::NoSuchFile),
        },
        VPath::Message(name) => Ok(Kind::file(&header_at(messages, &name, requester).await?)),
        VPath::NotFound => Err(NotServed::NoSuchFile),
    }
}

pub async fn list(
    messages: &message::Handle,
    path: &Path,
    requester: Requester,
) -> Result<Vec<Entry>, NotServed> {
    let area = match classify_path(path) {
        VPath::Root => return list_root(messages, requester).await,
        VPath::Area(area) => area,
        VPath::Message(_) | VPath::NotFound => return Err(NotServed::NotADirectory),
    };
    let directory =
        directory_of(messages, &area, &requester).await?.ok_or(NotServed::NotADirectory)?;
    match directory {
        Directory::Own(user) => list_own(messages, user).await,
        Directory::SentBy(user) => Ok(files(&messages.list_sent(user, Id(0), LIST_LIMIT).await?)),
        Directory::Bulletins(category) => {
            Ok(files(&messages.list_bulletins(category.as_str(), Id(0), LIST_LIMIT).await?))
        }
    }
}

async fn list_root(
    messages: &message::Handle,
    requester: Requester,
) -> Result<Vec<Entry>, NotServed> {
    let own = requester.callsign().map(Area::of_user);
    let categories = messages.categories(None).await?;
    let bulletin_areas = categories
        .iter()
        .filter_map(|category| Area::addressed_to(&category.name))
        .filter(|area| own.as_ref() != Some(area));
    Ok(own.iter().cloned().chain(bulletin_areas).map(|area| Entry::dir(&area)).collect())
}

async fn list_own(
    messages: &message::Handle,
    user: &station::Callsign,
) -> Result<Vec<Entry>, NotServed> {
    let mut filed = messages.list_for_user(user, Id(0), LIST_LIMIT).await?;
    filed.extend(messages.list_bulletins(user.as_str(), Id(0), LIST_LIMIT).await?);
    filed.sort_by_key(|entry| entry.name.number);
    let mut entries = vec![Entry::dir(&Area::sent_by(user))];
    entries.extend(files(&filed));
    Ok(entries)
}

fn files(filed: &[types::Entry]) -> Vec<Entry> {
    filed.iter().map(Entry::file).collect()
}

pub async fn contents(
    messages: &message::Handle,
    path: &Path,
    requester: Requester,
    node_id: &station::Id,
) -> Result<Vec<u8>, NotServed> {
    let VPath::Message(name) = classify_path(path) else {
        return Err(NotServed::NoSuchFile);
    };
    let hdr = header_at(messages, &name, requester).await?;
    let body = messages.read_body(hdr.id, requester).await?;
    Ok(crate::rfc822::render(&hdr, &body, node_id).into_bytes())
}

#[cfg(any(test, feature = "test-util"))]
pub mod testing {
    use urf::mail::message::{New, Type};

    use super::*;

    pub(crate) async fn stored(store: &message::Handle, msg_type: Type, to: &str, body: &str) {
        let new = New {
            msg_type,
            from: "W1AW".into(),
            dst: urf::mail::message::testing::station(to, ""),
            subject: "x".into(),
            created: jiff::Timestamp::UNIX_EPOCH,
            ..Default::default()
        };
        store.create_message(new, body).await.unwrap();
    }

    pub async fn filed() -> message::Handle {
        let store = messagesd::test_util::served().client.messages;
        stored(&store, Type::Personal, "K1ABC", "their secret").await;
        stored(&store, Type::Bulletin, "WX", "weather").await;
        store
    }
}

#[cfg(test)]
mod tests {
    use urf::mail::message::Type;
    use urf::mail::message::testing::{area, name};

    use super::*;

    async fn seeded() -> message::Handle {
        let store = testing::filed().await;
        testing::stored(&store, Type::Personal, "N7LEM", "hello").await;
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

    async fn listed(store: &message::Handle, path: &str, requester: Requester) -> Vec<Entry> {
        list(store, Path::new(path), requester).await.unwrap()
    }

    #[tokio::test]
    async fn the_root_lists_the_users_own_area_and_the_bulletin_areas() {
        let store = seeded().await;
        assert_eq!(listed(&store, "/", ANYONE).await, [dir("WX")]);
        assert_eq!(listed(&store, "/", user("N7LEM")).await, [dir("N7LEM"), dir("WX")]);
        assert_eq!(listed(&store, "/", user("KZ2X")).await, [dir("KZ2X"), dir("WX")]);
    }

    #[tokio::test]
    async fn the_root_lists_a_users_own_area_once_when_it_has_bulletins_too() {
        let store = seeded().await;
        testing::stored(&store, Type::Bulletin, "N7LEM", "hi all").await;
        assert_eq!(listed(&store, "/", user("N7LEM")).await, [dir("N7LEM"), dir("WX")]);
        assert_eq!(listed(&store, "/", ANYONE).await, [dir("N7LEM"), dir("WX")]);
    }

    #[tokio::test]
    async fn a_bulletin_area_lists_its_bulletins_under_its_name_in_any_case() {
        let store = seeded().await;
        for path in ["/WX", "/WX/", "/wx"] {
            assert_eq!(listed(&store, path, ANYONE).await, [file("1_x.txt", 7)], "{path}");
        }
    }

    #[tokio::test]
    async fn a_bulletin_area_whose_bulletins_are_all_killed_is_no_directory() {
        let store = seeded().await;
        store.kill_by_ids(&[Id(2)], Requester::Station).await.unwrap();
        assert_eq!(listed(&store, "/", ANYONE).await, []);
        let wx = Path::new("/WX");
        assert!(matches!(list(&store, wx, ANYONE).await, Err(NotServed::NotADirectory)));
        assert!(matches!(stat(&store, wx, ANYONE).await, Err(NotServed::NoSuchFile)));
    }

    #[tokio::test]
    async fn a_users_own_area_lists_the_directory_sent_and_then_their_mail() {
        let store = seeded().await;
        for path in ["/N7LEM", "/n7lem"] {
            assert_eq!(
                listed(&store, path, user("N7LEM")).await,
                [dir("SENT"), file("1_x.txt", 5)],
                "{path}"
            );
        }
        assert_eq!(listed(&store, "/KZ2X", user("KZ2X")).await, [dir("SENT")]);
    }

    #[tokio::test]
    async fn a_users_own_area_lists_the_bulletins_in_it_among_their_mail_by_number() {
        let store = seeded().await;
        testing::stored(&store, Type::Bulletin, "N7LEM", "hi all").await;
        testing::stored(&store, Type::Personal, "N7LEM", "bye").await;
        assert_eq!(
            listed(&store, "/N7LEM", user("N7LEM")).await,
            [dir("SENT"), file("1_x.txt", 5), file("2_x.txt", 6), file("3_x.txt", 3)]
        );
        assert_eq!(listed(&store, "/N7LEM", user("KZ2X")).await, [file("2_x.txt", 6)]);
    }

    #[tokio::test]
    async fn sent_lists_all_the_user_sent_by_its_number_there() {
        let store = seeded().await;
        assert_eq!(
            listed(&store, "/W1AW/SENT", user("W1AW")).await,
            [file("1_x.txt", 12), file("2_x.txt", 7), file("3_x.txt", 5)]
        );
        assert_eq!(listed(&store, "/n7lem/sent", user("N7LEM")).await, []);
        store.kill_by_ids(&[Id(2)], Requester::Station).await.unwrap();
        assert_eq!(
            listed(&store, "/W1AW/SENT", user("W1AW")).await,
            [file("1_x.txt", 12), file("3_x.txt", 5)]
        );
    }

    #[tokio::test]
    async fn another_users_sent_area_and_what_is_in_it_do_not_exist() {
        let store = seeded().await;
        for requester in [ANYONE, user("N7LEM")] {
            let sent = Path::new("/W1AW/SENT");
            assert!(matches!(list(&store, sent, requester).await, Err(NotServed::NotADirectory)));
            for path in ["/W1AW/SENT", "/W1AW/SENT/1_x.txt", "/W1AW/SENT/2_x.txt"] {
                assert!(
                    matches!(
                        stat(&store, Path::new(path), requester).await,
                        Err(NotServed::NoSuchFile)
                    ),
                    "{path}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_sent_file_is_served_to_its_sender() {
        let store = seeded().await;
        let node = station::Id::parse("N7LEM").unwrap();
        let path = Path::new("/W1AW/SENT/3_x.txt");
        assert_eq!(
            String::from_utf8(contents(&store, path, user("W1AW"), &node).await.unwrap()).unwrap(),
            "From: <w1aw@n7lem>\r\n\
             To: <n7lem@n7lem>\r\n\
             Subject: x\r\n\
             Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
             Message-ID: <3@n7lem>\r\n\
             \r\n\
             hello"
        );
        assert_eq!(
            stat(&store, path, user("W1AW")).await.unwrap(),
            Kind::File { size: 5, created: jiff::Timestamp::UNIX_EPOCH }
        );
    }

    #[tokio::test]
    async fn a_message_or_an_unknown_path_is_not_a_directory() {
        let store = seeded().await;
        for path in ["/WX/1_x.txt", "/nonexistent", "/K1ABC", "/N7LEM", "/WX/NE", "/WX/x.txt"] {
            assert!(
                matches!(
                    list(&store, Path::new(path), ANYONE).await,
                    Err(NotServed::NotADirectory)
                ),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn stat_says_a_directory_a_message_file_or_no_such_file() {
        let store = seeded().await;
        for path in ["/", "/WX", "/wx", "/N7LEM", "/N7LEM/SENT"] {
            assert_eq!(
                stat(&store, Path::new(path), user("N7LEM")).await.unwrap(),
                Kind::Dir,
                "{path}"
            );
        }
        assert_eq!(
            stat(&store, Path::new("/WX/1_x.txt"), ANYONE).await.unwrap(),
            Kind::File { size: 7, created: jiff::Timestamp::UNIX_EPOCH }
        );
        for path in ["/nonexistent", "/N7LEM", "/K1ABC", "/SENT", "/WX/NE"] {
            assert!(
                matches!(stat(&store, Path::new(path), ANYONE).await, Err(NotServed::NoSuchFile)),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn a_file_is_the_message_of_its_number_in_the_directorys_area() {
        let store = seeded().await;
        testing::stored(&store, Type::Bulletin, "WX", "gale warning").await;
        testing::stored(&store, Type::Bulletin, "N7LEM", "hi all").await;
        let found = async |path: &str| {
            let VPath::Message(name) = classify_path(Path::new(path)) else {
                panic!("{path} is not a message's");
            };
            header_at(&store, &name, user("N7LEM"))
                .await
                .map(|header| header.id)
                .map_err(|e| e.to_string())
        };
        assert_eq!(found("/N7LEM/1_x.txt").await, Ok(Id(3)));
        assert_eq!(found("/n7lem/2_x.txt").await, Ok(Id(5)));
        assert_eq!(found("/WX/1_x.txt").await, Ok(Id(2)));
        assert_eq!(found("/wx/2_x.txt").await, Ok(Id(4)));
        assert_eq!(found("/K1ABC/1_x.txt").await, Err("not yours to read".to_owned()));
        for absent in ["/WX/3_x.txt", "/N7LEM/3_x.txt", "/N7LEM/SENT/1_x.txt"] {
            assert_eq!(found(absent).await, Err("no such message".to_owned()), "{absent}");
        }
        store.kill_by_ids(&[Id(2)], Requester::Station).await.unwrap();
        assert_eq!(found("/WX/1_x.txt").await, Ok(Id(2)));
    }

    async fn refusal_of(path: &str, requester: Requester) -> String {
        let node = station::Id::parse("N7LEM").unwrap();
        contents(&seeded().await, Path::new(path), requester, &node).await.unwrap_err().to_string()
    }

    #[tokio::test]
    async fn a_personal_message_is_not_served_to_a_reader_who_has_not_logged_in() {
        assert_eq!(refusal_of("/K1ABC/1_x.txt", ANYONE).await, "not yours to read");
    }

    #[tokio::test]
    async fn a_personal_message_is_not_served_to_another_user() {
        assert_eq!(refusal_of("/K1ABC/1_x.txt", user("N7LEM")).await, "not yours to read");
    }

    #[tokio::test]
    async fn a_personal_message_is_not_served_as_a_bulletin_even_to_the_sysop() {
        let sysop = Requester::Sysop(station::Callsign::new("N7LEM").unwrap());
        assert_eq!(refusal_of("/K1ABC/1_x.txt", sysop).await, "not yours to read");
    }

    #[tokio::test]
    async fn contents_are_the_message_rendered_for_the_station() {
        let store = seeded().await;
        let node = station::Id::parse("N7LEM").unwrap();
        let bulletin = Path::new("/WX/1_x.txt");
        assert_eq!(
            String::from_utf8(contents(&store, bulletin, ANYONE, &node).await.unwrap()).unwrap(),
            "From: <w1aw@n7lem>\r\n\
             To: <wx@n7lem>\r\n\
             Subject: x\r\n\
             Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
             Message-ID: <2@n7lem>\r\n\
             \r\n\
             weather"
        );
        assert!(matches!(
            contents(&store, Path::new("/WX"), ANYONE, &node).await,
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
