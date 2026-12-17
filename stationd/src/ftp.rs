// SPDX-License-Identifier: ISC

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

use async_trait::async_trait;
use libunftp::options::FtpsRequired;
use libunftp::{Server, ServerBuilder};
use tokio_util::either::Either;
use unftp_core::auth::{
    AuthenticationError, Authenticator, Credentials, Principal, UserDetail, UserDetailError,
    UserDetailProvider,
};
use unftp_core::storage::{self, Fileinfo, Metadata, Permissions, StorageBackend};

use crate::files;
use urf::store::message;

use urf::types::station;

use urf::auth;
use urf::tls::TlsState;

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
        let Ok(operator) = urf::types::station::Callsign::new(username) else {
            return Err(AuthenticationError::BadUser);
        };
        match self.auth.log_in("FTP", &operator, password).await {
            Ok(_) => Ok(Principal { username: username.to_ascii_uppercase() }),
            Err(_) => Err(AuthenticationError::BadPassword),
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
}

fn refused(e: files::NotServed) -> storage::Error {
    let kind = match e {
        files::NotServed::NoSuchFile => storage::ErrorKind::PermanentFileNotAvailable,
        files::NotServed::NotADirectory => storage::ErrorKind::PermanentDirectoryNotAvailable,
        files::NotServed::NotYours => storage::ErrorKind::PermissionDenied,
        files::NotServed::Store(_) => storage::ErrorKind::LocalError,
    };
    storage::Error::new(kind, e)
}

impl Meta {
    fn of(kind: files::Kind, opened: SystemTime) -> Self {
        match kind {
            files::Kind::Dir => Self::dir(opened),
            files::Kind::File { size, created } => Self::file(size, created),
        }
    }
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
        let kind = files::stat(&self.messages, path.as_ref(), self.operator.as_ref());
        Ok(Meta::of(kind.map_err(refused)?, self.opened))
    }

    async fn list<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        path: P,
    ) -> storage::Result<Vec<Fileinfo<PathBuf, Self::Metadata>>> {
        let entries = files::list(&self.messages, path.as_ref(), self.operator.as_ref());
        Ok(entries
            .map_err(refused)?
            .into_iter()
            .map(|entry| Fileinfo {
                path: PathBuf::from(entry.name),
                metadata: Meta::of(entry.kind, self.opened),
            })
            .collect())
    }

    async fn get<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        path: P,
        start_pos: u64,
    ) -> storage::Result<Box<dyn tokio::io::AsyncRead + Send + Sync + Unpin>> {
        let bytes =
            files::contents(&self.messages, path.as_ref(), self.operator.as_ref(), &self.node_id)
                .map_err(refused)?;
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
        match files::classify_path(path.as_ref()) {
            files::VPath::Root
            | files::VPath::Bulletins
            | files::VPath::BulletinCategory(_)
            | files::VPath::Personal => Ok(()),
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
    binding: urf::serve::Binding,
    passive_ports: (u16, u16),
    auth: auth::AuthService,
    node_id: station::Id,
    messages: message::Handle,
) -> Result<urf::serve::Serving, io::Error> {
    let server = server(messages, node_id, auth, passive_ports, binding.tls.as_ref())?;
    serve(urf::serve::Binding { tls: None, ..binding }, Arc::new(server)).await
}

async fn serve(
    binding: urf::serve::Binding,
    server: Arc<Server<Storage, User>>,
) -> Result<urf::serve::Serving, io::Error> {
    let bound = urf::serve::bind(binding, "FTP").await?;
    Ok(bound.connections(move |stream, _addr| session(server.clone(), stream)))
}

fn server(
    messages: message::Handle,
    node_id: station::Id,
    auth: auth::AuthService,
    passive_ports: (u16, u16),
    tls: Option<&TlsState>,
) -> Result<Server<Storage, User>, io::Error> {
    let server = ServerBuilder::with_user_detail_provider(
        Box::new(move || Storage::new(messages.clone(), node_id, SystemTime::now())),
        Arc::new(UserProvider),
    )
    .authenticator(Arc::new(Auth { auth }))
    .passive_ports(passive_ports.0..=passive_ports.1)
    .greeting("ubb BBS FTP server ready");
    let server = match tls {
        Some(tls) => server
            .ftps_manual::<PathBuf>(tls.acceptor().config().clone())
            .ftps_required(FtpsRequired::All, FtpsRequired::All),
        None => server,
    };
    server.build().map_err(|e| io::Error::other(e.to_string()))
}

async fn session(
    server: Arc<Server<Storage, User>>,
    stream: urf::serve::Connection,
) -> Result<(), io::Error> {
    let Either::Left(stream) = stream else {
        return Err(io::Error::other("no FTP over TLS"));
    };
    server.service(stream).await.map_err(|e| io::Error::other(e.to_string()))
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn seeded() -> (Storage, urf::types::message::Id, urf::types::message::Id) {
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
}
