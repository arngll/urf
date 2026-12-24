// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::*;
use crate::connections::Arrived;
use urf::types::station::testing::who;
use userd_client::auth::Role;

const WITHIN: Duration = Duration::from_secs(20);

const NODE: &str = r#"#!/bin/sh
echo "$1 $URF_REMOTE_USER $URF_PROTOCOL $URF_AUTHENTICATED $URF_MAY_TRANSMIT $URF_CONFIG"
read line
echo "heard $line"
"#;

async fn connected(at: SocketAddr) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    let stream = tokio::net::TcpStream::connect(at).await.unwrap();
    let mut request = format!("ws://{at}/ws").into_client_request().unwrap();
    request.headers_mut().insert("authorization", "Basic VzFBVzpzZWNyZXQ=".parse().unwrap());
    tokio_tungstenite::client_async(request, stream).await.unwrap().0
}

#[tokio::test]
async fn a_sysops_websocket_is_the_terminal_of_a_node_program_of_its_own() {
    let directory = tempfile::tempdir().unwrap();
    let ubbnode = directory.path().join("ubbnode");
    std::fs::write(&ubbnode, NODE).unwrap();
    std::fs::set_permissions(&ubbnode, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (ts, _cancel) = messagesd::test_util::spawn_station();
    ts.users.auth.set_password(&who("W1AW"), "secret").await.unwrap();
    ts.users.auth.grant(&who("W1AW"), Role::Sysop).await.unwrap();
    let mut state = crate::test_util::state_for(&ts);
    state.node.ubbnode = ubbnode;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = listener.local_addr().unwrap();
    let remote = "192.0.2.7:50000".parse().unwrap();
    let arrived = ConnectInfo(Arrived { local, remote, secure: false });
    let app = router(state).layer(axum::Extension(arrived));
    tokio::spawn(async move { axum::serve(listener, app).await });

    let mut browser = connected(local).await;
    let greeting = "node W1AW http true true /nonexistent/station.kdl\n";
    let whole = format!("{greeting}hello\nheard hello\n");
    let mut heard = String::new();
    let mut said = false;
    while heard.len() < whole.len() {
        let next = tokio::time::timeout(WITHIN, browser.next()).await;
        match next.unwrap_or_else(|_| panic!("only {heard:?}")) {
            Some(Ok(message)) => heard.push_str(&message.into_text().unwrap()),
            other => panic!("{other:?} after {heard:?}"),
        }
        if !said && heard == greeting {
            browser.send(Message::Text("hello".into())).await.unwrap();
            said = true;
        }
    }
    assert_eq!(heard, whole);
}
