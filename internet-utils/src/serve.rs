// SPDX-License-Identifier: ISC

//! The accept loop every TCP server runs.

use std::fmt::Display;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_rustls::server::TlsStream;
use tokio_util::codec::{AnyDelimiterCodec, AnyDelimiterCodecError, Framed};
use tokio_util::either::Either;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::tls;

/// Maximum concurrent connections per TCP accept loop.
///
/// A generous limit that prevents runaway resource exhaustion without
/// meaningfully constraining normal operation on modern hardware.
const MAX_CONNECTIONS: usize = 1024;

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
    pub closing: CancellationToken,
    pub tls: Option<tls::TlsState>,
}

pub struct Bound {
    listener: TcpListener,
    pub local: SocketAddr,
    name: String,
    cancel: CancellationToken,
    closing: CancellationToken,
    tls: Option<tls::TlsState>,
}

pub async fn bind(binding: Binding, scheme: &str) -> std::io::Result<Bound> {
    let Binding { addr, cancel, closing, tls } = binding;
    let listener = TcpListener::bind(addr).await?;
    let local = listener.local_addr()?;
    let scheme = match tls {
        Some(_) => format!("{scheme} over TLS"),
        None => scheme.to_owned(),
    };
    log::info!("{scheme} server listening on {local}");
    let name = format!("{scheme} on {local}");
    Ok(Bound { listener, local, name, cancel, closing, tls })
}

pub struct Serving {
    pub local: SocketAddr,
    pub task: JoinHandle<()>,
}

impl Bound {
    pub fn into_listener(self) -> (TcpListener, CancellationToken, Option<tls::TlsState>) {
        (self.listener, self.cancel, self.tls)
    }

    pub fn connections<F, Fut, E>(self, handler: F) -> Serving
    where
        F: Fn(Connection, SocketAddr) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Display,
    {
        let local = self.local;
        Serving { local, task: connections(self, handler) }
    }
}

/// Run an accept loop, spawning a task per connection with semaphore-based
/// concurrency limiting.
///
/// The caller binds the `TcpListener` (so custom bind logic like IPv6
/// fallback is still possible) and passes a `handler` closure that receives
/// the accepted stream, secured first when `tls` is given, and the remote
/// address.  A slot is held for the lifetime of the handler future.
///
/// `name` is used for log messages (e.g. "SMTP", "telnet on 127.0.0.1:8010").
///
/// The returned [`JoinHandle`] completes when the `cancel` token is
/// triggered, allowing the caller to await graceful shutdown.
fn connections<F, Fut, E>(bound: Bound, handler: F) -> JoinHandle<()>
where
    F: Fn(Connection, SocketAddr) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<(), E>> + Send + 'static,
    E: Display,
{
    let Bound { listener, name, cancel, closing, tls, .. } = bound;
    let handler = Arc::new(handler);
    let name: Arc<str> = Arc::from(name);

    tokio::spawn(async move {
        accept(listener, &name, &cancel, |stream, addr| {
            let tls = tls.clone();
            let handler = Arc::clone(&handler);
            let name = Arc::clone(&name);
            let closing = closing.clone();
            let serving = async move {
                let connection = match tls {
                    Some(tls) => {
                        let acceptor = tls.acceptor();
                        match tls::accept_within(acceptor, stream, tls::HANDSHAKE_TIMEOUT).await {
                            Ok(secured) => Either::Right(secured),
                            Err(e) => {
                                log::debug!("{name}: {addr}: {e}");
                                return;
                            }
                        }
                    }
                    None => Either::Left(stream),
                };
                log::info!("{name}: connection from {addr}");
                if let Err(e) = handler(connection, addr).await {
                    log::debug!("{name} {addr}: {e}");
                }
                log::info!("{name}: {addr} disconnected");
            };
            async move {
                closing.run_until_cancelled(serving).await;
            }
        })
        .await;
    })
}

pub async fn accept<F, Fut>(
    listener: TcpListener,
    name: &str,
    cancel: &CancellationToken,
    serve: F,
) -> TaskTracker
where
    F: Fn(TcpStream, SocketAddr) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let semaphore = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let running = TaskTracker::new();
    loop {
        tokio::select! {
            result = listener.accept() => {
                let (stream, addr) = match result {
                    Ok(conn) => conn,
                    Err(e) => {
                        log::warn!("{name}: accept error: {e}");
                        if let Some(pause) = pause_after(&e) {
                            cancel.run_until_cancelled(tokio::time::sleep(pause)).await;
                        }
                        continue;
                    }
                };

                let Ok(permit) = semaphore.clone().try_acquire_owned() else {
                    log::warn!("{name}: max sessions reached, rejecting {addr}");
                    continue;
                };

                let serving = serve(stream, addr);
                running.spawn(async move {
                    let _permit = permit;
                    serving.await;
                });
            }
            () = cancel.cancelled() => {
                log::info!("{name}: shutting down accept loop");
                break;
            }
        }
    }
    running
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Line(#[from] AnyDelimiterCodecError),
}

