// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Shared utilities for the usrv-apps crate.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::Duration;
use tokio_rustls::server::TlsStream;
use tokio_util::sync::CancellationToken;

use crate::apps::tls;

/// Maximum concurrent connections per TCP accept loop.
///
/// A generous limit that prevents runaway resource exhaustion without
/// meaningfully constraining normal operation on modern hardware.
const MAX_CONNECTIONS: usize = 1024;

/// Run a TCP accept loop, spawning a task per connection with semaphore-based
/// concurrency limiting.
///
/// The caller binds the `TcpListener` (so custom bind logic like IPv6
/// fallback is still possible) and passes a `handler` closure that receives
/// the accepted stream, remote address, and an owned semaphore permit.  The
/// permit is held for the lifetime of the handler future; dropping it frees
/// the slot for a new connection.
///
/// `name` is used for log messages (e.g. "SMTP", "POP3").
///
/// The returned [`JoinHandle`] completes when the `cancel` token is
/// triggered, allowing the caller to await graceful shutdown.
pub(crate) fn tcp_accept_loop<F, Fut>(
    listener: TcpListener,
    name: &'static str,
    cancel: CancellationToken,
    handler: F,
) -> JoinHandle<()>
where
    F: Fn(TcpStream, SocketAddr, OwnedSemaphorePermit) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let semaphore = Arc::new(Semaphore::new(MAX_CONNECTIONS));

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

                    let permit = match semaphore.clone().try_acquire_owned() {
                        Ok(p) => p,
                        Err(_) => {
                            log::warn!("{name}: max sessions reached, rejecting {addr}");
                            drop(stream);
                            continue;
                        }
                    };

                    tokio::spawn(handler(stream, addr, permit));
                }
                () = cancel.cancelled() => {
                    log::info!("{name}: shutting down accept loop");
                    break;
                }
            }
        }
    })
}

/// Run a TLS accept loop, performing a TLS handshake on each accepted
/// connection before passing the encrypted stream to the handler.
///
/// Mirrors [`tcp_accept_loop`] but wraps each connection in TLS using the
/// given [`tls::TlsState`]. Handshakes that take longer than 10 seconds
/// are aborted.
pub(crate) fn tls_accept_loop<F, Fut>(
    listener: TcpListener,
    name: &'static str,
    cancel: CancellationToken,
    tls: tls::TlsState,
    handler: F,
) -> JoinHandle<()>
where
    F: Fn(TlsStream<TcpStream>, SocketAddr, OwnedSemaphorePermit) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let semaphore = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let handler = Arc::new(handler);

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

                    let permit = match semaphore.clone().try_acquire_owned() {
                        Ok(p) => p,
                        Err(_) => {
                            log::warn!("{name}: max sessions reached, rejecting {addr}");
                            drop(stream);
                            continue;
                        }
                    };

                    let acceptor = tls.acceptor().clone();
                    let handler = Arc::clone(&handler);

                    tokio::spawn(async move {
                        match tokio::time::timeout(
                            Duration::from_secs(10),
                            acceptor.accept(stream),
                        )
                        .await
                        {
                            Ok(Ok(tls_stream)) => {
                                handler(tls_stream, addr, permit).await;
                            }
                            Ok(Err(e)) => {
                                log::debug!("{name}: TLS handshake failed for {addr}: {e}");
                                drop(permit);
                            }
                            Err(_) => {
                                log::debug!("{name}: TLS handshake timeout for {addr}");
                                drop(permit);
                            }
                        }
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
