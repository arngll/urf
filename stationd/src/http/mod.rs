// SPDX-License-Identifier: ISC

//! HTTP web server for managing the station and showing its status.
//!
//! Serves HTML pages generated from the live state of the station, which
//! the handlers read through [`HttpState`].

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

use axum::extract::connect_info::Connected;
use axum::serve::IncomingStream;
use tokio::net::TcpListener;
use tokio::time::Duration;
use tokio_rustls::server::TlsStream;

use internet_utils::tls;
use internet_utils::tls::TlsState;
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
    pub(crate) packetd: Arc<urf::packetd::Protocol>,
    pub(crate) sessions: userd_client::sessions::Sessions,
    pub(crate) users: userd_client::Client,
    pub(crate) mheard: urf::store::mheard::Handle,
    pub(crate) messagesd: messagesd_client::Client,
    pub(crate) aprs: Option<urf::aprs::client::Client>,
    pub(crate) bbs: Option<urf::mail::BbsConfig>,
    pub(crate) chat: Option<chatd_client::conference::Conferences>,
    pub(crate) forward: Option<messagesd_client::forward::Handle>,
    pub(crate) offers: async_channel::Sender<crate::internet::Offer>,
    pub(crate) listening: Listening,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Listening {
    pub(crate) local: SocketAddr,
    pub(crate) secure: bool,
}

impl HttpState {
    pub(crate) async fn listed(
        &self,
    ) -> Result<Vec<userd_client::sessions::Session>, axum::http::StatusCode> {
        self.sessions.list().await.map_err(|e| {
            log::error!("listing the sessions: {e}");
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        })
    }

    pub(crate) fn uptime(&self, now: jiff::Timestamp) -> Duration {
        Duration::try_from(now.duration_since(self.station.started_at)).unwrap_or_default()
    }

    pub(crate) fn bbs(&self) -> Option<(messagesd_client::forward::Handle, urf::mail::BbsConfig)> {
        self.forward.clone().zip(self.bbs.clone())
    }
}

pub(crate) fn no_chatd(e: &chatd_client::Error) -> axum::http::StatusCode {
    log::error!("asking for the chat conference: {e}");
    axum::http::StatusCode::SERVICE_UNAVAILABLE
}

pub(crate) async fn start(
    state: impl Fn(Listening) -> HttpState,
    bindings: &urf::config::services::Bindings,
    servers: &stationd::servers::Servers,
    listeners: &mut urf::port_file::Listeners,
) -> Result<(), stationd::servers::Error> {
    let metrics = Arc::new(metrics::Metrics::new());
    let state = &state;
    servers
        .serve("http", bindings, listeners, |binding| {
            start_http_server(binding, state, metrics.clone())
        })
        .await
}

/// Start the HTTP server as a background tokio task.
///
/// Binds the configured address and serves status pages via axum.
/// When TLS is configured, connections are wrapped in TLS transparently
/// via `TlsListener`. Returns the server [`Serving`](internet_utils::serve::Serving) whose task
/// completes on cancellation.
pub(crate) async fn start_http_server(
    binding: internet_utils::serve::Binding,
    state: &impl Fn(Listening) -> HttpState,
    metrics: Arc<metrics::Metrics>,
) -> Result<internet_utils::serve::Serving, std::io::Error> {
    let bound = internet_utils::serve::bind(binding, "HTTP").await?;
    let local = bound.local;
    let (listener, cancel, tls) = bound.into_listener();
    let state = state(Listening { local, secure: tls.is_some() });
    let router = routes::build_router(state, metrics);

    let task = if let Some(tls) = tls {
        let tls_listener = TlsListener { inner: listener, tls };
        tokio::spawn(async move {
            if let Err(e) =
                axum::serve(tls_listener, router.into_make_service_with_connect_info::<Peer>())
                    .with_graceful_shutdown(cancel.cancelled_owned())
                    .await
            {
                log::error!("HTTPS server error: {e}");
            }
        })
    } else {
        tokio::spawn(async move {
            if let Err(e) =
                axum::serve(listener, router.into_make_service_with_connect_info::<Peer>())
                    .with_graceful_shutdown(cancel.cancelled_owned())
                    .await
            {
                log::error!("HTTP server error: {e}");
            }
        })
    };

    Ok(internet_utils::serve::Serving { local, task })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Peer(pub(crate) SocketAddr);

impl Connected<IncomingStream<'_, TcpListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        Self(*stream.remote_addr())
    }
}

impl Connected<IncomingStream<'_, TlsListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, TlsListener>) -> Self {
        Self(*stream.remote_addr())
    }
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

/// A path with a query string, each value encoded so that it cannot be
/// mistaken for another parameter.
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
