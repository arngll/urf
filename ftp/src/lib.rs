// SPDX-License-Identifier: ISC

//! FTP server providing access to the BBS message store.
//!
//! Uses [libunftp](https://crates.io/crates/libunftp) for protocol
//! handling, implementing a custom [`StorageBackend`] that presents
//! messages as a virtual filesystem:
//!
//! ```text
//! /                           root
//! /<CATEGORY>/                bulletins in category
//! /<CATEGORY>/<id>_<subject>.txt
//! /<CALLSIGN>/                personal messages for logged-in user
//! /<CALLSIGN>/<id>_<subject>.txt
//! /<CALLSIGN>/SENT/           messages the logged-in user sent
//! /<CALLSIGN>/SENT/<id>_<subject>.txt
//! ```

use std::fmt::{self, Debug, Display, Formatter};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::ops::RangeInclusive;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use libunftp::options::{Binder, FtpsRequired};
use libunftp::{Server, ServerBuilder};
use rand::seq::IteratorRandom;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpSocket, TcpStream};
use tokio::sync::{Mutex, mpsc};
use tokio_util::task::TaskTracker;
use tokio_util::task::task_tracker::TaskTrackerToken;
use unftp_core::auth::{
    AuthenticationError, Authenticator, Credentials, Principal, UserDetail, UserDetailError,
    UserDetailProvider,
};
use unftp_core::storage::{self, Fileinfo, Metadata, Permissions, StorageBackend};

use internet_utils::files;
use internet_utils::serve::MOST_UNREAD;
use internet_utils::services;
use messagesd_client::message::{self, Requester};

use urf::station;
use urf::tcp::end_if_unread;
use urf_config::PortRange;

use internet_utils::tls::TlsState;
use userd_client::{Checked, PasswordLogin, auth};

const BACKLOG: i32 = 1;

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
    password_login: Mutex<PasswordLogin>,
    farewell: mpsc::Sender<&'static str>,
}

impl Auth {
    async fn close_with(&self, farewell: &'static str) -> Result<Principal, AuthenticationError> {
        let _ = self.farewell.send(farewell).await;
        std::future::pending().await
    }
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
        let mut password_login = self.password_login.lock().await;
        let (refusal, next) = match username.parse::<urf::station::Callsign>() {
            Ok(operator) => match password_login.check(&operator, password).await {
                Checked::LoggedIn(_) => {
                    return Ok(Principal { username: username.to_ascii_uppercase() });
                }
                Checked::Refused(next) => (AuthenticationError::BadPassword, next),
                Checked::Unanswered => return self.close_with(UNAVAILABLE).await,
            },
            Err(_) => (AuthenticationError::BadUser, password_login.refuse().await),
        };
        if next.is_break() {
            return self.close_with(TOO_MANY_FAILED).await;
        }
        Err(refusal)
    }
}

/// Converts a [`Principal`] into a [`User`].
#[derive(Debug)]
struct UserProvider;

#[async_trait]
impl UserDetailProvider for UserProvider {
    type User = User;

    async fn provide_user_detail(&self, principal: &Principal) -> Result<User, UserDetailError> {
        let call = principal
            .username
            .parse::<station::Callsign>()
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
    /// The authenticated user, or `Anonymous` before `enter()` is called.
    requester: Requester,
    opened: SystemTime,
    _transfer: TaskTrackerToken,
}

impl Debug for Storage {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Storage")
            .field("node_id", &self.node_id)
            .field("requester", &self.requester)
            .finish_non_exhaustive()
    }
}

