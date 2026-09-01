// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! WebSocket transport handle and bridging task for the TTY layer.
//!
//! Design: [http-terminal](/docs/design/http-terminal.md)
//!
//! [`WsNetworkHandle`] implements [`tty::NetworkHandle`](crate::apps::tty::NetworkHandle),
//! sending TTY output back through the WebSocket as text messages.
//! [`ws_bridge`] reads WebSocket messages and feeds user input into
//! the TTY's feed channel, converting browser `\n` to `\r` for the
//! TTY's line discipline.

use axum::extract::ws::{Message, WebSocket};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;

use crate::apps::tty;

/// TTY network handle for WebSocket connections.
///
/// Sends output bytes to the bridging task, which relays them
/// through the WebSocket as text messages.
pub(crate) struct WsNetworkHandle {
    write_tx: mpsc::Sender<Bytes>,
}

impl WsNetworkHandle {
    pub fn new(write_tx: mpsc::Sender<Bytes>) -> Self {
        Self { write_tx }
    }
}

impl tty::NetworkHandle for WsNetworkHandle {
    async fn write(&mut self, data: &[u8]) {
        let _ = self.write_tx.send(Bytes::copy_from_slice(data)).await;
    }

    async fn flush(&mut self) {
        // Writes are relayed immediately by the bridging task.
    }

    fn set_raw(&mut self, _raw: bool) {
        // Browser handles terminal mode.
    }
}

/// Bridge between the WebSocket and the TTY task.
///
/// Reads WebSocket messages, converting text `\n` to `\r` for the
/// TTY's line discipline.  Relays TTY output as WebSocket text
/// messages.  Exits on WebSocket close or channel closure.
pub(crate) async fn ws_bridge(
    ws: WebSocket,
    feed_tx: mpsc::Sender<Bytes>,
    mut write_rx: mpsc::Receiver<Bytes>,
) {
    let (mut ws_writer, mut ws_reader) = ws.split();

    loop {
        tokio::select! {
            biased;

            // Prioritize writes (output) over reads.
            msg = write_rx.recv() => {
                let Some(data) = msg else { break };
                // Lossy: WebSocket Text frames are defined as UTF-8.
                // TTY output is overwhelmingly ASCII; non-UTF-8 bytes
                // (rare) get replacement characters.
                let text = String::from_utf8_lossy(&data).into_owned();
                if ws_writer.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }

            msg = ws_reader.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        // Convert any \n to \r (TTY line discipline uses CR),
                        // then ensure the message ends with CR — the browser's
                        // <input> strips the line terminator, so each Text
                        // message is a complete line without one.
                        let mut data: Vec<u8> = text
                            .bytes()
                            .map(|b| if b == b'\n' { b'\r' } else { b })
                            .collect();
                        if !data.ends_with(b"\r") {
                            data.push(b'\r');
                        }
                        if feed_tx.send(Bytes::from(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Binary(data))) => {
                        if feed_tx.send(Bytes::from(data.to_vec())).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {} // Ping, Pong
                    Some(Err(e)) => {
                        log::debug!("WebSocket recv error: {e}");
                        break;
                    }
                }
            }
        }
    }
}
