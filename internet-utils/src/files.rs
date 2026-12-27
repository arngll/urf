// SPDX-License-Identifier: ISC

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use messagesd_client::message::{self, LIST_LIMIT, Requester, Scope};
use messagesd_client::{Error, Refusal};
use urf::station;
use urf_mail::message::{self as types, Area, Header, Id, Name, Recipient, Selection, Type};

use crate::{percent, rfc822};

mod changes;

pub use changes::{NotChanged, make_directory, move_file, remove_directory};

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
    Store(Error),
}

impl From<Error> for NotServed {
    fn from(error: Error) -> Self {
        match error {
            Error::Refused(Refusal::NotFound(_) | Refusal::NoneAt(_)) => Self::NoSuchFile,
            Error::Refused(Refusal::NotYours(_)) => Self::NotYours,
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
    let header = messages.get_named(name, requester).await?;
    let user = requester.callsign();
    let in_users_area = user.is_some_and(|user| name.area.is_of(user));
    let served = match header.msg_type {
        Type::Bulletin => true,
        Type::Personal => in_users_area,
        Type::Traffic => false,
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
    let components: Vec<&[u8]> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.as_bytes()),
            _ => None,
        })
        .collect();
    let area = |levels: &[&[u8]]| percent::area(levels.iter().copied());

    let classified = match components.as_slice() {
        [] => Some(VPath::Root),
        [levels @ .., file] if !levels.is_empty() => match urf_mail::file::number(file) {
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
    Made { user: &'a station::Callsign, area: Area },
    Bulletins(Recipient),
}

async fn directory_of<'a>(
    messages: &message::Handle,
    area: &Area,
    requester: &'a Requester,
) -> Result<Option<Directory<'a>>, Error> {
    if let Some(user) = requester.callsign() {
        if *area == Area::of_user(user) {
            return Ok(Some(Directory::Own(user)));
        }
        if *area == Area::sent_by(user) {
            return Ok(Some(Directory::SentBy(user)));
        }
        if made_areas(messages, user).await?.contains(area) {
            return Ok(Some(Directory::Made { user, area: area.clone() }));
        }
    }
    let mut categories = messages.categories(None).await?.into_iter().map(|category| category.name);
    let category = categories.find(|name| Area::addressed_to(name).as_ref() == Some(area));
    Ok(category.map(Directory::Bulletins))
}

async fn made_areas(
    messages: &message::Handle,
    user: &station::Callsign,
) -> Result<Vec<Area>, Error> {
    let made = messages.made_areas(user, Requester::User(*user)).await?;
    Ok(made.into_iter().map(|made| made.area).collect())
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
        let level = area.levels().last().unwrap_or_default();
        let is_dots = level == "." || level == "..";
        let name =
            percent::encode(level, |octet| octet.is_ascii_graphic() && !(is_dots && octet == b'.'));
        Self { name, kind: Kind::Dir }
    }
}

async fn file(
    messages: &message::Handle,
    header: &Header,
    requester: Requester,
    node_id: &station::Id,
) -> Result<Kind, NotServed> {
    let body = messages.read_body(header.id, requester).await?;
    let size = rfc822::size(header, &String::from_utf8_lossy(&body), node_id);
    Ok(Kind::File { size: size as u64, created: header.created })
}

pub async fn stat(
    messages: &message::Handle,
    path: &Path,
    requester: Requester,
    node_id: &station::Id,
) -> Result<Kind, NotServed> {
    match classify_path(path) {
        VPath::Root => Ok(Kind::Dir),
        VPath::Area(area) => match directory_of(messages, &area, &requester).await? {
            Some(_) => Ok(Kind::Dir),
            None => Err(NotServed::NoSuchFile),
        },
        VPath::Message(name) => {
            let header = header_at(messages, &name, requester).await?;
            file(messages, &header, requester, node_id).await
        }
        VPath::NotFound => Err(NotServed::NoSuchFile),
    }
}

