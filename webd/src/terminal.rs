// SPDX-License-Identifier: ISC

//! WebSocket-based sysop terminal.
//!
//! Design: [http-terminal](/docs/webd/design/http-terminal.md)
//!
//! The sysop's browser opens a WebSocket connection, and
//! [`ws_bridge`](super::ws_io::ws_bridge) carries it to a session.  The
//! session works as it does over telnet, with the same node commands and
//! the same modes (BBS, Chat, Gateway).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{ConnectInfo, State};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Extension, Router};
use maud::{Html, html};

use stationd_session::session::{self, Caller, Server};
use stationd_session::tty::Terminal;
use urf::hangup::Watch;
use urf::station;
use urf::transport::{Address, Protocol};
use urf_mail::charset;
use urf_term::{Charset, EchoPolicy, LineEnding, Mode};

use super::HttpState;
use super::auth::SysopAuth;
use super::connections::Arrived;

const CIRCUIT_QUEUE: usize = 32;

const TERMINAL: Terminal = Terminal {
    config: urf_term::Config {
        echo: Some(EchoPolicy::Character),
        line_ending: LineEnding::Lf,
        mode: Mode::Cooked,
        charset: Charset::Ascii,
    },
    hold: Duration::ZERO,
    size: None,
};

#[derive(Clone)]
pub struct Node {
    pub server: Server,
    pub ubbnode: PathBuf,
}

fn sysop(operator: station::Callsign, browser: SocketAddr) -> Caller {
    Caller {
        id: station::Id::from(operator),
        protocol: Protocol::Http,
        authenticated: true,
        may_transmit: true,
        remote: Some(Address::Socket(browser)),
        port: None,
    }
}

/// Build the WebSocket terminal sub-router.
pub(crate) fn router(state: HttpState) -> Router {
    Router::new()
        .route("/", get(handle_terminal_page))
        .route("/ws", get(handle_terminal_ws).connect(handle_terminal_ws))
        .with_state(state)
}

/// GET /terminal/ — serve the client HTML page.
async fn handle_terminal_page(
    _auth: SysopAuth,
    State(state): State<HttpState>,
) -> impl IntoResponse {
    client_html(&state.station.my_id, &state.station.config.mail_charset())
}

/// GET or CONNECT /terminal/ws — upgrade to a WebSocket and run a session on it.
async fn handle_terminal_ws(
    auth: SysopAuth,
    ws: WebSocketUpgrade,
    ConnectInfo(arrived): ConnectInfo<Arrived>,
    Extension(watch): Extension<Arc<Watch>>,
    State(state): State<HttpState>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| {
        let hung_up = async move { watch.hung_up().await };
        run_terminal_session(socket, hung_up, state.node, auth.operator, arrived.remote)
    })
}

/// Run a WebSocket terminal session.
///
/// Bridges the socket to one end of a circuit until either side closes.
async fn run_terminal_session(
    socket: axum::extract::ws::WebSocket,
    hung_up: impl Future<Output = ()>,
    node: Node,
    operator: station::Callsign,
    browser: SocketAddr,
) {
    log::info!("WS terminal: session opened by {operator}");
    let (ours, theirs) = urf::circuit::pair(CIRCUIT_QUEUE);
    let running =
        node.server.run(session::node(&node.ubbnode), sysop(operator, browser), TERMINAL, theirs);
    tokio::join!(running, super::ws_io::ws_bridge(socket, ours, hung_up));
    log::info!("WS terminal: session closed");
}

const TERMINAL_CSS: &str = "\
* { margin: 0; padding: 0; box-sizing: border-box; }\
html, body { height: 100%; background: #000; color: #0f0; font-family: monospace; font-size: 14px; }\
#container { display: flex; flex-direction: column; height: 100%; padding: 4px; }\
#output { flex: 1; overflow-y: auto; white-space: pre-wrap; word-wrap: break-word; padding: 4px; }\
#input-row { display: flex; padding: 4px; border-top: 1px solid #333; }\
#cmd { flex: 1; background: #111; color: #0f0; border: 1px solid #333; padding: 4px; \
font-family: monospace; font-size: 14px; outline: none; }\
#cmd:focus { border-color: #0f0; }\
#status, #settings { color: #666; padding: 2px 4px; font-size: 12px; }";

