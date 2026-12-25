// SPDX-License-Identifier: ISC

//! WebSocket bridging task for the TTY layer.
//!
//! Design: [http-terminal](/docs/webd/design/http-terminal.md)
//!
//! [`ws_bridge`] passes data between a WebSocket and the session's circuit
//! in both directions.  In what the browser sends as text it converts `\n`
//! to `\r` for the line discipline.

use axum::extract::ws::{Message, WebSocket};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};

use urf::circuit::Circuit;
use urf::types::circuit::Received;

pub(crate) async fn ws_bridge(ws: WebSocket, circuit: Circuit) {
    let (mut ws_writer, mut ws_reader) = ws.split();
    let (sender, mut reader) = circuit.split();

    loop {
        tokio::select! {
            biased;

            received = reader.recv() => {
                let data = match received {
                    Ok(Received::Data(data)) => data,
                    Ok(Received::Terminal(_) | Received::Reset(_) | Received::Lost(_)) => continue,
                    Ok(Received::Closed(_)) | Err(_) => break,
                };
                let text = String::from_utf8_lossy(&data).into_owned();
                if ws_writer.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }

            msg = ws_reader.next() => {
                let data = match msg {
                    Some(Ok(Message::Text(text))) => {
                        let mut data: Vec<u8> = text
                            .bytes()
                            .map(|b| if b == b'\n' { b'\r' } else { b })
                            .collect();
                        if !data.ends_with(b"\r") {
                            data.push(b'\r');
                        }
                        data
                    }
                    Some(Ok(Message::Binary(data))) => data.to_vec(),
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => {
                        log::debug!("WebSocket recv error: {e}");
                        break;
                    }
                };
                if sender.send(Bytes::from(data)).await.is_err() {
                    break;
                }
            }
        }
    }
    sender.disconnect();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_message_with_no_line_end_is_a_line() {
        assert_eq!(typed("NODES".into()), "NODES\r");
        assert_eq!(typed("".into()), "\r");
        assert_eq!(typed("a\nb".into()), "a\nb\r");
    }

    #[test]
    fn a_text_message_that_ends_in_cr_is_passed_as_it_is() {
        assert_eq!(typed("a\r".into()), "a\r");
        assert_eq!(typed("a\r\nb\r".into()), "a\r\nb\r");
    }

    #[test]
    fn a_text_message_that_ends_in_lf_is_passed_as_it_is() {
        assert_eq!(typed("a\n".into()), "a\n");
        assert_eq!(typed("a\r\n".into()), "a\r\n");
        assert_eq!(typed("a\n\n".into()), "a\n\n");
    }
}
