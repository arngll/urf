// SPDX-License-Identifier: MIT

//! FTP server providing read-only access to the BBS message store.
//!
//! Uses [libunftp](https://crates.io/crates/libunftp) for protocol
//! handling, implementing a custom [`StorageBackend`] that presents
//! messages as a virtual filesystem:
//!
//! ```text
//! /                           root
//! /bulletins/                 bulletin categories
//! /bulletins/<CATEGORY>/      bulletins in category
//! /bulletins/<CATEGORY>/<id>_<subject>.txt
//! /personal/                  personal messages for logged-in user
//! /personal/<id>_<subject>.txt
//! ```

use std::fmt::{self, Debug, Display, Formatter};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;
use winnow::ascii::dec_uint;
use winnow::combinator::{alt, eof, terminated};
use winnow::error::ContextError;
use winnow::prelude::*;

use async_trait::async_trait;
use libunftp::ServerBuilder;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use unftp_core::auth::{
    AuthenticationError, Authenticator, Credentials, Principal, UserDetail, UserDetailError,
    UserDetailProvider,
};
use unftp_core::storage::{self, Fileinfo, Metadata, Permissions, StorageBackend};

use crate::store::message;

use crate::types::station;

use crate::apps::auth;

// ── User ─────────────────────────────────────────────────────────

/// Authenticated FTP user.  Holds the callsign for personal mail access.
#[derive(Debug, Clone)]
pub(crate) struct User {
    call: station::Callsign,
}

impl User {
    pub(crate) fn call(&self) -> &station::Callsign {
        &self.call
    }
}

impl Display for User {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.call.as_str())
    }
}

impl UserDetail for User {}

// ── Authenticator ────────────────────────────────────────────────

/// Authenticates FTP users against the station's auth service.
pub(crate) struct Auth {
    auth: auth::AuthService,
}

impl Debug for Auth {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Auth").finish_non_exhaustive()
    }
}

#[async_trait]
impl Authenticator for Auth {
    async fn authenticate(
        &self,
        username: &str,
        creds: &Credentials,
    ) -> Result<Principal, AuthenticationError> {
        let password = creds.password.as_deref().unwrap_or("");
        let Ok(operator) = crate::types::station::Callsign::new(username) else {
            return Err(AuthenticationError::BadUser);
        };
        if matches!(
            self.auth.verify_password(&operator, password).await,
            crate::identity::Verified::Authenticated { .. }
        ) {
            log::info!("FTP: auth success for {username}");
            Ok(Principal { username: username.to_ascii_uppercase() })
        } else {
            log::info!("FTP: auth failed for {username}");
            Err(AuthenticationError::BadPassword)
        }
    }
}

/// Converts a [`Principal`] into a [`User`].
#[derive(Debug)]
struct UserProvider;

#[async_trait]
impl UserDetailProvider for UserProvider {
    type User = User;

    async fn provide_user_detail(&self, principal: &Principal) -> Result<User, UserDetailError> {
        let call = station::Callsign::new(&principal.username)
            .map_err(|e| UserDetailError::with_source("not a callsign", e))?;
        Ok(User { call })
    }
}

// ── Virtual filesystem metadata ──────────────────────────────────

/// Metadata for a virtual file or directory in the BBS store.
#[derive(Debug, Clone)]
pub(crate) struct Meta {
    is_dir: bool,
    size: u64,
    modified: SystemTime,
}

impl Meta {
    fn dir(at: SystemTime) -> Self {
        Self { is_dir: true, size: 0, modified: at }
    }

    fn file(size: u64, created: jiff::Timestamp) -> Self {
        let modified = std::time::Duration::try_from(created.as_duration())
            .map_or(std::time::UNIX_EPOCH, |since| std::time::UNIX_EPOCH + since);
        Self { is_dir: false, size, modified }
    }
}

impl Metadata for Meta {
    fn len(&self) -> u64 {
        self.size
    }

    fn is_dir(&self) -> bool {
        self.is_dir
    }

    fn is_file(&self) -> bool {
        !self.is_dir
    }