pub const MAX_LINE_LEN: usize = 1 << 20;

pub struct Lines<S>(Framed<S, AnyDelimiterCodec>);

impl<S: AsyncRead + AsyncWrite + Unpin> Lines<S> {
    pub fn new(stream: S) -> Self {
        let codec =
            AnyDelimiterCodec::new_with_max_length(b"\n".to_vec(), b"\r\n".to_vec(), MAX_LINE_LEN);
        Self(Framed::new(stream, codec))
    }

    pub async fn next(&mut self) -> Option<Result<Bytes, Error>> {
        if let Err(e) = self.flush().await {
            return Some(Err(e.into()));
        }
        let line = self.0.next().await?;
        Some(line.map(without_return).map_err(Error::from))
    }

    pub async fn flush(&mut self) -> Result<(), std::io::Error> {
        self.0.get_mut().flush().await
    }

    pub async fn line(&mut self, text: &str) -> Result<(), std::io::Error> {
        self.0.get_mut().write_all(format!("{text}\r\n").as_bytes()).await
    }

    pub async fn dot(&mut self) -> Result<(), std::io::Error> {
        self.0.get_mut().write_all(b".\r\n").await
    }

    pub fn stream(&mut self) -> &mut S {
        self.0.get_mut()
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

    use super::*;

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

    #[tokio::test]
    async fn lines_are_read_without_their_ending_and_written_with_it() {
        let (near, mut far) = tokio::io::duplex(64);
        let mut lines = Lines::new(near);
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
    async fn a_bound_binding_reports_the_port_it_holds_and_answers_there() {
        let cancel = CancellationToken::new();
        let binding = Binding {
            addr: "127.0.0.1:0".parse().unwrap(),
            cancel: cancel.clone(),
            closing: CancellationToken::new(),
            tls: None,
        };
        let bound = bind(binding, "Echo").await.unwrap();
        let local = bound.local;
        assert_ne!(local.port(), 0);
        let served = bound.connections(|mut connection, _remote| async move {
            connection.write_all(b"hello\r\n").await
        });
        let mut caller = TcpStream::connect(local).await.unwrap();
        let mut heard = Vec::new();
        caller.read_to_end(&mut heard).await.unwrap();
        assert_eq!(heard, b"hello\r\n");
        cancel.cancel();
        served.task.await.unwrap();
    }

    #[tokio::test]
    async fn a_connection_outlives_its_listener_until_the_connections_are_closed() {
        let (cancel, closing) = (CancellationToken::new(), CancellationToken::new());
        let binding = Binding {
            addr: "127.0.0.1:0".parse().unwrap(),
            cancel: cancel.clone(),
            closing: closing.clone(),
            tls: None,
        };
        let bound = bind(binding, "Echo").await.unwrap();
        let served = bound.connections(|mut connection, _remote| async move {
            let mut heard = [0u8; 4];
            while connection.read_exact(&mut heard).await.is_ok() {
                connection.write_all(&heard).await?;
            }
            Ok::<(), std::io::Error>(())
        });
        let mut caller = TcpStream::connect(served.local).await.unwrap();
        let mut heard = [0u8; 4];
        caller.write_all(b"one\n").await.unwrap();
        caller.read_exact(&mut heard).await.unwrap();
        cancel.cancel();
        served.task.await.unwrap();
        caller.write_all(b"two\n").await.unwrap();
        caller.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"two\n");
        closing.cancel();
        let ended = tokio::time::timeout(Duration::from_secs(20), caller.read(&mut heard));
        assert_eq!(ended.await.expect("the connection is closed").unwrap(), 0);
    }

    #[tokio::test]
    async fn a_line_longer_than_the_limit_is_refused() {
        let (near, mut far) = tokio::io::duplex(2 << 20);
        let mut lines = Lines::new(near);
        far.write_all(&vec![b'a'; (1 << 20) + 2]).await.unwrap();
        far.write_all(b"\r\n").await.unwrap();
        assert!(matches!(lines.next().await, Some(Err(Error::Line(_)))));
    }

    #[tokio::test]
    async fn a_line_is_its_octets_whatever_their_encoding_and_may_be_a_mebibyte_long() {
        let (near, mut far) = tokio::io::duplex(2 << 20);
        let mut lines = Lines::new(near);
        far.write_all(b"caf\xe9\r\n").await.unwrap();
        let line = lines.next().await.unwrap().unwrap();
        assert_eq!(AsRef::<[u8]>::as_ref(&line), b"caf\xe9");
        far.write_all(&vec![b'a'; (1 << 20) - 1]).await.unwrap();
        far.write_all(b"\r\n").await.unwrap();
        assert_eq!(lines.next().await.unwrap().unwrap().len(), (1 << 20) - 1);
    }

    #[tokio::test(start_paused = true)]
    async fn what_was_written_is_flushed_before_the_next_line_is_awaited() {
        let (near, mut far) = tokio::io::duplex(64);
        let mut lines = Lines::new(tokio::io::BufWriter::new(near));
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