impl Storage {
    fn new(
        messages: message::Handle,
        node_id: station::Id,
        opened: SystemTime,
        transfer: TaskTrackerToken,
    ) -> Self {
        Self { messages, node_id, requester: Requester::Anonymous, opened, _transfer: transfer }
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

fn unchanged(e: files::NotChanged) -> storage::Error {
    let kind = match e {
        files::NotChanged::NameNotAllowed | files::NotChanged::AlreadyThere => {
            storage::ErrorKind::FileNameNotAllowedError
        }
        files::NotChanged::NotEmpty => storage::ErrorKind::PermanentDirectoryNotEmpty,
        files::NotChanged::NoSuchDirectory => storage::ErrorKind::PermanentDirectoryNotAvailable,
        files::NotChanged::NoSuchFile => storage::ErrorKind::PermanentFileNotAvailable,
        files::NotChanged::NotYours => storage::ErrorKind::PermissionDenied,
        files::NotChanged::Store(_) => storage::ErrorKind::LocalError,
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
        self.requester = Requester::User(*user.call());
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
        let kind = files::stat(&self.messages, path.as_ref(), self.requester, &self.node_id).await;
        Ok(Meta::of(kind.map_err(refused)?, self.opened))
    }

    async fn list<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        path: P,
    ) -> storage::Result<Vec<Fileinfo<PathBuf, Self::Metadata>>> {
        let entries =
            files::list(&self.messages, path.as_ref(), self.requester, &self.node_id).await;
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
        let bytes = files::contents(&self.messages, path.as_ref(), self.requester, &self.node_id)
            .await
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
        Err(storage::Error::new(storage::ErrorKind::PermissionDenied, "no file is put here"))
    }

    async fn del<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        _path: P,
    ) -> storage::Result<()> {
        Err(storage::Error::new(storage::ErrorKind::PermissionDenied, "no file is deleted here"))
    }

    async fn mkd<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        path: P,
    ) -> storage::Result<()> {
        files::make_directory(&self.messages, path.as_ref(), self.requester)
            .await
            .map_err(unchanged)
    }

    async fn rename<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        from: P,
        to: P,
    ) -> storage::Result<()> {
        files::move_file(&self.messages, from.as_ref(), to.as_ref(), self.requester)
            .await
            .map_err(unchanged)
    }

    async fn rmd<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        path: P,
    ) -> storage::Result<()> {
        files::remove_directory(&self.messages, path.as_ref(), self.requester)
            .await
            .map_err(unchanged)
    }

    async fn cwd<P: AsRef<Path> + Send + Debug>(
        &self,
        _user: &User,
        path: P,
    ) -> storage::Result<()> {
        match files::stat(&self.messages, path.as_ref(), self.requester, &self.node_id).await {
            Ok(files::Kind::Dir) => Ok(()),
            Err(error @ files::NotServed::Store(_)) => Err(refused(error)),
            Ok(files::Kind::File { .. }) | Err(_) => Err(refused(files::NotServed::NotADirectory)),
        }
    }
}

// ── Server ───────────────────────────────────────────────────────

pub const UNAVAILABLE: &str = "421 Service not available, closing control connection.";
const TOO_MANY_FAILED: &str = "421 Too many failed logins, closing control connection.";

pub async fn serve(
    stream: TcpStream,
    tls: Option<&TlsState>,
    passive_ports: PortRange,
    auth: auth::AuthService,
    node_id: station::Id,
    messages: message::Handle,
) -> Result<(), io::Error> {
    let transfers = TaskTracker::new();
    let (farewell, mut closing) = mpsc::channel(1);
    let client = duplicate(&stream)?;
    let password_login = Mutex::new(PasswordLogin::new(auth, "FTP"));
    let auth = Auth { password_login, farewell };
    let server = server(messages, node_id, auth, passive_ports, tls, transfers.clone())?;
    let served = tokio::select! {
        served = server.service(stream) => served.map_err(|e| io::Error::other(e.to_string())),
        Some(farewell) = closing.recv() => return hang_up(client, tls, farewell).await,
    };
    drop(client);
    transfers.close();
    transfers.wait().await;
    served
}

fn duplicate(stream: &TcpStream) -> io::Result<TcpStream> {
    let duplicate = stream.as_fd().try_clone_to_owned()?;
    TcpStream::from_std(duplicate.into())
}

async fn hang_up(mut client: TcpStream, tls: Option<&TlsState>, farewell: &str) -> io::Result<()> {
    match tls {
        Some(_) => client.shutdown().await,
        None => services::turn_away(client, farewell).await,
    }
}

