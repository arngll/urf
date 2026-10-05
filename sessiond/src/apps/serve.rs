// SPDX-License-Identifier: MIT

//! The accept loop every TCP server runs.

use std::fmt::Display;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use futures_util::StreamExt;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_rustls::server::TlsStream;
use tokio_util::codec::{Framed, LinesCodec};
use tokio_util::either::Either;
use tokio_util::sync::CancellationToken;

use crate::apps::tls;

/// Maximum concurrent connections per TCP accept loop.
///
/// A generous limit that prevents runaway resource exhaustion without
/// meaningfully constraining normal operation on modern hardware.
const MAX_CONNECTIONS: usize = 1024;

pub(crate) type Connection = Either<TcpStream, TlsStream<TcpStream>>;

pub struct Binding {
    pub addr: SocketAddr,
    pub cancel: CancellationToken,
    pub tls: Option<tls::TlsState>,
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
pub(crate) fn connections<F, Fut, E>(
    listener: TcpListener,
    name: impl Display + Send + Sync + 'static,
    cancel: CancellationToken,
    tls: Option<tls::TlsState>,
    handler: F,
) -> JoinHandle<()>
where
    F: Fn(Connection, SocketAddr) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<(), E>> + Send + 'static,
    E: Display,
{
    let semaphore = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let handler = Arc::new(handler);
    let name: Arc<dyn Display + Send + Sync> = Arc::new(name);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                result = listener.accept() => {
                    let (stream, addr) = match result {
                        Ok(conn) => conn,
                        Err(e) => {
                            log::warn!("{name}: accept error: {e}");
                            continue;
                        }
                    };

                    let Ok(permit) = semaphore.clone().try_acquire_owned() else {
                        log::warn!("{name}: max sessions reached, rejecting {addr}");
                        continue;
                    };

                    let tls = tls.clone();
                    let handler = Arc::clone(&handler);
                    let name = Arc::clone(&name);
                    tokio::spawn(async move {
                        let _permit = permit;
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
                    });
                }
                () = cancel.cancelled() => {
                    log::info!("{name}: shutting down accept loop");
                    break;
                }
            }
        }
    })
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Line(#[from] tokio_util::codec::LinesCodecError),
}

pub(crate) struct Lines<S>(Framed<S, LinesCodec>);

impl<S: AsyncRead + AsyncWrite + Unpin> Lines<S> {
    pub(crate) fn new(stream: S) -> Self {
        Self(Framed::new(stream, LinesCodec::new_with_max_length(4096)))
    }

    pub(crate) async fn next(&mut self) -> Option<Result<String, Error>> {
        self.0.next().await.map(|line| line.map_err(Error::from))
    }

    pub(crate) async fn line(&mut self, text: &str) -> Result<(), std::io::Error> {
        self.0.get_mut().write_all(format!("{text}\r\n").as_bytes()).await
    }

    pub(crate) async fn dot(&mut self) -> Result<(), std::io::Error> {
        self.0.get_mut().write_all(b".\r\n").await
    }

    pub(crate) fn stream(&mut self) -> &mut S {
        self.0.get_mut()
    }
}

/// A command line as the mail protocols spell it: the verb, upper-cased,
/// and whatever followed it.
pub(crate) fn command_and_args(line: &str) -> (String, &str) {
    let line = line.trim();
    let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
    (verb.to_ascii_uppercase(), rest.trim())
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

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
    async fn a_line_longer_than_the_limit_is_refused() {
        let (near, mut far) = tokio::io::duplex(8192);
        let mut lines = Lines::new(near);
        far.write_all(&[b'a'; 4100]).await.unwrap();
        far.write_all(b"\r\n").await.unwrap();
        assert!(matches!(lines.next().await, Some(Err(Error::Line(_)))));
    }
}