    fn is_symlink(&self) -> bool {
        false
    }

    fn modified(&self) -> storage::Result<SystemTime> {
        Ok(self.modified)
    }

    fn gid(&self) -> u32 {
        0
    }

    fn uid(&self) -> u32 {
        0
    }

    fn permissions(&self) -> Permissions {
        if self.is_dir { Permissions(0o755) } else { Permissions(0o444) }
    }
}

// ── Storage backend ──────────────────────────────────────────────

/// Virtual filesystem backed by the BBS message store.
#[derive(Clone)]
pub(crate) struct Storage {
    messages: message::Handle,
    node_id: station::Id,
    /// Set after `enter()` — the authenticated user's callsign.
    operator: Option<station::Callsign>,
    opened: SystemTime,
}

impl Debug for Storage {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Storage")
            .field("node_id", &self.node_id)
            .field("operator", &self.operator)
            .finish_non_exhaustive()
    }
}

impl Storage {
    fn new(messages: message::Handle, node_id: station::Id, opened: SystemTime) -> Self {
        Self { messages, node_id, operator: None, opened }
    }

    fn header_at(&self, filed: Filed<'_>) -> storage::Result<crate::types::message::Header> {
        header_at(&self.messages, filed, self.operator.as_ref()).map_err(|e| match e {
            NotServed::NoSuchFile => {
                storage::Error::new(storage::ErrorKind::PermanentFileNotAvailable, e)
            }
            NotServed::NotYours => storage::Error::new(storage::ErrorKind::PermissionDenied, e),
            NotServed::Store(e) => storage::Error::new(storage::ErrorKind::LocalError, e),
        })
    }
}

/// Why a message file is not served at a path.
#[derive(Debug, thiserror::Error)]
pub(crate) enum NotServed {
    #[error("no such message")]
    NoSuchFile,
    #[error("not yours to read")]
    NotYours,
    #[error(transparent)]
    Store(#[from] crate::store::error::StoreError),
}

/// The header a message file names, once the path and the operator
/// are allowed to read it.
pub(crate) fn header_at(
    messages: &message::Handle,
    filed: Filed<'_>,
    operator: Option<&station::Callsign>,
) -> Result<crate::types::message::Header, NotServed> {
    let id = parse_msg_id(filed.file()).ok_or(NotServed::NoSuchFile)?;
    let hdr = messages.get_header(id)?.ok_or(NotServed::NoSuchFile)?;
    let served = match filed {
        Filed::Bulletin { category, .. } => {
            hdr.msg_type == crate::types::message::Type::Bulletin
                && hdr.to.eq_ignore_ascii_case(category)
        }
        Filed::Personal { .. } => {
            hdr.msg_type == crate::types::message::Type::Personal
                && operator.is_some_and(|operator| hdr.readable_by(operator, false))
        }
    };
    if !served {
        return Err(NotServed::NotYours);
    }
    Ok(hdr)
}

/// Sanitize a subject line for use as a filename component.
pub(crate) fn sanitize_subject(s: &str) -> String {
    s.chars()
        .map(
            |c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' },
        )
        .take(60)
        .collect()
}

/// Build a virtual filename from a message header.
pub(crate) fn msg_filename(hdr: &crate::types::message::Header) -> String {
    let subj = sanitize_subject(&hdr.subject);
    format!("{}_{}.txt", hdr.id, if subj.is_empty() { "untitled" } else { &subj })
}

/// Parse a message ID from a virtual filename like "42_subject.txt".
pub(crate) fn parse_msg_id(filename: &str) -> Option<crate::types::message::Id> {
    let mut input = filename;
    terminated(dec_uint::<_, u32, ContextError>, alt(('_'.void(), eof.void())))
        .parse_next(&mut input)
        .ok()
        .map(crate::types::message::Id)
}

/// Decompose a virtual path into its logical parts.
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
    fn file(self) -> &'a str {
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

/// Extract unique bulletin categories from message headers.
pub(crate) fn bulletin_categories(headers: &[crate::types::message::Header]) -> Vec<String> {
    let mut cats: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for hdr in headers {
        if hdr.msg_type == crate::types::message::Type::Bulletin && !hdr.to.is_empty() {
            cats.insert(hdr.to.to_ascii_uppercase());
        }
    }
    cats.into_iter().collect()
}

/// List known bulletin categories by scanning message headers.
fn list_categories(messages: &message::Handle) -> Result<Vec<String>, storage::Error> {
    let headers = messages
        .list_all(crate::types::message::Id(0), message::LIST_LIMIT)
        .map_err(|e| storage::Error::new(storage::ErrorKind::LocalError, e))?;
    Ok(bulletin_categories(&headers))
}

#[async_trait]
impl StorageBackend<User> for Storage {
    type Metadata = Meta;

