// SPDX-License-Identifier: ISC

//! HTTP web server for managing the station and showing its status.
//!
//! Serves HTML pages generated from the live state of the station, which
//! the handlers read through [`HttpState`].

pub(crate) mod aprs_pages;
pub(crate) mod auth;
pub mod connections;
pub(crate) mod editor;
pub(crate) mod file;
pub(crate) mod layout;
pub(crate) mod logviewer;
pub(crate) mod mail_admin;
pub(crate) mod metrics;
mod origin;
pub(crate) mod pages;
pub(crate) mod routes;
pub(crate) mod style;
mod sync;
pub mod terminal;
#[cfg(test)]
mod test_util;
pub(crate) mod webconfig;
pub(crate) mod webmail;
pub(crate) mod ws_io;

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use urf::station;

use connections::Connections;

pub(crate) const SOFTWARE: &str = concat!("webd ", env!("CARGO_PKG_VERSION"));

#[derive(Clone)]
pub struct Station {
    pub my_id: station::Id,
    pub my_alias: Option<urf::netrom::Alias>,
    pub config: Arc<urf_config::Config>,
    pub monitor_log: urf::monitor::MonitorLog,
    pub started_at: jiff::Timestamp,
}

impl Station {
    pub(crate) fn bbs_id(&self) -> &station::Id {
        self.config.bbs_id()
    }
}

#[derive(Clone)]
pub struct HttpState {
    pub clock: urf::time::Clock,
    pub station: Station,
    pub packetd: Arc<urf::packetd::Protocol>,
    pub sessions: userd_client::sessions::Sessions,
    pub users: userd_client::Client,
    pub mheard: urf::stationd::heard::List,
    pub messagesd: messagesd_client::Client,
    pub aprs: Option<aprsd_client::Client>,
    pub chat: Option<chatd_client::conference::Conferences>,
    pub forward: messagesd_client::forward::Handle,
    pub node: terminal::Node,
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

    pub(crate) fn bbs_forward(&self) -> Option<messagesd_client::forward::Handle> {
        self.station.config.mail().map(|_| self.forward.clone())
    }
}

pub(crate) fn no_chatd(e: &chatd_client::Error) -> axum::http::StatusCode {
    log::error!("asking for the chat conference: {e}");
    axum::http::StatusCode::SERVICE_UNAVAILABLE
}

pub(crate) fn users_unread(e: &userd_client::Error) -> axum::http::StatusCode {
    use userd_client::Error;
    match e {
        Error::Call(_) | Error::Malformed(_) => axum::http::StatusCode::SERVICE_UNAVAILABLE,
    }
}

pub(crate) fn messages_unread(e: &messagesd_client::Error) -> axum::http::StatusCode {
    use messagesd_client::{Error, Refusal};
    match e {
        Error::Refused(
            Refusal::NotFound(_) | Refusal::NoneAt(_) | Refusal::NoAttachment { .. },
        ) => axum::http::StatusCode::NOT_FOUND,
        Error::Refused(Refusal::NotYours(_)) => axum::http::StatusCode::FORBIDDEN,
        Error::Refused(_) => axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        Error::Call(_) | Error::Malformed(_) => axum::http::StatusCode::SERVICE_UNAVAILABLE,
    }
}

pub async fn serve(state: HttpState, mut connections: Connections, cancel: CancellationToken) {
    let router = routes::build_router(state, Arc::new(metrics::Metrics::new()));
    let serving = TaskTracker::new();
    while let Some((connection, arrived)) = cancel.run_until_cancelled(connections.accept()).await {
        let router = router.clone();
        let cancel = cancel.clone();
        serving.spawn(async move {
            if let Err(e) = connection.serve(arrived, router, cancel).await {
                log::debug!("HTTP: {}: {e}", arrived.remote);
            }
        });
    }
    drop(connections);
    serving.close();
    serving.wait().await;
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
