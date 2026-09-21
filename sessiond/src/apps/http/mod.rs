// SPDX-License-Identifier: MIT

//! HTTP web server for node management and status.
//!
//! Provides a web interface via axum for monitoring and managing
//! the noded node. Generates HTML status pages from live node state.
//! Communicates with the node thread via decomposed handles.

pub mod aprs_pages;
pub(crate) mod auth;
pub mod editor;
pub(crate) mod layout;
pub mod logviewer;
pub mod metrics;
pub mod pages;
pub mod routes;
pub(crate) mod style;
pub(crate) mod terminal;
pub(crate) mod ws_io;

use std::net::SocketAddr;
use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::Duration;
use tokio_rustls::server::TlsStream;
use tokio_util::sync::CancellationToken;

use crate::apps::session;
use crate::apps::tls::TlsState;

/// HTTP server configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// Socket address to listen on.
    pub addr: std::net::SocketAddr,
}

impl Default for Config {
    fn default() -> Self {
        Self { addr: std::net::SocketAddr::from(([0, 0, 0, 0], 8080)) }
    }
}

/// Decomposed HTTP application state.
///
/// Design: [maker-decomposition](/docs/design/maker-decomposition.md)
///
/// Holds the domain-grouped sub-structs, the machinery
/// [`Maker`](session::mode::Maker) and application mode registry
/// (both for the terminal WebSocket), and auth.
#[derive(Clone)]
pub struct HttpState {
    /// Station identity and infrastructure.
    pub station: session::mode::StationView,
    /// Engine seam and shared session state.
    pub engine: session::mode::EngineHandles,
    /// Data store handles.
    pub stores: crate::apps::StoreHandles,
    /// Optional service handles.
    pub services: crate::apps::ServiceHandles,
    /// Cached node ID string for auth extractors and page rendering.
    pub node_id_str: String,
    /// Machinery mode factory (terminal WebSocket).
    pub maker: session::mode::Maker,
    /// Application mode registry (terminal WebSocket).
    pub app_modes: Arc<session::mode::AppModes>,
    /// Authentication service for webmail login.
    pub auth: crate::apps::auth::AuthService,
}

impl HttpState {
    /// Station uptime, derived from wall-clock time.
    pub fn uptime(&self) -> SignedDuration {
        let secs = Timestamp::now().as_second() - self.station.started_at.as_second();
        SignedDuration::from_secs(secs.max(0))
    }
}

/// Start the HTTP server as a background tokio task.
///
/// Binds the configured address and serves status pages via axum.
/// When TLS is configured, connections are wrapped in TLS transparently
/// via `TlsListener`. Returns the server [`JoinHandle`] that completes
/// on cancellation.
pub async fn start_http_server(
    config: Config,
    state: HttpState,
    metrics: Arc<metrics::Metrics>,
    cancel: CancellationToken,
    tls: Option<TlsState>,
) -> Result<JoinHandle<()>, std::io::Error> {
    let listener = TcpListener::bind(config.addr).await?;
    let scheme = if tls.is_some() { "HTTPS" } else { "HTTP" };
    log::info!("{scheme} server listening on {}", listener.local_addr().unwrap_or(config.addr));

    let router = routes::build_router(state, metrics);

    let join = if let Some(tls) = tls {
        let tls_listener = TlsListener { inner: listener, tls };
        tokio::spawn(async move {
            if let Err(e) = axum::serve(tls_listener, router)
                .with_graceful_shutdown(cancel.cancelled_owned())
                .await
            {
                log::error!("HTTPS server error: {e}");
            }
        })
    } else {
        tokio::spawn(async move {
            if let Err(e) =
                axum::serve(listener, router).with_graceful_shutdown(cancel.cancelled_owned()).await
            {
                log::error!("HTTP server error: {e}");
            }
        })
    };

    Ok(join)
}

/// A TCP listener that performs a TLS handshake on each accepted connection.
///
/// Implements [`axum::serve::Listener`] so it can be passed directly to
/// `axum::serve()`, making HTTPS transparent to all route handlers.
struct TlsListener {
    inner: TcpListener,
    tls: TlsState,
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<tokio::net::TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, addr) = match self.inner.accept().await {
                Ok(conn) => conn,
                Err(e) => {
                    log::warn!("HTTPS: accept error: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };

            match tokio::time::timeout(Duration::from_secs(10), self.tls.acceptor().accept(stream))
                .await
            {
                Ok(Ok(tls_stream)) => return (tls_stream, addr),
                Ok(Err(e)) => {
                    log::debug!("HTTPS: TLS handshake failed for {addr}: {e}");
                    continue;
                }
                Err(_) => {
                    log::debug!("HTTPS: TLS handshake timeout for {addr}");
                    continue;
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// The Content-Type for a file, by its extension; text gets a
/// charset, since the pages this serves are UTF-8.
pub(crate) fn content_type(path: &std::path::Path) -> String {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    if mime.type_() == mime_guess::mime::TEXT {
        format!("{mime}; charset=utf-8")
    } else {
        mime.to_string()
    }
}
