// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use hyper::client::conn::http2::{self, SendRequest};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::io::{AsyncRead, AsyncWrite};

use stationd_session::session::Server;
use stationd_session::station_socket::Directory;

use crate::terminal::Node;
use crate::{HttpState, Station};

pub(crate) fn state_for(ts: &testkit::messagesd::TestStation) -> HttpState {
    let sessions = userd::test_util::sessions();
    HttpState {
        clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
        station: Station {
            my_id: ts.my_id,
            my_alias: None,
            config: ts.config.clone(),
            monitor_log: urf::monitor::MonitorLog::new(16),
            started_at: jiff::Timestamp::now(),
        },
        packetd: Arc::new(urf::packetd::testing::Double::offering().protocol()),
        sessions: sessions.clone(),
        users: ts.users.clone(),
        mheard: ts.mheard.clone(),
        messagesd: ts.messagesd.clone(),
        aprs: None,
        chat: None,
        forward: None,
        node: Node {
            server: Server::new(
                "/nonexistent/station.kdl".into(),
                sessions,
                Directory::default(),
                Duration::from_secs(1),
            ),
            ubbnode: "/nonexistent/ubbnode".into(),
        },
    }
}

pub(crate) async fn browser_over_http2(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
) -> SendRequest<Body> {
    let (browser, connection) =
        http2::handshake(TokioExecutor::new(), TokioIo::new(stream)).await.unwrap();
    tokio::spawn(connection);
    browser
}