    fn enter(&mut self, user: &User) -> io::Result<()> {
        self.operator = Some(user.call().to_owned());
        Ok(())
    }

    fn name(&self) -> &'static str {
        "BBS message store"
    }

    async fn metadata<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        path: P,
    ) -> storage::Result<Self::Metadata> {
        match classify_path(path.as_ref()) {
            VPath::Root | VPath::Bulletins | VPath::BulletinCategory(_) | VPath::Personal => {
                Ok(Meta::dir(self.opened))
            }
            VPath::Message(filed) => {
                let hdr = self.header_at(filed)?;
                Ok(Meta::file(hdr.body_length as u64, hdr.created))
            }
            VPath::NotFound => {
                Err(storage::Error::new(storage::ErrorKind::PermanentFileNotAvailable, "not found"))
            }
        }
    }

    async fn list<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        path: P,
    ) -> storage::Result<Vec<Fileinfo<PathBuf, Self::Metadata>>> {
        match classify_path(path.as_ref()) {
            VPath::Root => {
                let mut entries = vec![Fileinfo {
                    path: PathBuf::from("bulletins"),
                    metadata: Meta::dir(self.opened),
                }];
                if self.operator.is_some() {
                    entries.push(Fileinfo {
                        path: PathBuf::from("personal"),
                        metadata: Meta::dir(self.opened),
                    });
                }
                Ok(entries)
            }
            VPath::Bulletins => {
                let cats = list_categories(&self.messages)?;
                Ok(cats
                    .into_iter()
                    .map(|cat| Fileinfo {
                        path: PathBuf::from(cat),
                        metadata: Meta::dir(self.opened),
                    })
                    .collect())
            }
            VPath::BulletinCategory(cat) => {
                let headers = self
                    .messages
                    .list_bulletins(cat, crate::types::message::Id(0), message::LIST_LIMIT)
                    .map_err(|e| storage::Error::new(storage::ErrorKind::LocalError, e))?;
                Ok(headers
                    .iter()
                    .map(|hdr| Fileinfo {
                        path: PathBuf::from(msg_filename(hdr)),
                        metadata: Meta::file(hdr.body_length as u64, hdr.created),
                    })
                    .collect())
            }
            VPath::Personal => {
                let Some(operator) = self.operator.as_ref() else {
                    return Err(storage::Error::new(
                        storage::ErrorKind::PermissionDenied,
                        "not authenticated",
                    ));
                };
                let headers = self
                    .messages
                    .list_for_user(operator, crate::types::message::Id(0), message::LIST_LIMIT)
                    .map_err(|e| storage::Error::new(storage::ErrorKind::LocalError, e))?;
                Ok(headers
                    .iter()
                    .map(|hdr| Fileinfo {
                        path: PathBuf::from(msg_filename(hdr)),
                        metadata: Meta::file(hdr.body_length as u64, hdr.created),
                    })
                    .collect())
            }
            _ => Err(storage::Error::new(
                storage::ErrorKind::PermanentDirectoryNotAvailable,
                "not a directory",
            )),
        }
    }

    async fn get<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        path: P,
        start_pos: u64,
    ) -> storage::Result<Box<dyn tokio::io::AsyncRead + Send + Sync + Unpin>> {
        let VPath::Message(filed) = classify_path(path.as_ref()) else {
            return Err(storage::Error::new(
                storage::ErrorKind::PermanentFileNotAvailable,
                "not a file",
            ));
        };
        let hdr = self.header_at(filed)?;
        let body = self
            .messages
            .read_body(hdr.id)
            .map_err(|e| storage::Error::new(storage::ErrorKind::LocalError, e))?;

        let rendered = crate::mail::rfc822::render(&hdr, &body, &self.node_id);
        let bytes = rendered.into_bytes();
        let start = usize::try_from(start_pos).unwrap_or(usize::MAX);
        let slice = if start < bytes.len() { &bytes[start..] } else { &[] };
        Ok(Box::new(io::Cursor::new(slice.to_vec())))
    }

    async fn put<
        P: AsRef<Path> + Send + Debug,
        R: tokio::io::AsyncRead + Send + Sync + Unpin + 'static,
    >(
        &self,
        _user: &User,
        _input: R,
        _path: P,
        _start_pos: u64,
    ) -> storage::Result<u64> {
        Err(storage::Error::new(storage::ErrorKind::PermissionDenied, "read-only store"))
    }

    async fn del<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        _path: P,
    ) -> storage::Result<()> {
        Err(storage::Error::new(storage::ErrorKind::PermissionDenied, "read-only store"))
    }

    async fn mkd<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        _path: P,
    ) -> storage::Result<()> {
        Err(storage::Error::new(storage::ErrorKind::PermissionDenied, "read-only store"))
    }

    async fn rename<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        _from: P,
        _to: P,
    ) -> storage::Result<()> {
        Err(storage::Error::new(storage::ErrorKind::PermissionDenied, "read-only store"))
    }

    async fn rmd<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        _path: P,
    ) -> storage::Result<()> {
        Err(storage::Error::new(storage::ErrorKind::PermissionDenied, "read-only store"))
    }

    async fn cwd<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        path: P,
    ) -> storage::Result<()> {
        match classify_path(path.as_ref()) {
            VPath::Root | VPath::Bulletins | VPath::BulletinCategory(_) | VPath::Personal => Ok(()),
            _ => Err(storage::Error::new(
                storage::ErrorKind::PermanentDirectoryNotAvailable,
                "not a directory",
            )),
        }
    }
}

