// SPDX-License-Identifier: ISC

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::http::{Request, header};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::connections::{Arrived, serve_http1, serve_http2};
use crate::metrics::Metrics;
use crate::test_util::{browser_over_http2, websocket_over_http2};
use testkit::messagesd::TestStation;
use urf::hangup::Watch;
use urf::station::testing::who;
use userd_client::auth::Role;

const WITHIN: Duration = Duration::from_secs(20);

const NODE: &str = r#"#!/bin/sh
echo "$1 $URF_REMOTE_USER $URF_PROTOCOL $URF_AUTHENTICATED $URF_MAY_TRANSMIT $URF_CONFIG"
read line
echo "heard $line"
"#;

const SYSOP: &str = "Basic VzFBVzpzZWNyZXQ=";

async fn station_with_a_sysop(directory: &Path) -> (TestStation, HttpState) {
    let ubbnode = directory.join("ubbnode");
    std::fs::write(&ubbnode, NODE).unwrap();
    std::fs::set_permissions(&ubbnode, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    ts.users.auth.set_password(&who("W1AW"), "secret").await.unwrap();
    ts.users.auth.grant(&who("W1AW"), Role::Sysop).await.unwrap();
    let mut state = crate::test_util::state_for(&ts);
    state.node.ubbnode = ubbnode;
    (ts, state)
}

async fn browser_and_watched_stream() -> (TcpStream, TcpStream, Extension<Arc<Watch>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let browser = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    let (stream, _) = listener.accept().await.unwrap();
    let watch = Watch::of(&stream).unwrap();
    (browser, stream, Extension(Arc::new(watch)))
}

async fn connected(stream: TcpStream) -> WebSocketStream<TcpStream> {
    let mut request = "ws://localhost/ws".into_client_request().unwrap();
    request.headers_mut().insert("authorization", SYSOP.parse().unwrap());
    tokio_tungstenite::client_async(request, stream).await.unwrap().0
}

#[tokio::test]
async fn a_sysops_websocket_is_the_terminal_of_a_node_program_of_its_own() {
    let directory = tempfile::tempdir().unwrap();
    let (_ts, state) = station_with_a_sysop(directory.path()).await;

    let (browser, stream, watch) = browser_and_watched_stream().await;
    let remote = "192.0.2.7:50000".parse().unwrap();
    let arrived = Arrived { local: "192.0.2.1:80".parse().unwrap(), remote, secure: false };
    let site = router(state).layer(watch);
    tokio::spawn(serve_http1(stream, arrived, site, CancellationToken::new()));

    assert_is_the_terminal(connected(browser).await).await;
}

#[tokio::test]
async fn a_websocket_over_http2_is_the_same_terminal() {
    let directory = tempfile::tempdir().unwrap();
    let (_ts, state) = station_with_a_sysop(directory.path()).await;
    let arrived = Arrived {
        local: "192.0.2.1:443".parse().unwrap(),
        remote: "192.0.2.7:50000".parse().unwrap(),
        secure: true,
    };
    let (browser, stream, watch) = browser_and_watched_stream().await;
    let site = crate::routes::build_router(state, Arc::new(Metrics::new())).layer(watch);
    tokio::spawn(serve_http2(stream, arrived, site, CancellationToken::new()));

    let mut browser = browser_over_http2(browser).await;
    let request = Request::builder()
        .uri("https://station.example/terminal/ws")
        .header(header::ORIGIN, "https://station.example")
        .header(header::AUTHORIZATION, SYSOP);
    assert_is_the_terminal(websocket_over_http2(&mut browser, request).await).await;
}

async fn assert_is_the_terminal(mut browser: WebSocketStream<impl AsyncRead + AsyncWrite + Unpin>) {
    let greeting = "node W1AW http true true /nonexistent/station.kdl\n";
    let whole = format!("{greeting}hello\nheard hello\n");
    let mut heard = String::new();
    let mut said = false;
    while heard.len() < whole.len() {
        let next = tokio::time::timeout(WITHIN, browser.next()).await;
        match next.unwrap_or_else(|_| panic!("only {heard:?}")) {
            Some(Ok(Message::Binary(output))) => {
                heard.push_str(std::str::from_utf8(&output).unwrap());
            }
            other => panic!("{other:?} after {heard:?}"),
        }
        if !said && heard == greeting {
            browser.send(Message::Text("hello".into())).await.unwrap();
            said = true;
        }
    }
    assert_eq!(heard, whole);
}
