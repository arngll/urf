// SPDX-License-Identifier: ISC

//! The accept loop every TCP server runs.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio_rustls::server::TlsStream;
use tokio_util::codec::{AnyDelimiterCodec, AnyDelimiterCodecError, Framed};
use tokio_util::either::Either;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::tls;
use urf::silence::{Silent, unless_silent};
use urf::tcp::Limits;

/// Maximum concurrent connections in one [`Places`].
///
/// A generous limit that prevents runaway resource exhaustion without
/// meaningfully constraining normal operation on modern hardware.
const MAX_CONNECTIONS: usize = 1024;

pub const MAX_FROM_ONE_ADDRESS: usize = 32;

const DESCRIPTORS_KEPT_BACK: usize = 256;

pub fn most_connections(name: &str, descriptors_each: usize) -> usize {
    let limit = raised_descriptor_limit();
    let most = room_for_connections(limit, descriptors_each);
    if most < MAX_CONNECTIONS {
        log::warn!(
            "{name}: the limit of {limit} open files leaves room for {most} connections at once, \
             not {MAX_CONNECTIONS}"
        );
    }
    most
}

fn raised_descriptor_limit() -> usize {
    let limit = getrlimit(Resource::Nofile);
    let raised = Rlimit { current: limit.maximum, ..limit };
    let limit = match setrlimit(Resource::Nofile, raised) {
        Ok(()) => raised,
        Err(e) => {
            log::warn!("cannot raise the limit on open files: {e}");
            limit
        }
    };
    limit.current.and_then(|most| usize::try_from(most).ok()).unwrap_or(usize::MAX)
}

fn room_for_connections(limit: usize, descriptors_each: usize) -> usize {
    let free = limit.saturating_sub(DESCRIPTORS_KEPT_BACK);
    free.checked_div(descriptors_each).unwrap_or(MAX_CONNECTIONS).min(MAX_CONNECTIONS)
}

const PAUSE_WITHOUT_RESOURCES: Duration = Duration::from_secs(1);

fn pause_after(error: &std::io::Error) -> Option<Duration> {
    use rustix::io::Errno;
    let errno = Errno::from_io_error(error)?;
    matches!(errno, Errno::MFILE | Errno::NFILE | Errno::NOBUFS | Errno::NOMEM)
        .then_some(PAUSE_WITHOUT_RESOURCES)
}

pub type Connection = Either<TcpStream, TlsStream<TcpStream>>;

pub struct Binding {
    pub addr: SocketAddr,
    pub cancel: CancellationToken,
    pub tls: Option<tls::TlsState>,
}

pub struct Bound {
    listener: TcpListener,
    pub local: SocketAddr,
    cancel: CancellationToken,
}

pub async fn bind(binding: Binding, scheme: &str) -> std::io::Result<Bound> {
    let Binding { addr, cancel, tls } = binding;
    let listener = TcpListener::bind(addr).await?;
    let local = listener.local_addr()?;
    let scheme = match tls {
        Some(_) => format!("{scheme} over TLS"),
        None => scheme.to_owned(),
    };
    log::info!("{scheme} server listening on {local}");
    Ok(Bound { listener, local, cancel })
}

pub struct Serving {
    pub local: SocketAddr,
    pub task: JoinHandle<()>,
}

impl Bound {
    pub fn into_listener(self) -> (TcpListener, CancellationToken) {
        (self.listener, self.cancel)
    }
}

pub async fn run_handlers<F, Fut>(
    most: usize,
    listener: TcpListener,
    name: &str,
    cancel: &CancellationToken,
    serve: F,
) -> TaskTracker
where
    F: Fn(TcpStream, SocketAddr) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let mut places = Places::new(most);
    let running = TaskTracker::new();
    accept(listener, name, cancel, |stream, addr| {
        let place = match places.admit(addr.ip()) {
            Ok(place) => place,
            Err(Full::InAll) => {
                log::warn!("{name}: max sessions reached, rejecting {addr}");
                return;
            }
            Err(Full::FromOneAddress) => {
                log::warn!("{name}: max sessions from one address reached, rejecting {addr}");
                return;
            }
        };

        let serving = serve(stream, addr);
        running.spawn(async move {
            let _place = place;
            serving.await;
        });
    })
    .await;
    running
}

pub struct Places {
    in_all: Arc<Semaphore>,
    from_each: HashMap<IpAddr, Arc<Semaphore>>,
}

#[derive(Debug)]
pub struct Place {
    _in_all: OwnedSemaphorePermit,
    _from_one_address: Option<OwnedSemaphorePermit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
    InAll,
    FromOneAddress,
}

impl Places {
    pub fn new(most: usize) -> Self {
        Self { in_all: Arc::new(Semaphore::new(most)), from_each: HashMap::new() }
    }

