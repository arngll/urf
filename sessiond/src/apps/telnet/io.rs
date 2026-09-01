// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Telnet transport handle and bridging task for the TTY layer.
//!
//! [`TelnetNetworkHandle`] implements [`tty::NetworkHandle`](crate::apps::tty::NetworkHandle),
//! writing TTY output back to the telnet client via a channel to the
//! bridging task.  [`telnet_bridge`] reads `TelnetEvent`s from the
//! telnet codec, feeds user-data bytes into the TTY's feed channel,
//! handles IAC negotiation, and relays write requests from the TTY
//! to the framed writer.

use bytes::Bytes;
use futures_util::sink::SinkExt;
use futures_util::{FutureExt, Stream, StreamExt};
use nectar::event::TelnetEvent;
use nectar::option::TelnetOption;
use tokio::sync::mpsc;

use crate::apps::tty;

/// TTY network handle for telnet connections.
///
/// Sends output bytes to the bridging task, which relays them
/// through the telnet framed writer to the client.
pub struct TelnetNetworkHandle {
    write_tx: mpsc::Sender<Bytes>,
}

impl TelnetNetworkHandle {
    pub fn new(write_tx: mpsc::Sender<Bytes>) -> Self {
        Self { write_tx }
    }
}

impl tty::NetworkHandle for TelnetNetworkHandle {
    async fn write(&mut self, data: &[u8]) {
        let _ = self.write_tx.send(Bytes::copy_from_slice(data)).await;
    }

    async fn flush(&mut self) {
        // Writes are relayed immediately by the bridging task.
    }

    fn set_raw(&mut self, _raw: bool) {
        // Telnet doesn't need transport-level mode switching.
        // The TTY handles echo suppression internally.
    }
}

/// Bridge between the telnet codec and the TTY task.
///
/// Runs as a tokio task for the lifetime of the post-login session.
/// Reads `TelnetEvent`s from the framed reader, batching consecutive
/// `Character` events into a single `Bytes` chunk for the TTY.
/// Handles IAC negotiation (DO/DONT/WILL) locally.  Relays write
/// requests from the TTY through the framed writer to the client.
///
/// Exits when any channel closes or the telnet stream disconnects,
/// which triggers TTY and session shutdown via channel closure.
pub(super) async fn telnet_bridge<R, W>(
    mut reader: R,
    mut writer: W,
    feed_tx: mpsc::Sender<Bytes>,
    mut write_rx: mpsc::Receiver<Bytes>,
) where
    R: Stream<Item = Result<TelnetEvent, nectar::error::TelnetError>> + Unpin + Send,
    W: futures_util::Sink<TelnetEvent, Error = nectar::error::TelnetError> + Unpin + Send,
{
    loop {
        tokio::select! {
            biased;

            // Prioritize writes (echo, output) over reads.
            msg = write_rx.recv() => {
                let Some(data) = msg else { break };
                // Lossy: nectar's RawMessage takes String.  TTY output
                // is overwhelmingly ASCII text; non-UTF-8 bytes (rare)
                // get replacement characters.
                let text = String::from_utf8_lossy(&data).into_owned();
                if writer.send(TelnetEvent::RawMessage(text)).await.is_err() {
                    break;
                }
            }

            event = reader.next() => {
                let Some(Ok(event)) = event else { break };
                match event {
                    TelnetEvent::Character(ch) => {
                        // Batch consecutive characters to reduce
                        // per-byte channel overhead.
                        let mut batch = vec![ch];
                        loop {
                            match reader.next().now_or_never() {
                                Some(Some(Ok(TelnetEvent::Character(ch)))) => {
                                    batch.push(ch);
                                }
                                Some(Some(Ok(other))) => {
                                    handle_iac(&mut writer, &other).await;
                                    break;
                                }
                                // Pending, error, or EOF — stop batching.
                                _ => break,
                            }
                        }
                        if feed_tx.send(Bytes::from(batch)).await.is_err() {
                            break;
                        }
                    }
                    other => handle_iac(&mut writer, &other).await,
                }
            }
        }
    }
}

/// Handle a telnet IAC negotiation event.
///
/// Accepts DO ECHO and DO SGA (options the server offered during
/// initial negotiation), rejects unsolicited option requests.
async fn handle_iac<W>(writer: &mut W, event: &TelnetEvent)
where
    W: futures_util::Sink<TelnetEvent, Error = nectar::error::TelnetError> + Unpin + Send,
{
    match event {
        TelnetEvent::Do(TelnetOption::Echo) | TelnetEvent::Do(TelnetOption::SuppressGoAhead) => {}
        TelnetEvent::Dont(TelnetOption::Echo) => {
            // Client wants to handle echo itself.  The TTY echo
            // policy is unchanged — a future task can relay this
            // to tty_writer.set_echo(None) if needed.
        }
        TelnetEvent::Do(opt) => {
            let _ = writer.send(TelnetEvent::Wont(*opt)).await;
        }
        TelnetEvent::Will(opt) => {
            let _ = writer.send(TelnetEvent::Dont(*opt)).await;
        }
        _ => {}
    }
}