// ── Server spawn ─────────────────────────────────────────────────

/// Start the FTP server, returning a handle to the spawned task.
pub async fn start_ftp_server(
    addr: std::net::SocketAddr,
    passive_ports: (u16, u16),
    auth: auth::AuthService,
    node_id: station::Id,
    messages: message::Handle,
    cancel: CancellationToken,
) -> Result<JoinHandle<()>, io::Error> {
    let messages_clone = messages;

    let authenticator = Arc::new(Auth { auth });

    let server = ServerBuilder::with_user_detail_provider(
        Box::new(move || Storage::new(messages_clone.clone(), node_id.clone(), SystemTime::now())),
        Arc::new(UserProvider),
    )
    .authenticator(authenticator)
    .passive_ports(passive_ports.0..=passive_ports.1)
    .greeting("220 noded BBS FTP server ready")
    .build()
    .map_err(|e| io::Error::other(e.to_string()))?;

    let addr_str = addr.to_string();
    let handle = tokio::spawn(async move {
        tokio::select! {
            result = server.listen(addr_str) => {
                if let Err(e) = result {
                    log::error!("FTP server error: {e}");
                }
            }
            () = cancel.cancelled() => {
                log::info!("FTP server shutting down");
            }
        }
    });

    log::info!("FTP server listening on {addr}");
    Ok(handle)
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn seeded() -> (Storage, crate::types::message::Id, crate::types::message::Id) {
        use crate::types::message::{Header, Id, Type};
        let store = message::Handle::open(Path::new(":memory:")).unwrap();
        let header = |msg_type, from: &str, to: &str| Header {
            id: Id(0),
            msg_type,
            from: from.into(),
            to: to.into(),
            at: None,
            bid: None,
            subject: "x".into(),
            body_length: 0,
            created: jiff::Timestamp::UNIX_EPOCH,
            ..Default::default()
        };
        let theirs =
            store.create_message(header(Type::Personal, "W1AW", "K1ABC"), "their secret").unwrap();
        let bulletin =
            store.create_message(header(Type::Bulletin, "W1AW", "WX"), "weather").unwrap();
        let opened = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let mut storage = Storage::new(store, station::Id::parse("N7LEM").unwrap(), opened);
        StorageBackend::<User>::enter(
            &mut storage,
            &User { call: station::Callsign::new("N7LEM").unwrap() },
        )
        .unwrap();
        (storage, theirs, bulletin)
    }

    async fn fetched(storage: &Storage, path: &str) -> Result<String, storage::ErrorKind> {
        use tokio::io::AsyncReadExt;
        let user = User { call: station::Callsign::new("N7LEM").unwrap() };
        let mut reader = StorageBackend::<User>::get(storage, &user, Path::new(path), 0)
            .await
            .map_err(|e| e.kind())?;
        let mut text = String::new();
        reader.read_to_string(&mut text).await.unwrap();
        Ok(text)
    }

    #[tokio::test]
    async fn someone_elses_personal_message_is_not_served_under_any_path() {
        let (storage, theirs, _) = seeded();
        let user = User { call: station::Callsign::new("N7LEM").unwrap() };
        for path in [format!("/personal/{theirs}_x.txt"), format!("/bulletins/WX/{theirs}_x.txt")] {
            assert_eq!(
                fetched(&storage, &path).await,
                Err(storage::ErrorKind::PermissionDenied),
                "{path}"
            );
            let meta = StorageBackend::<User>::metadata(&storage, &user, Path::new(&path)).await;
            assert_eq!(
                meta.map(|_| ()).map_err(|e| e.kind()),
                Err(storage::ErrorKind::PermissionDenied),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn a_bulletin_is_served_from_its_category_only() {
        let (storage, _, bulletin) = seeded();
        assert_eq!(
            fetched(&storage, &format!("/bulletins/WX/{bulletin}_x.txt")).await,
            Ok(format!(
                "From: <w1aw@n7lem>\r\n\
                 To: <wx@n7lem>\r\n\
                 Subject: x\r\n\
                 Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
                 Message-ID: <{bulletin}@n7lem>\r\n\
                 \r\n\
                 weather"
            ))
        );
        assert_eq!(
            fetched(&storage, &format!("/bulletins/DX/{bulletin}_x.txt")).await,
            Err(storage::ErrorKind::PermissionDenied)
        );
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

    #[test]
    fn parse_msg_id_valid() {
        assert_eq!(parse_msg_id("42_hello_world.txt"), Some(crate::types::message::Id(42)));
    }

    #[test]
    fn parse_msg_id_no_underscore() {
        assert_eq!(parse_msg_id("nodigits.txt"), None);
    }

    #[test]
    fn parse_msg_id_zero() {
        assert_eq!(parse_msg_id("0_zero.txt"), Some(crate::types::message::Id(0)));
    }

    #[test]
    fn sanitize_strips_special() {
        assert_eq!(sanitize_subject("Hello World!"), "Hello_World_");
        assert_eq!(sanitize_subject("test/path"), "test_path");
    }

    #[test]
    fn msg_filename_format() {
        let hdr = crate::types::message::Header {
            id: crate::types::message::Id(42),
            subject: "Weather Report".into(),
            ..test_header()
        };
        assert_eq!(msg_filename(&hdr), "42_Weather_Report.txt");
    }

    #[test]
    fn msg_filename_empty_subject() {
        let hdr = crate::types::message::Header {
            id: crate::types::message::Id(1),
            subject: String::new(),
            ..test_header()
        };
        assert_eq!(msg_filename(&hdr), "1_untitled.txt");
    }

    fn test_header() -> crate::types::message::Header {
        let mut header = crate::test_util::header(
            1,
            crate::types::message::Type::Personal,
            "N7LEM",
            "VK2DOT",
            "Test",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        header.body_length = 100;
        header
    }
}
