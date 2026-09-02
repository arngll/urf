// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! WebSocket-based sysop terminal.
//!
//! Design: [http-terminal](/docs/design/http-terminal.md)
//!
//! Replaces the frameset-based polling terminal with a WebSocket
//! transport that plugs into the existing session infrastructure.
//! The sysop's browser opens a WebSocket connection; the server
//! spawns a TTY task with a [`WsNetworkHandle`](super::ws_io::WsNetworkHandle)
//! and a [`ws_bridge`](super::ws_io::ws_bridge), then runs a
//! [`Session`](crate::apps::session::Session) — identical to telnet.
//!
//! All node commands, mode transitions (BBS, Chat, Gateway), and
//! session lifecycle work through the standard session/mode
//! machinery.

use axum::Router;
use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::response::IntoResponse;
use axum::routing::get;
use maud::{PreEscaped, html};

use crate::types::station;

use super::HttpState;
use super::auth::SysopAuth;
use crate::apps::{session, tty};

/// Build the WebSocket terminal sub-router.
pub(crate) fn router(state: HttpState) -> Router {
    Router::new()
        .route("/", get(handle_terminal_page))
        .route("/ws", get(handle_terminal_ws))
        .with_state(state)
}

/// GET /terminal/ — serve the client HTML page.
async fn handle_terminal_page(
    _auth: SysopAuth,
    State(state): State<HttpState>,
) -> impl IntoResponse {
    let node_id = state.station.my_id.to_string();
    client_html(&node_id)
}

/// GET /terminal/ws — WebSocket upgrade → session loop.
async fn handle_terminal_ws(
    _auth: SysopAuth,
    ws: WebSocketUpgrade,
    State(state): State<HttpState>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| run_terminal_session(socket, state))
}

/// Run a WebSocket terminal session.
///
/// Follows the same flow as `handle_telnet_connection`:
/// authenticate → register → wrap IO → session loop → deregister.
async fn run_terminal_session(socket: axum::extract::ws::WebSocket, state: HttpState) {
    log::info!("WS terminal: session opened");

    // The sysop is already authenticated by SysopAuth before upgrade.
    let sysop_id = match station::Id::parse("SYSOP") {
        Ok(id) => id,
        Err(e) => {
            log::error!("WS terminal: failed to parse SYSOP id: {e}");
            return;
        }
    };

    let sessions = state.engine.sessions.clone();
    let node_id = state.station.my_id.clone();

    // Register in the session registry (visible in USERS).
    let sess_state = session::State::open(sysop_id, true, node_id, &sessions);

    // Spawn TTY task with WebSocket network handle.
    let (write_tx, write_rx) = tokio::sync::mpsc::channel(64);
    let network = super::ws_io::WsNetworkHandle::new(write_tx);
    let echo = Some(tty::EchoPolicy::Line);
    let tty_config =
        tty::Config { echo, line_ending: tty::LineEnding::Lf, mode: tty::Mode::Cooked };
    let (reader, writer, feed_tx) = tty::spawn(tty_config, network);
    tokio::spawn(super::ws_io::ws_bridge(socket, feed_tx, write_rx));
    let mut io = tty::TtyIo::new(reader, writer, echo);

    // Send welcome prompt.
    let prompt = sess_state.prompt();
    if session::Io::send(&mut io, &prompt).await.is_err() {
        sess_state.close(&sessions);
        return;
    }

    let maker = state.maker.clone();
    let app_modes = state.app_modes.clone();
    let initial = session::mode::Next::Node;
    let mut sess = session::Session::new(io, sess_state, maker, app_modes, initial);

    // Run the mode-switching loop until disconnect.
    let _ = sess.run().await;

    // Deregister from the session table.
    sess.state.close(&sessions);
    log::info!("WS terminal: session closed");
}

// ---------------------------------------------------------------------------
// Client HTML
// ---------------------------------------------------------------------------

/// CSS for the WebSocket terminal page.
const TERMINAL_CSS: &str = "\
* { margin: 0; padding: 0; box-sizing: border-box; }\
html, body { height: 100%; background: #000; color: #0f0; font-family: monospace; font-size: 14px; }\
#container { display: flex; flex-direction: column; height: 100%; padding: 4px; }\
#output { flex: 1; overflow-y: auto; white-space: pre-wrap; word-wrap: break-word; padding: 4px; }\
#input-row { display: flex; padding: 4px; border-top: 1px solid #333; }\
#cmd { flex: 1; background: #111; color: #0f0; border: 1px solid #333; padding: 4px; \
font-family: monospace; font-size: 14px; outline: none; }\
#cmd:focus { border-color: #0f0; }\
#status { color: #666; padding: 2px 4px; font-size: 12px; }";