    pub fn admit(&mut self, remote: IpAddr) -> Result<Place, Full> {
        let in_all = self.in_all.clone().try_acquire_owned().map_err(|_| Full::InAll)?;

        self.from_each.retain(|_, places| places.available_permits() < MAX_FROM_ONE_ADDRESS);
        let from_one_address = counted_as(remote)
            .map(|address| {
                self.from_each
                    .entry(address)
                    .or_insert_with(|| Arc::new(Semaphore::new(MAX_FROM_ONE_ADDRESS)))
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| Full::FromOneAddress)
            })
            .transpose()?;
        Ok(Place { _in_all: in_all, _from_one_address: from_one_address })
    }
}

fn counted_as(remote: IpAddr) -> Option<IpAddr> {
    match remote.to_canonical() {
        address if address.is_loopback() => None,
        IpAddr::V4(address) => Some(address.into()),
        IpAddr::V6(address) => {
            let [a, b, c, d, ..] = address.segments();
            Some(Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0).into())
        }
    }
}

pub async fn accept(
    listener: TcpListener,
    name: &str,
    cancel: &CancellationToken,
    mut take: impl FnMut(TcpStream, SocketAddr),
) {
    loop {
        tokio::select! {
            result = listener.accept() => match result {
                Ok((stream, addr)) => take(stream, addr),
                Err(e) => {
                    log::warn!("{name}: accept error: {e}");
                    if let Some(pause) = pause_after(&e) {
                        cancel.run_until_cancelled(tokio::time::sleep(pause)).await;
                    }
                }
            },
            () = cancel.cancelled() => {
                log::info!("{name}: shutting down accept loop");
                break;
            }
        }
    }
}

pub const MOST_UNREAD: Duration = Duration::from_secs(15 * 60);