fn server(
    messages: message::Handle,
    node_id: station::Id,
    auth: Auth,
    passive_ports: PortRange,
    tls: Option<&TlsState>,
    transfers: TaskTracker,
) -> Result<Server<Storage, User>, io::Error> {
    let server = ServerBuilder::with_user_detail_provider(
        Box::new(move || {
            Storage::new(messages.clone(), node_id, SystemTime::now(), transfers.token())
        }),
        Arc::new(UserProvider),
    )
    .authenticator(Arc::new(auth))
    .passive_ports(passive_ports.first().get()..=passive_ports.last().get())
    .binder(PassivePorts)
    .greeting("ubb BBS FTP server ready");
    let server = match tls {
        Some(tls) => server
            .ftps_manual::<PathBuf>(tls.acceptor().config().clone())
            .ftps_required(FtpsRequired::All, FtpsRequired::All),
        None => server,
    };
    server.build().map_err(|e| io::Error::other(e.to_string()))
}

#[derive(Debug)]
struct PassivePorts;

#[async_trait]
impl Binder for PassivePorts {
    async fn bind(&mut self, local: IpAddr, ports: RangeInclusive<u16>) -> io::Result<TcpSocket> {
        let first =
            ports.clone().choose(&mut rand::rng()).ok_or(io::ErrorKind::AddrNotAvailable)?;
        first_free(local, ports, first)
    }
}

fn first_free(local: IpAddr, ports: RangeInclusive<u16>, first: u16) -> io::Result<TcpSocket> {
    let mut taken = io::Error::from(io::ErrorKind::AddrNotAvailable);
    for port in (first..=*ports.end()).chain(*ports.start()..first) {
        match claimed(SocketAddr::new(local, port)) {
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => taken = e,
            settled => return settled,
        }
    }
    Err(taken)
}