/// Generate the terminal client HTML page.
fn client_html(node_id: &station::Id, mail: &charset::Charset) -> maud::Html {
    let mail = mail.as_str();
    let js = client_js();
    html! {
        (maud::DOCTYPE)
        html {
            head {
                title { (node_id) " - Web Terminal" }
                style { (Html::from_already_escaped_const(TERMINAL_CSS)) }
            }
            body {
                div id="container" {
                    div id="output" {}
                    div id="input-row" {
                        input type="text" id="cmd" autocomplete="off" autofocus
                            placeholder="Type a command..." {}
                    }
                    div id="settings" {
                        label for="charset" { "Character set: " }
                        select id="charset" autocomplete="off" {
                            option { "utf-8" }
                            @if !mail.eq_ignore_ascii_case("utf-8") { option { (mail) } }
                        }
                    }
                    div id="status" { "Connecting..." }
                }
                script { (Html::from_already_escaped_const(js)) }
            }
        }
    }
}

/// Generate the terminal client JavaScript.
///
/// Handles: WebSocket connection, output display, command input,
/// command history (up/down), auto-scroll with pause-on-scroll-up,
/// multi-line paste splitting, and disconnect indication.
fn client_js() -> &'static str {
    r"(function() {
    const output = document.getElementById('output');
    const input = document.getElementById('cmd');
    const status = document.getElementById('status');
    const charset = document.getElementById('charset');

    function canDecode(name) {
        try {
            new TextDecoder(name);
            return true;
        } catch (e) {
            return false;
        }
    }
    for (const option of Array.from(charset.options)) {
        if (!canDecode(option.value)) option.remove();
    }

    let decoder = new TextDecoder(charset.value);
    charset.addEventListener('change', function() {
        decoder = new TextDecoder(charset.value);
        input.focus();
    });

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
    ws.binaryType = 'arraybuffer';

    ws.onopen = function() {
        status.textContent = 'Connected';
        status.style.color = '#0a0';
        input.focus();
    };

    ws.onmessage = function(e) {
        appendOutput(decoder.decode(e.data, { stream: true }));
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

    const INTERRUPT = new Uint8Array([0x03]);

    function isCtrlC(e) {
        return e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && e.key.toLowerCase() === 'c';
    }

    function hasSelection() {
        return input.selectionStart !== input.selectionEnd || !document.getSelection().isCollapsed;
    }

    // Input handling
    input.addEventListener('keydown', function(e) {
        if (isCtrlC(e) && !hasSelection()) {
            e.preventDefault();
            if (ws.readyState === WebSocket.OPEN) {
                ws.send(INTERRUPT);
            }
        } else if (e.key === 'Enter') {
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
})();"
}

#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_html_contains_websocket_elements() {
        let markup = client_html(&urf::station::testing::id("N7LEM"), &charset::Charset::default())
            .into_string();
        assert!(markup.contains("N7LEM - Web Terminal"), "title should contain node ID");
        assert!(markup.contains("id=\"output\""), "should have output div");
        assert!(markup.contains("id=\"cmd\""), "should have command input");
        assert!(markup.contains("id=\"status\""), "should have status indicator");
        assert!(markup.contains("new WebSocket"), "should contain WS connection JS");
        assert!(markup.contains("Connecting..."), "should show initial status");
    }

    #[test]
    fn the_page_offers_utf_8_and_the_character_set_of_mail_from_the_air() {
        let page = |charset: &str| {
            let charset = charset.parse().unwrap();
            client_html(&urf::station::testing::id("N7LEM"), &charset).into_string()
        };
        let latin_1 = page("iso-8859-1");
        assert!(
            latin_1.contains(
                "<select id=\"charset\" autocomplete=\"off\"><option>utf-8</option><option>iso-8859-1</option></select>"
            ),
            "{latin_1}"
        );
        let utf_8 = page("UTF-8");
        assert!(
            utf_8.contains(
                "<select id=\"charset\" autocomplete=\"off\"><option>utf-8</option></select>"
            ),
            "{utf_8}"
        );
    }

    #[test]
    fn terminal_js_decodes_binary_output_in_the_chosen_character_set() {
        let js = client_js();
        assert!(js.contains("ws.binaryType = 'arraybuffer';"));
        assert!(js.contains("new TextDecoder(charset.value)"));
        assert!(js.contains("decoder.decode(e.data, { stream: true })"));
    }

    #[test]
    fn the_page_sends_ctrl_c_as_the_interrupt_unless_text_is_selected() {
        let page = client_html(&urf::station::testing::id("N7LEM"), &charset::Charset::default())
            .into_string();
        assert!(page.contains("const INTERRUPT = new Uint8Array([0x03]);"), "{page}");
        assert!(page.contains("if (isCtrlC(e) && !hasSelection()) {"), "{page}");
        assert!(page.contains("ws.send(INTERRUPT);"), "{page}");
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