pub async fn list(
    messages: &message::Handle,
    path: &Path,
    requester: Requester,
    node_id: &station::Id,
) -> Result<Vec<Entry>, NotServed> {
    let area = match classify_path(path) {
        VPath::Root => return list_root(messages, requester).await,
        VPath::Area(area) => area,
        VPath::Message(_) | VPath::NotFound => return Err(NotServed::NotADirectory),
    };
    let directory =
        directory_of(messages, &area, &requester).await?.ok_or(NotServed::NotADirectory)?;
    let (mut entries, filed) = match directory {
        Directory::Own(user) => list_own(messages, user).await?,
        Directory::SentBy(user) => (Vec::new(), messages.list_sent(user, Id(0), LIST_LIMIT).await?),
        Directory::Made { user, area } => list_made(messages, user, &area).await?,
        Directory::Bulletins(category) => {
            (Vec::new(), messages.list_bulletins(category.as_bstr(), Id(0), LIST_LIMIT).await?)
        }
    };
    for types::Entry { name, header } in &filed {
        match file(messages, header, requester, node_id).await {
            Ok(kind) => {
                entries.push(Entry { name: urf_mail::file::name(name.number, header), kind });
            }
            Err(NotServed::NoSuchFile | NotServed::NotYours) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(entries)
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
) -> Result<(Vec<Entry>, Vec<types::Entry>), Error> {
    let mut filed = messages.list_for_user(user, Id(0), LIST_LIMIT).await?;
    filed.extend(messages.list_bulletins(user.as_str(), Id(0), LIST_LIMIT).await?);
    filed.sort_by_key(|entry| entry.name.number);
    let mut entries = vec![Entry::dir(&Area::sent_by(user))];
    entries.extend(made_in(messages, user, &Area::of_user(user)).await?);
    Ok((entries, filed))
}

async fn list_made(
    messages: &message::Handle,
    user: &station::Callsign,
    area: &Area,
) -> Result<(Vec<Entry>, Vec<types::Entry>), Error> {
    let scope = Scope { requester: Requester::User(*user), killed: false };
    let mut filed = messages.select(&Selection::Area(area.clone()), &scope).await?;
    filed.sort_by_key(|entry| entry.name.number);
    Ok((made_in(messages, user, area).await?, filed))
}

async fn made_in(
    messages: &message::Handle,
    user: &station::Callsign,
    above: &Area,
) -> Result<Vec<Entry>, Error> {
    let made = made_areas(messages, user).await?;
    let directly_in = made.iter().filter(|area| area.above().as_ref() == Some(above));
    Ok(directly_in.map(Entry::dir).collect())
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
    let attached = messages.read_attachments(&hdr, requester).await?;
    let text = String::from_utf8_lossy(&body);
    Ok(rfc822::render(&hdr, &text, &attached, node_id).into_bytes())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use testkit::files::{filed, stored};
    use urf_mail::message::Type;
    use urf_mail::message::testing::{area, name};

    use super::*;

    #[tokio::test]
    async fn a_file_is_the_message_of_its_number_in_the_directorys_area() {
        let served = filed();
        stored(&served.stores, Type::Personal, "N7LEM", "hello");
        stored(&served.stores, Type::Bulletin, "WX", "gale warning");
        stored(&served.stores, Type::Bulletin, "N7LEM", "hi all");
        let store = served.client.messages;
        let reader = Requester::User("N7LEM".parse::<station::Callsign>().unwrap());
        let found = async |path: &str| {
            let VPath::Message(name) = classify_path(Path::new(path)) else {
                panic!("{path} is not a message's");
            };
            header_at(&store, &name, reader)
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
        store.kill_message(Id(2), Requester::Station).await.unwrap();
        assert_eq!(found("/WX/1_x.txt").await, Ok(Id(2)));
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
    fn a_directory_is_named_with_the_octets_that_are_not_ascii_and_the_percent_sign_in_hex() {
        for (path, name) in [
            (&b"/M\xDCLLER"[..], "M%DCLLER"),
            (b"/50%", "50%25"),
            (b"/AT&T", "AT&T"),
            (b"/WX.NE", "WX.NE"),
            (b"/..", "%2E%2E"),
            (b"/.", "%2E"),
            (b"/...", "..."),
        ] {
            assert_eq!(Entry::dir(&area(path)).name, name);
            let read = classify_path(&Path::new("/").join(name));
            assert_eq!(read, VPath::Area(area(path)), "{name}");
        }
        let message = classify_path(Path::new("/m%dcller/42_x.txt"));
        assert_eq!(message, VPath::Message(name(b"/M\xDCLLER/42")));
        for bad in ["/WX%2FNE", "/50%", "/%zz/42_x.txt"] {
            assert_eq!(classify_path(Path::new(bad)), VPath::NotFound, "{bad}");
        }
    }

    #[test]
    fn a_path_with_an_empty_level_is_nothing() {
        assert_eq!(classify_path(Path::new("/ ")), VPath::NotFound);
        assert_eq!(classify_path(Path::new("/ /7_hello.txt")), VPath::NotFound);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn the_name_of_a_directory_is_ascii_and_reads_back_as_its_area(
            level in urf_mail::message::testing::level(),
        ) {
            let area = area([b"/".as_slice(), &level].concat());
            let name = Entry::dir(&area).name;
            prop_assert!(name.is_ascii());
            prop_assert_eq!(classify_path(&Path::new("/").join(name)), VPath::Area(area));
        }
    }
}