fn claimed(address: SocketAddr) -> io::Result<TcpSocket> {
    let socket = match address {
        SocketAddr::V4(_) => TcpSocket::new_v4()?,
        SocketAddr::V6(_) => TcpSocket::new_v6()?,
    };
    socket.set_reuseaddr(true)?;
    end_if_unread(&socket, MOST_UNREAD)?;
    socket.bind(address)?;
    rustix::net::listen(&socket, BACKLOG)?;
    Ok(socket)
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;
    use std::num::NonZeroU16;

    use super::*;

    async fn seeded() -> Storage {
        seeded_for("N7LEM").await
    }

    async fn seeded_for(call: &str) -> Storage {
        storage_over(testkit::files::filed().client.messages, call)
    }

    fn storage_over(messages: message::Handle, call: &str) -> Storage {
        let opened = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let mut storage = Storage::new(
            messages,
            "N7LEM".parse::<station::Id>().unwrap(),
            opened,
            TaskTracker::new().token(),
        );
        StorageBackend::<User>::enter(
            &mut storage,
            &User { call: call.parse::<station::Callsign>().unwrap() },
        )
        .unwrap();
        storage
    }

    async fn fetched(storage: &Storage, path: &str) -> Result<String, storage::ErrorKind> {
        let octets = fetched_in_octets(storage, path).await?;
        Ok(String::from_utf8(octets).unwrap())
    }

    async fn fetched_in_octets(
        storage: &Storage,
        path: &str,
    ) -> Result<Vec<u8>, storage::ErrorKind> {
        use tokio::io::AsyncReadExt;
        let user = User { call: "N7LEM".parse::<station::Callsign>().unwrap() };
        let mut reader = StorageBackend::<User>::get(storage, &user, Path::new(path), 0)
            .await
            .map_err(|e| e.kind())?;
        let mut octets = Vec::new();
        reader.read_to_end(&mut octets).await.unwrap();
        Ok(octets)
    }

    const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    fn two_adjacent_free_ports() -> (u16, u16) {
        loop {
            let first = std::net::TcpListener::bind((LOCALHOST, 0)).unwrap();
            let low = first.local_addr().unwrap().port();
            let Some(high) = low.checked_add(1) else { continue };
            if std::net::TcpListener::bind((LOCALHOST, high)).is_ok() {
                return (low, high);
            }
        }
    }

    #[tokio::test]
    async fn a_passive_port_that_is_taken_is_passed_over_for_the_next_until_none_is_left() {
        let (low, high) = two_adjacent_free_ports();
        let claimed = || first_free(LOCALHOST, low..=high, high);
        let first = claimed().unwrap();
        let second = claimed().unwrap();
        assert_eq!(first.local_addr().unwrap().port(), high);
        assert_eq!(second.local_addr().unwrap().port(), low);
        assert_eq!(claimed().unwrap_err().kind(), io::ErrorKind::AddrInUse);
        drop(first);
        assert_eq!(claimed().unwrap().local_addr().unwrap().port(), high);
    }

    #[tokio::test]
    async fn a_range_of_no_passive_ports_has_none_free() {
        let refused = PassivePorts.bind(LOCALHOST, RangeInclusive::new(2, 1)).await;
        assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::AddrNotAvailable);
    }

    #[tokio::test]
    async fn a_transfer_has_the_fifteen_minute_limit_on_what_its_client_leaves_unread() {
        let listener = claimed((LOCALHOST, 0).into()).unwrap().listen(1).unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (transfer, _) = listener.accept().await.unwrap();
        assert_eq!(rustix::net::sockopt::tcp_user_timeout(&transfer).unwrap(), 900_000);
    }

    #[tokio::test]
    async fn a_login_that_userd_does_not_answer_within_five_seconds_is_421() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use urf::telemetry::testing::{keep_warnings, warnings_about};
        keep_warnings();
        let (users, mut logins) = userd::test_util::client_withholding(&["LogIn"]);
        let listener = tokio::net::TcpListener::bind((LOCALHOST, 0)).await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (near, _) = listener.accept().await.unwrap();
        client.write_all(b"USER G4KLX\r\nPASS hunter2\r\n").await.unwrap();
        let node_id = "N7LEM".parse::<station::Id>().unwrap();
        let ports = PortRange::new(NonZeroU16::MIN, NonZeroU16::MAX).unwrap();
        let served =
            serve(near, None, ports, users.auth, node_id, testkit::files::filed().client.messages);
        let reaches_userd = async {
            assert_eq!(logins.recv().await.as_deref(), Some("LogIn"));
            tokio::time::pause();
        };
        let start = tokio::time::Instant::now();
        let (served, ()) = tokio::join!(served, reaches_userd);
        served.unwrap();
        assert_eq!(start.elapsed().as_secs(), 5);
        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        let last = said.lines().last();
        assert_eq!(
            last,
            Some("421 Service not available, closing control connection."),
            "{said:?}"
        );
        assert_eq!(
            warnings_about("G4KLX"),
            ["G4KLX cannot be checked: userd did not answer within 5s"]
        );
    }

    async fn wrong_passwords(count: usize) -> (Vec<String>, std::time::Duration) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let users = userd::test_util::served().client;
        let operator = urf::station::testing::who("K1ABC");
        users.auth.set_password(&operator, "hunter2").await.unwrap();
        let messages = testkit::files::filed().client.messages;
        let listener = tokio::net::TcpListener::bind((LOCALHOST, 0)).await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (near, _) = listener.accept().await.unwrap();
        let node_id = "N7LEM".parse::<station::Id>().unwrap();
        let ports = PortRange::new(NonZeroU16::MIN, NonZeroU16::MAX).unwrap();
        let served = serve(near, None, ports, users.auth, node_id, messages);
        let start = tokio::time::Instant::now();
        let client = async move {
            let (heard, mut typed) = client.into_split();
            let mut replies = BufReader::new(heard).lines();
            replies.next_line().await.unwrap().expect("the greeting");
            let mut answers = Vec::new();
            for _ in 0..count {
                typed.write_all(b"USER K1ABC\r\n").await.unwrap();
                let asks = replies.next_line().await.unwrap().expect("an answer to USER");
                assert!(asks.starts_with("331 "), "{asks:?}");
                typed.write_all(b"PASS wrong\r\n").await.unwrap();
                answers.push(replies.next_line().await.unwrap().expect("an answer to PASS"));
            }
            let took = start.elapsed();
            drop(typed);
            assert_eq!(replies.next_line().await.unwrap(), None);
            (answers, took)
        };
        let (served, answered) = tokio::join!(served, client);
        served.unwrap();
        answered
    }

    #[tokio::test(start_paused = true)]
    async fn the_fourth_wrong_password_is_answered_after_five_seconds() {
        let (answers, took) = wrong_passwords(4).await;
        assert_eq!(answers, ["530 Authentication failed"; 4]);
        assert_eq!(took, std::time::Duration::from_secs(5));
    }

    #[tokio::test(start_paused = true)]
    async fn the_tenth_wrong_password_is_421_and_the_connection_closes() {
        let (answers, took) = wrong_passwords(10).await;
        assert_eq!(answers[..9], ["530 Authentication failed"; 9]);
        assert_eq!(answers[9], "421 Too many failed logins, closing control connection.");
        assert_eq!(took, std::time::Duration::from_secs(105));
    }

    #[tokio::test]
    async fn a_login_while_userd_does_not_answer_is_421_and_the_connection_closes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
        let away = userd_client::Client::at(&nowhere).auth;
        let messages = testkit::files::filed().client.messages;
        let listener = tokio::net::TcpListener::bind((LOCALHOST, 0)).await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (near, _) = listener.accept().await.unwrap();
        client.write_all(b"USER K1ABC\r\nPASS hunter2\r\n").await.unwrap();
        let node_id = "N7LEM".parse::<station::Id>().unwrap();
        let ports = PortRange::new(NonZeroU16::MIN, NonZeroU16::MAX).unwrap();
        let served = serve(near, None, ports, away, node_id, messages);
        tokio::time::timeout(std::time::Duration::from_secs(10), served)
            .await
            .expect("the server hangs up")
            .unwrap();
        let mut said = String::new();
        client.read_to_string(&mut said).await.unwrap();
        let replies: Vec<&str> = said.lines().collect();
        assert_eq!(replies.len(), 3, "{said:?}");
        assert_eq!(replies[0], "220 ubb BBS FTP server ready");
        assert!(replies[1].starts_with("331 "), "{said:?}");
        assert_eq!(replies[2], "421 Service not available, closing control connection.");
    }

    #[tokio::test]
    async fn someone_elses_personal_message_is_not_served_under_any_path() {
        let storage = seeded().await;
        let user = User { call: "N7LEM".parse::<station::Callsign>().unwrap() };
        for (path, refusal) in [
            ("/N7LEM/1_x.txt", storage::ErrorKind::PermanentFileNotAvailable),
            ("/W1AW/SENT/1_x.txt", storage::ErrorKind::PermanentFileNotAvailable),
            ("/K1ABC/1_x.txt", storage::ErrorKind::PermissionDenied),
        ] {
            assert_eq!(fetched(&storage, path).await, Err(refusal), "{path}");
            let meta = StorageBackend::<User>::metadata(&storage, &user, Path::new(path)).await;
            assert_eq!(meta.map(|_| ()).map_err(|e| e.kind()), Err(refusal), "{path}");
        }
    }

    #[tokio::test]
    async fn the_sent_directory_has_what_the_user_sent() {
        let user = User { call: "W1AW".parse::<station::Callsign>().unwrap() };
        let storage = seeded_for("W1AW").await;
        for (path, expected) in
            [("/", vec!["W1AW", "WX"]), ("/W1AW/SENT", vec!["1_x.txt", "2_x.txt"])]
        {
            let listed =
                StorageBackend::<User>::list(&storage, &user, Path::new(path)).await.unwrap();
            let names: Vec<PathBuf> = listed.into_iter().map(|entry| entry.path).collect();
            assert_eq!(names, expected.into_iter().map(PathBuf::from).collect::<Vec<_>>());
        }
        assert_eq!(
            fetched(&storage, "/W1AW/SENT/1_x.txt").await,
            Ok("From: <w1aw@n7lem>\r\n\
                To: <k1abc@n7lem>\r\n\
                Subject: x\r\n\
                Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
                Message-ID: <1@n7lem>\r\n\
                \r\n\
                their secret"
                .to_owned())
        );
    }

    #[tokio::test]
    async fn cwd_goes_to_the_root_and_to_a_directory_that_stat_finds() {
        let storage = seeded().await;
        let user = User { call: "N7LEM".parse::<station::Callsign>().unwrap() };
        for path in ["/", "/WX", "/wx", "/N7LEM", "/N7LEM/SENT"] {
            StorageBackend::<User>::cwd(&storage, &user, Path::new(path)).await.unwrap();
        }
        for path in ["/WX/1_x.txt", "/K1ABC/1_x.txt", "/K1ABC", "/DX", "/W1AW/SENT"] {
            let refused = StorageBackend::<User>::cwd(&storage, &user, Path::new(path)).await;
            assert_eq!(
                refused.unwrap_err().kind(),
                storage::ErrorKind::PermanentDirectoryNotAvailable,
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn a_user_makes_and_removes_directories_and_moves_messages_and_deletes_and_puts_none() {
        let storage = seeded_for("W1AW").await;
        let user = User { call: "W1AW".parse::<station::Callsign>().unwrap() };
        let made = async |path: &str| {
            StorageBackend::<User>::mkd(&storage, &user, Path::new(path))
                .await
                .map_err(|e| e.kind())
        };
        let removed = async |path: &str| {
            StorageBackend::<User>::rmd(&storage, &user, Path::new(path))
                .await
                .map_err(|e| e.kind())
        };
        let moved = async |src: &str, dst: &str| {
            StorageBackend::<User>::rename(&storage, &user, Path::new(src), Path::new(dst))
                .await
                .map_err(|e| e.kind())
        };
        assert_eq!(made("/W1AW/Saved").await, Ok(()));
        assert_eq!(made("/W1AW/2026").await, Err(storage::ErrorKind::FileNameNotAllowedError));
        assert_eq!(made("/W1AW/Saved").await, Err(storage::ErrorKind::FileNameNotAllowedError));
        assert_eq!(made("/N7LEM/Saved").await, Err(storage::ErrorKind::PermissionDenied));
        assert_eq!(moved("/W1AW/SENT/1_x.txt", "/W1AW/Saved/1_x.txt").await, Ok(()));
        assert_eq!(
            moved("/W1AW/SENT/1_x.txt", "/W1AW/Saved/1_x.txt").await,
            Err(storage::ErrorKind::PermanentFileNotAvailable)
        );
        assert_eq!(
            moved("/W1AW/SENT/2_x.txt", "/W1AW/Trash/2_x.txt").await,
            Err(storage::ErrorKind::PermanentDirectoryNotAvailable)
        );
        assert_eq!(
            removed("/W1AW/Saved").await,
            Err(storage::ErrorKind::PermanentDirectoryNotEmpty)
        );
        assert_eq!(moved("/W1AW/Saved/1_x.txt", "/W1AW/SENT/1_x.txt").await, Ok(()));
        assert_eq!(removed("/W1AW/Saved").await, Ok(()));
        let sent = Path::new("/W1AW/SENT/3_x.txt");
        let deleted = StorageBackend::<User>::del(&storage, &user, sent).await;
        assert_eq!(deleted.unwrap_err().kind(), storage::ErrorKind::PermissionDenied);
        let put = StorageBackend::<User>::put(&storage, &user, tokio::io::empty(), sent, 0).await;
        assert_eq!(put.unwrap_err().kind(), storage::ErrorKind::PermissionDenied);
    }

    #[tokio::test]
    async fn a_message_with_an_attachment_is_served_with_it() {
        let served = testkit::files::filed_with_an_attachment();
        let storage = storage_over(served.client.messages, "N7LEM");
        assert_eq!(
            fetched(&storage, "/WX/2_x.txt").await,
            Ok("From: <w1aw@n7lem>\r\n\
                To: <wx@n7lem>\r\n\
                Subject: x\r\n\
                Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
                Message-ID: <3@n7lem>\r\n\
                MIME-Version: 1.0\r\n\
                Content-Type: multipart/mixed; boundary=\"=_3_n7lem\"\r\n\
                Content-Transfer-Encoding: 7bit\r\n\
                \r\n\
                --=_3_n7lem\r\n\
                Content-Type: text/plain; charset=us-ascii\r\n\
                Content-Transfer-Encoding: 7bit\r\n\
                \r\n\
                rain\r\n\
                --=_3_n7lem\r\n\
                Content-Type: application/octet-stream\r\n\
                Content-Disposition: attachment; filename=\"map.bin\"\r\n\
                Content-Transfer-Encoding: base64\r\n\
                \r\n\
                AQI=\r\n\
                \r\n\
                --=_3_n7lem--\r\n"
                .to_owned())
        );
    }

    #[tokio::test]
    async fn the_size_of_a_file_is_the_length_of_what_is_fetched() {
        let served = testkit::files::filed_with_an_attachment();
        let storage = storage_over(served.client.messages, "N7LEM");
        let user = User { call: "N7LEM".parse::<station::Callsign>().unwrap() };
        for (path, size) in [("/WX/1_x.txt", 118), ("/WX/2_x.txt", 480)] {
            let meta = StorageBackend::<User>::metadata(&storage, &user, Path::new(path)).await;
            assert_eq!(meta.unwrap().len(), size, "{path}");
            assert_eq!(fetched(&storage, path).await.unwrap().len() as u64, size, "{path}");
        }
        let listed = StorageBackend::<User>::list(&storage, &user, Path::new("/WX")).await.unwrap();
        let sizes: Vec<u64> = listed.iter().map(|file| file.metadata.len()).collect();
        assert_eq!(sizes, [118, 480]);
    }

    #[tokio::test]
    async fn the_size_of_a_file_counts_its_body_as_it_is_sent() {
        let served = testkit::files::filed();
        let new = urf_mail::message::testing::new_message(
            urf_mail::message::Type::Bulletin,
            "W1AW",
            "WX",
            "x",
            jiff::Timestamp::UNIX_EPOCH,
        );
        served.stores.messages.create_message(new, b"caf\xe9").unwrap();
        let storage = storage_over(served.client.messages, "N7LEM");
        let user = User { call: "N7LEM".parse::<station::Callsign>().unwrap() };
        let path = Path::new("/WX/2_x.txt");
        let meta = StorageBackend::<User>::metadata(&storage, &user, path).await.unwrap();
        let sent = fetched_in_octets(&storage, "/WX/2_x.txt").await.unwrap();
        let expected = b"From: <w1aw@n7lem>\r\n\
            To: <wx@n7lem>\r\n\
            Subject: x\r\n\
            Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
            Message-ID: <3@n7lem>\r\n\
            MIME-Version: 1.0\r\n\
            Content-Type: text/plain; charset=iso-8859-1\r\n\
            Content-Transfer-Encoding: 8bit\r\n\
            \r\n\
            caf\xe9";
        assert_eq!(sent.escape_ascii().to_string(), expected.escape_ascii().to_string());
        assert_eq!(meta.len(), sent.len() as u64);
    }

    #[tokio::test]
    async fn a_bulletin_is_served_from_its_category_only() {
        let storage = seeded().await;
        assert_eq!(
            fetched(&storage, "/WX/1_x.txt").await,
            Ok("From: <w1aw@n7lem>\r\n\
                To: <wx@n7lem>\r\n\
                Subject: x\r\n\
                Date: Thu, 1 Jan 1970 00:00:00 +0000\r\n\
                Message-ID: <2@n7lem>\r\n\
                \r\n\
                weather"
                .to_owned())
        );
        assert_eq!(
            fetched(&storage, "/DX/1_x.txt").await,
            Err(storage::ErrorKind::PermanentFileNotAvailable)
        );
    }
}
