// SPDX-License-Identifier: ISC

//! HTTP web server for node management and status.
//!
//! Provides a web interface via axum for monitoring and managing
//! the ubbnode node. Generates HTML status pages from live node state.
//! Communicates with the node thread via decomposed handles.

pub(crate) mod aprs_pages;
pub(crate) mod auth;
pub(crate) mod editor;
pub(crate) mod layout;
pub(crate) mod logviewer;
pub(crate) mod mail_admin;
pub(crate) mod metrics;
pub(crate) mod pages;
pub(crate) mod routes;
pub(crate) mod style;
pub(crate) mod terminal;
pub(crate) mod webconfig;
pub(crate) mod webmail;
pub(crate) mod ws_io;

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::Duration;
use tokio_rustls::server::TlsStream;
use tokio_util::sync::CancellationToken;

use urf::tls;
use urf::tls::TlsState;
use urf::types::station;

pub(crate) const SOFTWARE: &str = concat!("stationd ", env!("CARGO_PKG_VERSION"));

#[derive(Clone)]
pub(crate) struct Station {
    pub(crate) my_id: station::Id,
    pub(crate) my_alias: Option<urf::types::netrom::Alias>,
    pub(crate) config: Arc<urf::config::Config>,
    pub(crate) monitor_log: urf::monitor::MonitorLog,
    pub(crate) started_at: jiff::Timestamp,
}

impl Station {
    pub(crate) fn bbs_id(&self) -> &station::Id {
        self.config.bbs_id()
    }
}

#[derive(Clone)]
pub(crate) struct HttpState {
    pub(crate) clock: urf::types::time::Clock,
    pub(crate) station: Station,
    pub(crate) packetd: Arc<urf::packet::Protocol>,
    pub(crate) table: stationd::table::Table,
    pub(crate) stores: urf::store::Stores,
    pub(crate) aprs: Option<urf::aprs::client::Client>,
    pub(crate) bbs: Option<urf::mail::BbsConfig>,
    pub(crate) chat: Option<crate::chat::Handle>,
    pub(crate) bus: Option<crate::bus::Bus>,
    pub(crate) forward: Option<urf::mail::forward::Handle>,
    pub(crate) terminals: async_channel::Sender<terminal::Arrival>,
    pub(crate) auth: urf::auth::AuthService,
    pub(crate) secure: bool,
}

impl HttpState {
    pub(crate) fn uptime(&self, now: jiff::Timestamp) -> Duration {
        Duration::try_from(now.duration_since(self.station.started_at)).unwrap_or_default()
    }

    pub(crate) fn bbs(&self) -> Option<(urf::mail::forward::Handle, urf::mail::BbsConfig)> {
        self.forward.clone().zip(self.bbs.clone())
    }
}

pub(crate) async fn start(
    state: HttpState,
    bindings: &urf::config::services::Bindings,
    servers: &stationd::servers::Servers,
) -> Result<Vec<JoinHandle<()>>, stationd::servers::Error> {
    let mut handles = Vec::new();
    let metrics = Arc::new(metrics::Metrics::new());
    for binding in bindings.iter() {
        let tls = servers.presented(binding)?;
        let state = HttpState { secure: tls.is_some(), ..state.clone() };
        match start_http_server(binding.addr, state, metrics.clone(), servers.cancel.clone(), tls)
            .await
        {
            Ok(handle) => handles.push(handle),
            Err(e) => log::error!("HTTP server on {} failed to start: {e}", binding.addr),
        }
    }
    Ok(handles)
}

/// Start the HTTP server as a background tokio task.
///
/// Binds the configured address and serves status pages via axum.
/// When TLS is configured, connections are wrapped in TLS transparently
/// via `TlsListener`. Returns the server [`JoinHandle`] that completes
/// on cancellation.
pub(crate) async fn start_http_server(
    addr: SocketAddr,
    state: HttpState,
    metrics: Arc<metrics::Metrics>,
    cancel: CancellationToken,
    tls: Option<TlsState>,
) -> Result<JoinHandle<()>, std::io::Error> {
    let listener = TcpListener::bind(addr).await?;
    let scheme = if tls.is_some() { "HTTPS" } else { "HTTP" };
    log::info!("{scheme} server listening on {}", listener.local_addr().unwrap_or(addr));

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
