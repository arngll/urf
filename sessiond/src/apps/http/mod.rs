// SPDX-License-Identifier: MIT

//! HTTP web server for node management and status.
//!
//! Provides a web interface via axum for monitoring and managing
//! the noded node. Generates HTML status pages from live node state.
//! Communicates with the node thread via decomposed handles.

pub(crate) mod aprs_pages;
pub(crate) mod auth;
pub(crate) mod editor;
pub(crate) mod layout;
pub(crate) mod logviewer;
pub mod metrics;
pub(crate) mod pages;
pub(crate) mod routes;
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
use crate::apps::tls::{self, TlsState};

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
    pub secure: bool,
    /// Machinery mode factory (terminal WebSocket).
    pub maker: session::mode::Maker,
    /// Application mode registry (terminal WebSocket).
    pub app_modes: Arc<session::mode::AppModes>,
    /// Authentication service for webmail login.
    pub auth: crate::apps::auth::AuthService,
}

impl HttpState {
    /// Station uptime, derived from wall-clock time.
    pub(crate) fn uptime(&self) -> SignedDuration {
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

            match tls::accept_within(self.tls.acceptor(), stream, tls::HANDSHAKE_TIMEOUT).await {
                Ok(secured) => return (secured, addr),
                Err(e) => {
                    log::debug!("HTTPS: {addr}: {e}");
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// A path with a query string, each value encoded so it cannot read as
/// another parameter.
pub(crate) fn link(path: &str, query: &[(&str, &str)]) -> String {
    if query.is_empty() {
        return path.to_owned();
    }
    let query = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(query.iter().copied())
        .finish();
    format!("{path}?{query}")
}

pub(crate) fn attachment_disposition(name: &str) -> axum::http::HeaderValue {
    const ATTR_CHAR: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'!')
        .remove(b'#')
        .remove(b'$')
        .remove(b'&')
        .remove(b'+')
        .remove(b'-')
        .remove(b'.')
        .remove(b'^')
        .remove(b'_')
        .remove(b'`')
        .remove(b'|')
        .remove(b'~');
    let mut quoted = String::new();
    for c in name.chars().filter(|c| (' '..='~').contains(c)) {
        if matches!(c, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    let value = format!(
        "attachment; filename=\"{quoted}\"; filename*=UTF-8''{}",
        percent_encoding::utf8_percent_encode(name, ATTR_CHAR)
    );
    axum::http::HeaderValue::from_str(&value)
        .unwrap_or_else(|_| axum::http::HeaderValue::from_static("attachment"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_attachment_name_is_quoted_escaped_and_offered_encoded_too() {
        let plain = attachment_disposition("report.txt");
        assert_eq!(plain, "attachment; filename=\"report.txt\"; filename*=UTF-8''report.txt");
        let odd = attachment_disposition("we \"ird\"\r\n\\ übung.txt");
        assert_eq!(
            odd,
            "attachment; filename=\"we \\\"ird\\\"\\\\ bung.txt\"; \
             filename*=UTF-8''we%20%22ird%22%0D%0A%5C%20%C3%BCbung.txt"
        );
    }
    #[test]
    fn a_link_encodes_each_query_value() {
        assert_eq!(
            link("/webmail/list", &[("page", "1"), ("filter", "a&type=B #x"), ("type", "P")]),
            "/webmail/list?page=1&filter=a%26type%3DB+%23x&type=P"
        );
        assert_eq!(link("/mail-admin/msgs", &[]), "/mail-admin/msgs");
    }
}