/// Generate the terminal client HTML page.
fn client_html(node_id: &str) -> maud::Markup {
    let js = client_js();
    html! {
        (maud::DOCTYPE)
        html {
            head {
                title { (node_id) " - Web Terminal" }
                style { (PreEscaped(TERMINAL_CSS)) }
            }
            body {
                div id="container" {
                    div id="output" {}
                    div id="input-row" {
                        input type="text" id="cmd" autocomplete="off" autofocus
                            placeholder="Type a command..." {}
                    }
                    div id="status" { "Connecting..." }
                }
                script { (PreEscaped(js)) }
            }
        }
    }
}

/// Generate the terminal client JavaScript.
///
/// Handles: WebSocket connection, output display, command input,
/// command history (up/down), auto-scroll with pause-on-scroll-up,
/// multi-line paste splitting, and disconnect indication.
fn client_js() -> String {
    r#"(function() {
    const output = document.getElementById('output');
    const input = document.getElementById('cmd');
    const status = document.getElementById('status');

    // Command history
    const history = [];
    let historyIdx = -1;
    let savedInput = '';

    // Auto-scroll: scroll to bottom unless user has scrolled up.
    let userScrolled = false;
    output.addEventListener('scroll', function() {
        const atBottom = output.scrollTop + output.clientHeight >= output.scrollHeight - 10;
        userScrolled = !atBottom;
    });

    function scrollToBottom() {
        if (!userScrolled) {
            output.scrollTop = output.scrollHeight;
        }
    }

    function appendOutput(text) {
        output.textContent += text;
        scrollToBottom();
    }

    // WebSocket connection
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    const ws = new WebSocket(proto + '//' + location.host + '/terminal/ws');

    ws.onopen = function() {
        status.textContent = 'Connected';
        status.style.color = '#0a0';
        input.focus();
    };

    ws.onmessage = function(e) {
        appendOutput(e.data);
    };

    ws.onclose = function() {
        status.textContent = 'Disconnected';
        status.style.color = '#a00';
        input.disabled = true;
    };

    ws.onerror = function() {
        status.textContent = 'Connection error';
        status.style.color = '#a00';
    };

    // Input handling
    input.addEventListener('keydown', function(e) {
        if (e.key === 'Enter') {
            e.preventDefault();
            const text = input.value;
            input.value = '';
            historyIdx = -1;
            savedInput = '';

            if (text.length > 0) {
                history.unshift(text);
                if (history.length > 100) history.pop();
            }

            // Split pasted multi-line text into separate messages.
            const lines = text.split('\n');
            for (const line of lines) {
                if (ws.readyState === WebSocket.OPEN) {
                    ws.send(line);
                }
            }
        } else if (e.key === 'ArrowUp') {
            e.preventDefault();
            if (history.length === 0) return;
            if (historyIdx === -1) savedInput = input.value;
            if (historyIdx < history.length - 1) {
                historyIdx++;
                input.value = history[historyIdx];
            }
        } else if (e.key === 'ArrowDown') {
            e.preventDefault();
            if (historyIdx > 0) {
                historyIdx--;
                input.value = history[historyIdx];
            } else if (historyIdx === 0) {
                historyIdx = -1;
                input.value = savedInput;
            }
        }
    });
})();"#
        .to_string()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_html_contains_websocket_elements() {
        let markup = client_html("N7LEM").into_string();
        assert!(markup.contains("N7LEM - Web Terminal"), "title should contain node ID");
        assert!(markup.contains("id=\"output\""), "should have output div");
        assert!(markup.contains("id=\"cmd\""), "should have command input");
        assert!(markup.contains("id=\"status\""), "should have status indicator");
        assert!(markup.contains("new WebSocket"), "should contain WS connection JS");
        assert!(markup.contains("Connecting..."), "should show initial status");
    }

    #[test]
    fn terminal_js_has_history() {
        let js = client_js();
        assert!(js.contains("history.unshift"));
        assert!(js.contains("historyIdx"));
    }

    #[test]
    fn terminal_js_has_scroll_management() {
        let js = client_js();
        assert!(js.contains("userScrolled"));
        assert!(js.contains("scrollToBottom"));
    }

    #[test]
    fn terminal_js_splits_pasted_lines() {
        let js = client_js();
        assert!(js.contains("split('\\n')"));
        assert!(js.contains("for (const line of lines)"));
    }
}