pub const CLIENT_LIMITS: Limits = Limits {
    probe_after: Duration::from_secs(300),
    probe_every: Duration::from_secs(75),
    most_unread: MOST_UNREAD,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Silent(#[from] Silent),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Line(#[from] AnyDelimiterCodecError),
}

pub const MAX_LINE_LEN: usize = 1 << 20;

pub struct Lines<S> {
    framed: Framed<S, AnyDelimiterCodec>,
    silence: Duration,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Lines<S> {
    pub fn new(stream: S, silence: Duration) -> Self {
        let codec =
            AnyDelimiterCodec::new_with_max_length(b"\n".to_vec(), b"\r\n".to_vec(), MAX_LINE_LEN);
        Self { framed: Framed::new(stream, codec), silence }
    }

    pub async fn next(&mut self) -> Option<Result<Bytes, Error>> {
        match unless_silent("the client", self.silence, self.flushed_and_heard()).await {
            Ok(line) => line,
            Err(silent) => Some(Err(silent.into())),
        }
    }

    async fn flushed_and_heard(&mut self) -> Option<Result<Bytes, Error>> {
        if let Err(e) = self.flush().await {
            return Some(Err(e.into()));
        }
        let line = self.framed.next().await?;
        Some(line.map(without_return).map_err(Error::from))
    }

    pub async fn flush(&mut self) -> Result<(), std::io::Error> {
        self.framed.get_mut().flush().await
    }

    pub async fn line(&mut self, text: &str) -> Result<(), std::io::Error> {
        self.framed.get_mut().write_all(format!("{text}\r\n").as_bytes()).await
    }

    pub async fn dot(&mut self) -> Result<(), std::io::Error> {
        self.framed.get_mut().write_all(b".\r\n").await
    }

    pub fn stream(&mut self) -> &mut S {
        self.framed.get_mut()
    }
}

fn without_return(mut line: Bytes) -> Bytes {
    if line.ends_with(b"\r") {
        line.truncate(line.len() - 1);
    }
    line
}

/// A command line as the mail protocols spell it: the verb, upper-cased,
/// and whatever followed it.
pub fn command_and_args(line: &str) -> (String, &str) {
    let line = line.trim();
    let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
    (verb.to_ascii_uppercase(), rest.trim())
}

#[cfg(test)]
mod tests {
    use rustix::io::Errno;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::mpsc;

    use super::*;

    const A_MINUTE: Duration = Duration::from_secs(60);

    fn pause_after_errno(errno: Errno) -> Option<Duration> {
        pause_after(&std::io::Error::from_raw_os_error(errno.raw_os_error()))
    }

    #[test]
    fn accepting_waits_a_second_after_the_system_had_no_descriptor_or_memory_for_a_connection() {
        let a_second = Some(Duration::from_secs(1));
        assert_eq!(pause_after_errno(Errno::MFILE), a_second);
        assert_eq!(pause_after_errno(Errno::NFILE), a_second);
        assert_eq!(pause_after_errno(Errno::NOBUFS), a_second);
        assert_eq!(pause_after_errno(Errno::NOMEM), a_second);
    }

    #[test]
    fn accepting_goes_on_at_once_after_an_error_that_was_one_connections_own() {
        assert_eq!(pause_after_errno(Errno::CONNABORTED), None);
        assert_eq!(pause_after(&std::io::Error::other("not from the system")), None);
    }

    fn counted(remote: &str) -> Option<String> {
        counted_as(remote.parse().unwrap()).map(|address| address.to_string())
    }

    #[test]
    fn the_ipv6_addresses_of_one_slash_64_are_counted_as_one() {
        assert_eq!(counted("2001:db8:1:2:aaaa::1").as_deref(), Some("2001:db8:1:2::"));
        assert_eq!(counted("2001:db8:1:2:bbbb::9").as_deref(), Some("2001:db8:1:2::"));
        assert_eq!(counted("2001:db8:1:3::1").as_deref(), Some("2001:db8:1:3::"));
    }

    #[test]
    fn an_ipv4_address_is_counted_as_itself_also_when_it_is_mapped_into_ipv6() {
        assert_eq!(counted("192.0.2.7").as_deref(), Some("192.0.2.7"));
        assert_eq!(counted("::ffff:192.0.2.7").as_deref(), Some("192.0.2.7"));
    }

    #[test]
    fn the_limit_on_open_files_bounds_the_connections_and_leaves_256_for_the_rest() {
        assert_eq!(room_for_connections(1024, 2), 384);
        assert_eq!(room_for_connections(1024, 5), 153);
        assert_eq!(room_for_connections(260, 5), 0);
        assert_eq!(room_for_connections(100, 2), 0);
    }

    #[test]
    fn there_are_at_most_1024_connections_however_many_files_may_be_open() {
        assert_eq!(room_for_connections(5375, 5), 1023);
        assert_eq!(room_for_connections(5376, 5), 1024);
        assert_eq!(room_for_connections(usize::MAX, 1), 1024);
    }

    #[test]
    fn a_loopback_address_is_not_counted() {
        assert_eq!(counted("127.0.0.1"), None);
        assert_eq!(counted("127.0.0.2"), None);
        assert_eq!(counted("::1"), None);
        assert_eq!(counted("::ffff:127.0.0.1"), None);
    }

    #[test]
    fn an_ipv4_address_has_32_places_and_another_has_its_own() {
        let mut places = Places::new(1024);
        let mut held: Vec<Place> =
            (0..32).map(|_| places.admit([192, 0, 2, 7].into()).unwrap()).collect();
        assert_eq!(places.admit([192, 0, 2, 7].into()).unwrap_err(), Full::FromOneAddress);
        let _elsewhere = places.admit([192, 0, 2, 8].into()).unwrap();
        held.pop();
        let _again = places.admit([192, 0, 2, 7].into()).unwrap();
        assert_eq!(places.admit([192, 0, 2, 7].into()).unwrap_err(), Full::FromOneAddress);
    }

    #[test]
    fn a_loopback_client_takes_a_place_of_the_total_and_no_other_bound_holds_it() {
        let mut places = Places::new(40);
        let _held: Vec<Place> =
            (0..40).map(|_| places.admit([127, 0, 0, 1].into()).unwrap()).collect();
        assert_eq!(places.admit([127, 0, 0, 1].into()).unwrap_err(), Full::InAll);
        assert_eq!(places.admit([192, 0, 2, 7].into()).unwrap_err(), Full::InAll);
    }

    #[test]
    fn a_slash_64_has_32_places_and_another_has_its_own() {
        let from = |network, host| IpAddr::from([0x2001, 0xdb8, 1, network, 0, 0, 0, host]);
        let mut places = Places::new(1024);
        let mut held: Vec<Place> =
            (1..=32).map(|host| places.admit(from(2, host)).unwrap()).collect();
        assert_eq!(places.admit(from(2, 33)).unwrap_err(), Full::FromOneAddress);
        let _elsewhere = places.admit(from(3, 1)).unwrap();
        held.pop();
        assert!(places.admit(from(2, 33)).is_ok());
    }

    #[test]
    fn when_every_place_is_taken_no_address_has_one_until_one_is_free() {
        let mut places = Places::new(1);
        let held = places.admit([192, 0, 2, 7].into()).unwrap();
        assert_eq!(places.admit([192, 0, 2, 8].into()).unwrap_err(), Full::InAll);
        drop(held);
        assert!(places.admit([192, 0, 2, 8].into()).is_ok());
    }

    async fn greet(mut stream: TcpStream, ended: mpsc::UnboundedSender<()>) {
        stream.write_all(b"hello").await.unwrap();
        stream.read_to_end(&mut Vec::new()).await.unwrap();
        ended.send(()).unwrap();
    }

    async fn greeting(most: usize) -> (SocketAddr, mpsc::UnboundedReceiver<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local = listener.local_addr().unwrap();
        let (ended, endings) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let cancel = CancellationToken::new();
            run_handlers(most, listener, "greeting", &cancel, |stream, _| {
                greet(stream, ended.clone())
            })
            .await;
        });
        (local, endings)
    }

    async fn connected(to: SocketAddr) -> (TcpStream, String) {
        let mut stream = TcpStream::connect(to).await.unwrap();
        let mut heard = [0u8; 5];
        let count = stream.read(&mut heard).await.unwrap();
        (stream, String::from_utf8(heard[..count].to_vec()).unwrap())
    }

    #[tokio::test]
    async fn the_33rd_connection_from_this_machine_is_served_too() {
        let (local, _endings) = greeting(1024).await;
        let mut served = Vec::new();
        for _ in 0..33 {
            let (stream, heard) = connected(local).await;
            assert_eq!(heard, "hello");
            served.push(stream);
        }
    }

    #[tokio::test]
    async fn a_connection_beyond_the_places_is_closed_and_one_is_served_when_another_ends() {
        let (local, mut endings) = greeting(1).await;
        let (served, heard) = connected(local).await;
        assert_eq!(heard, "hello");
        assert_eq!(connected(local).await.1, "");
        drop(served);
        endings.recv().await.unwrap();
        let (_again, heard) = connected(local).await;
        assert_eq!(heard, "hello");
        assert_eq!(connected(local).await.1, "");
    }

    #[tokio::test]
    async fn lines_are_read_without_their_ending_and_written_with_it() {
        let (near, mut far) = tokio::io::duplex(64);
        let mut lines = Lines::new(near, A_MINUTE);
        far.write_all(b"HELO x\r\nQUIT\r\n").await.unwrap();
        assert_eq!(lines.next().await.unwrap().unwrap(), "HELO x");
        lines.line("250 ok").await.unwrap();
        lines.dot().await.unwrap();
        let mut heard = [0u8; 11];
        far.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"250 ok\r\n.\r\n");
        assert_eq!(lines.next().await.unwrap().unwrap(), "QUIT");
        drop(far);
        assert!(lines.next().await.is_none());
    }

    #[tokio::test]
    async fn a_line_longer_than_the_limit_is_refused() {
        let (near, mut far) = tokio::io::duplex(2 << 20);
        let mut lines = Lines::new(near, A_MINUTE);
        far.write_all(&vec![b'a'; (1 << 20) + 2]).await.unwrap();
        far.write_all(b"\r\n").await.unwrap();
        assert!(matches!(lines.next().await, Some(Err(Error::Line(_)))));
    }

    #[tokio::test]
    async fn a_line_is_its_octets_whatever_their_encoding_and_may_be_a_mebibyte_long() {
        let (near, mut far) = tokio::io::duplex(2 << 20);
        let mut lines = Lines::new(near, A_MINUTE);
        far.write_all(b"caf\xe9\r\n").await.unwrap();
        let line = lines.next().await.unwrap().unwrap();
        assert_eq!(AsRef::<[u8]>::as_ref(&line), b"caf\xe9");
        far.write_all(&vec![b'a'; (1 << 20) - 1]).await.unwrap();
        far.write_all(b"\r\n").await.unwrap();
        assert_eq!(lines.next().await.unwrap().unwrap().len(), (1 << 20) - 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_sends_no_line_within_the_limit_is_silent() {
        let (near, mut far) = tokio::io::duplex(64);
        let mut lines = Lines::new(near, A_MINUTE);
        let start = tokio::time::Instant::now();
        let client = async {
            tokio::time::sleep(Duration::from_secs(59)).await;
            far.write_all(b"NOOP\r\n").await.unwrap();
        };
        let (line, ()) = tokio::join!(lines.next(), client);
        assert_eq!(line.unwrap().unwrap(), "NOOP");
        let silent = lines.next().await.unwrap().unwrap_err();
        assert_eq!(silent.to_string(), "the client has sent nothing for 1m");
        assert_eq!(start.elapsed(), Duration::from_secs(119));
    }

    #[tokio::test(start_paused = true)]
    async fn what_was_written_is_flushed_before_the_next_line_is_awaited() {
        let (near, mut far) = tokio::io::duplex(64);
        let mut lines = Lines::new(tokio::io::BufWriter::new(near), A_MINUTE);
        lines.line("220 ready").await.unwrap();
        let client = async {
            let mut heard = [0u8; 11];
            far.read_exact(&mut heard).await.unwrap();
            far.write_all(b"QUIT\r\n").await.unwrap();
            heard
        };
        let (line, heard) = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            tokio::join!(lines.next(), client)
        })
        .await
        .expect("the greeting reaches the client");
        assert_eq!(&heard, b"220 ready\r\n");
        assert_eq!(line.unwrap().unwrap(), "QUIT");
    }
}
