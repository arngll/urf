// SPDX-License-Identifier: ISC

//! WebSocket bridging task for the TTY layer.
//!
//! Design: [http-terminal](/docs/webd/design/http-terminal.md)
//!
//! [`ws_bridge`] passes data between a WebSocket and the session's circuit
//! in both directions.  To what the browser sends as text it adds a `\r`
//! for the line discipline, unless the text ends in `\r` or `\n`.

use axum::extract::ws::{Message, Utf8Bytes, WebSocket};
use bytes::Bytes;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use urf::circuit::{Circuit, Input, Sink, Source, Terminal, carry};

pub(crate) async fn ws_bridge(ws: WebSocket, circuit: Circuit, hung_up: impl Future<Output = ()>) {
    let (to, from) = ws.split();
    let typing = Typing { from, line_ends: LineEnds::default() };
    carry(circuit, typing, Page(to), hung_up).await;
}

struct Typing {
    from: SplitStream<WebSocket>,
    line_ends: LineEnds,
}

impl Source for Typing {
    async fn next(&mut self) -> Result<Option<Input>, String> {
        while let Some(message) = self.from.next().await {
            let data = match message.map_err(|e| e.to_string())? {
                Message::Text(text) => self.line_ends.text(text),
                Message::Binary(data) => self.line_ends.binary(data),
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => continue,
            };
            return Ok(Some(Input::Data(data)));
        }
        Ok(None)
    }
}

struct Page(SplitSink<WebSocket, Message>);

impl Sink for Page {
    async fn show(&mut self, data: Bytes) -> Result<(), String> {
        self.0.send(Message::Binary(data)).await.map_err(|e| e.to_string())
    }

    async fn set_terminal(&mut self, _terminal: Terminal) -> Result<(), String> {
        Ok(())
    }

    async fn finish(&mut self) -> Result<(), String> {
        self.0.close().await.map_err(|e| e.to_string())
    }
}

#[derive(Debug, Default)]
struct LineEnds {
    ends_in_added_cr: bool,
}

impl LineEnds {
    fn text(&mut self, text: Utf8Bytes) -> Bytes {
        let rest = if self.ends_in_added_cr { text.trim_start_matches('\n') } else { &text };
        let leading_lfs = text.len() - rest.len();
        let ends_line = text.ends_with(['\r', '\n']);
        self.ends_in_added_cr = !ends_line || rest.is_empty();
        if leading_lfs == 0 && ends_line {
            return text.into();
        }

        let mut data = vec![b'\r'; leading_lfs];
        data.extend_from_slice(rest.as_bytes());
        if !ends_line {
            data.push(b'\r');
        }
        data.into()
    }

    fn binary(&mut self, data: Bytes) -> Bytes {
        if !data.is_empty() {
            self.ends_in_added_cr = false;
        }
        data
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::extract::ws::WebSocketUpgrade;
    use hyper::server::conn::http1;
    use hyper_util::rt::TokioIo;
    use hyper_util::service::TowerToHyperService;
    use tokio::io::DuplexStream;
    use tokio::sync::oneshot;
    use tokio::time::Instant;
    use tokio_tungstenite::tungstenite::Message as Sent;
    use tokio_util::sync::CancellationToken;
    use urf::circuit::{Close, Reason, Received};

    use super::*;

    const WITHIN: Duration = Duration::from_secs(20);

    type Browser = tokio_tungstenite::WebSocketStream<DuplexStream>;

    async fn bridged(
        circuit: Circuit,
        room: usize,
        hung_up: impl Future<Output = ()> + Send + 'static,
    ) -> (Browser, CancellationToken) {
        let bridging = Arc::new(Mutex::new(Some((circuit, hung_up))));
        let over = CancellationToken::new();
        let bridge_over = over.clone();
        let upgrade = move |ws: WebSocketUpgrade| {
            let (circuit, hung_up) = bridging.lock().unwrap().take().unwrap();
            let upgraded = ws.on_upgrade(async move |socket| {
                ws_bridge(socket, circuit, hung_up).await;
                bridge_over.cancel();
            });
            std::future::ready(upgraded)
        };
        let app = axum::Router::new().route("/", axum::routing::get(upgrade));
        let (browser, station) = tokio::io::duplex(room);
        let serving = http1::Builder::new()
            .serve_connection(TokioIo::new(station), TowerToHyperService::new(app))
            .with_upgrades();
        tokio::spawn(serving);
        let (browser, _) =
            tokio_tungstenite::client_async("ws://localhost/", browser).await.unwrap();
        (browser, over)
    }

    #[tokio::test]
    async fn output_reaches_a_browser_that_has_typed_more_than_the_circuit_holds_and_is_flushed() {
        let (ours, mut theirs) = urf::circuit::pair(1);
        let (mut browser, _over) = bridged(ours, 4096, pending()).await;
        for line in ["1", "2", "3", "4"] {
            browser.send(Sent::Text(line.into())).await.unwrap();
        }
        assert_eq!(theirs.recv().await, Received::Data(Bytes::from_static(b"1\r")));
        theirs.send(Bytes::from_static(b"hi")).await.unwrap();
        let (written, flushed) = oneshot::channel();
        theirs.sender().flush(written).await.unwrap();
        let shown = tokio::time::timeout(WITHIN, browser.next()).await.expect("the output");
        assert_eq!(shown.unwrap().unwrap(), Sent::Binary("hi".into()));
        let flushed = tokio::time::timeout(WITHIN, flushed).await.expect("an answer");
        assert_eq!(flushed, Ok(()));
        for line in ["2\r", "3\r", "4\r"] {
            assert_eq!(theirs.recv().await, Received::Data(line.into()));
        }
    }

    #[tokio::test]
    async fn output_reaches_the_browser_as_the_octets_that_the_session_wrote() {
        let (ours, theirs) = urf::circuit::pair(4);
        let (mut browser, _over) = bridged(ours, 4096, pending()).await;
        for written in [&b"Tr\xE8s bien\n"[..], b"Tr\xC3", b"\xA8s bien\n"] {
            theirs.send(Bytes::from_static(written)).await.unwrap();
            let shown = tokio::time::timeout(WITHIN, browser.next()).await.expect("the output");
            assert_eq!(shown.unwrap().unwrap(), Sent::Binary(Bytes::from_static(written)));
        }
    }

    #[tokio::test]
    async fn a_key_sent_as_a_binary_message_reaches_the_circuit_with_nothing_added() {
        let (ours, mut theirs) = urf::circuit::pair(4);
        let (mut browser, _over) = bridged(ours, 4096, pending()).await;
        browser.send(Sent::Text("sleep 60".into())).await.unwrap();
        browser.send(Sent::Binary(Bytes::from_static(&[0x03]))).await.unwrap();
        browser.send(Sent::Text("ls".into())).await.unwrap();
        for expected in [&b"sleep 60\r"[..], &[0x03], b"ls\r"] {
            assert_eq!(theirs.recv().await, Received::Data(Bytes::from_static(expected)));
        }
    }

    #[tokio::test]
    async fn a_browser_is_told_that_its_websocket_closes_when_the_session_ends() {
        let (ours, theirs) = urf::circuit::pair(4);
        let (mut browser, over) = bridged(ours, 4096, pending()).await;
        theirs.send(Bytes::from_static(b"73")).await.unwrap();
        drop(theirs);
        for expected in [Sent::Binary("73".into()), Sent::Close(None)] {
            let shown = tokio::time::timeout(WITHIN, browser.next()).await.expect("a message");
            assert_eq!(shown.unwrap().unwrap(), expected);
        }
        over.cancelled().await;
    }

    #[tokio::test]
    async fn a_browser_closing_its_websocket_ends_its_circuit_as_normal() {
        let (ours, mut theirs) = urf::circuit::pair(4);
        let (mut browser, over) = bridged(ours, 4096, pending()).await;
        browser.close(None).await.unwrap();
        assert_eq!(theirs.recv().await, Received::Closed(Close::normal()));
        over.cancelled().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_browser_that_takes_nothing_is_given_up_a_minute_after_the_circuit_closes() {
        const ROOM: usize = 4096;
        let (ours, theirs) = urf::circuit::pair(4);
        let (_browser, over) = bridged(ours, ROOM, pending()).await;
        theirs.send(Bytes::from(vec![b'7'; 2 * ROOM])).await.unwrap();
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert!(!over.is_cancelled());
        let closed = Instant::now();
        drop(theirs);
        let ended = tokio::time::timeout(Duration::from_secs(600), over.cancelled()).await;
        ended.expect("the browser is given up");
        assert_eq!(closed.elapsed().as_secs(), 60);
    }

    const UNCLOSED: &str = "WebSocket protocol error: Connection reset without closing handshake";
    const LINES: [&str; 4] = ["1\r", "2\r", "3\r", "4\r"];

    struct TypedAhead {
        browser: Browser,
        circuit: Circuit,
        hangs_up: CancellationToken,
        over: CancellationToken,
    }

    async fn typed_ahead_of_a_program_that_reads_nothing() -> TypedAhead {
        let (ours, circuit) = urf::circuit::pair(1);
        let hangs_up = CancellationToken::new();
        let hung_up = hangs_up.clone().cancelled_owned();
        let (mut browser, over) = bridged(ours, 4096, hung_up).await;
        for line in LINES {
            browser.send(Sent::Text(line.into())).await.unwrap();
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert!(!over.is_cancelled());
        TypedAhead { browser, circuit, hangs_up, over }
    }

    async fn is_given_up_after_a_minute(over: &CancellationToken) {
        let began = Instant::now();
        let ended = tokio::time::timeout(Duration::from_secs(600), over.cancelled()).await;
        ended.expect("the browser is given up");
        assert_eq!(began.elapsed().as_secs(), 60);
    }

    async fn reads_every_line_and_a_link_failure(circuit: &mut Circuit, detail: &str) {
        for line in LINES {
            assert_eq!(circuit.recv().await, Received::Data(line.into()));
        }
        let close = Close { reason: Reason::LinkFailure, detail: detail.to_owned() };
        assert_eq!(circuit.recv().await, Received::Closed(close));
    }

    #[tokio::test(start_paused = true)]
    async fn a_browser_hanging_up_behind_unread_typing_ends_its_circuit_after_a_minute() {
        let TypedAhead { browser, mut circuit, hangs_up, over } =
            typed_ahead_of_a_program_that_reads_nothing().await;
        drop(browser);
        hangs_up.cancel();
        is_given_up_after_a_minute(&over).await;
        assert_eq!(circuit.recv().await, Received::Data(LINES[0].into()));
        assert_eq!(circuit.recv().await, Received::Closed(Close::normal()));
    }

    #[tokio::test(start_paused = true)]
    async fn typing_before_a_hangup_reaches_a_program_that_reads_within_the_minute() {
        let TypedAhead { browser, mut circuit, hangs_up, over: _over } =
            typed_ahead_of_a_program_that_reads_nothing().await;
        drop(browser);
        hangs_up.cancel();
        tokio::time::sleep(Duration::from_secs(50)).await;
        reads_every_line_and_a_link_failure(&mut circuit, UNCLOSED).await;
    }

    #[tokio::test(start_paused = true)]
    async fn typing_reaches_a_program_whose_output_can_no_longer_be_written() {
        let TypedAhead { browser, mut circuit, hangs_up: _never, over: _over } =
            typed_ahead_of_a_program_that_reads_nothing().await;
        drop(browser);
        for _ in 0..3 {
            circuit.send(Bytes::from_static(b"hi")).await.unwrap();
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        reads_every_line_and_a_link_failure(&mut circuit, "IO error: broken pipe").await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_browser_that_output_cannot_be_written_to_has_hung_up() {
        let TypedAhead { browser, circuit, hangs_up: _never, over } =
            typed_ahead_of_a_program_that_reads_nothing().await;
        drop(browser);
        circuit.send(Bytes::from_static(b"hi")).await.unwrap();
        is_given_up_after_a_minute(&over).await;
    }

    #[test]
    fn a_text_message_with_no_line_end_is_a_line() {
        assert_eq!(LineEnds::default().text("NODES".into()), "NODES\r");
        assert_eq!(LineEnds::default().text("".into()), "\r");
        assert_eq!(LineEnds::default().text("a\nb".into()), "a\nb\r");
    }

    #[test]
    fn a_text_message_that_ends_in_cr_is_passed_as_it_is() {
        assert_eq!(LineEnds::default().text("a\r".into()), "a\r");
        assert_eq!(LineEnds::default().text("a\r\nb\r".into()), "a\r\nb\r");
    }

    #[test]
    fn a_text_message_that_ends_in_lf_is_passed_as_it_is() {
        assert_eq!(LineEnds::default().text("a\n".into()), "a\n");
        assert_eq!(LineEnds::default().text("a\r\n".into()), "a\r\n");
        assert_eq!(LineEnds::default().text("a\n\n".into()), "a\n\n");
        assert_eq!(LineEnds::default().text("\n".into()), "\n");
    }

    #[test]
    fn each_lf_straight_after_a_cr_the_bridge_added_is_passed_on_as_cr() {
        let mut input = LineEnds::default();
        assert_eq!(input.text("a".into()), "a\r");
        assert_eq!(input.text("\n".into()), "\r");
        assert_eq!(input.text("\n\n".into()), "\r\r");
        assert_eq!(input.text("\nb\nc".into()), "\rb\nc\r");
        assert_eq!(input.text("\n\r\n".into()), "\r\r\n");
        assert_eq!(input.text("\n".into()), "\n");
    }

    #[test]
    fn an_lf_straight_after_a_cr_the_client_sent_is_passed_as_it_is() {
        let mut input = LineEnds::default();
        assert_eq!(input.text("a\r".into()), "a\r");
        assert_eq!(input.text("\nb".into()), "\nb\r");
    }

    #[test]
    fn a_binary_message_is_passed_as_it_is_and_an_lf_after_it_is_too() {
        let mut input = LineEnds::default();
        assert_eq!(input.text("a".into()), "a\r");
        assert_eq!(input.binary("\nb".into()), "\nb");
        assert_eq!(input.text("\n".into()), "\n");
    }

    #[test]
    fn an_empty_binary_message_does_not_come_between_an_added_cr_and_an_lf() {
        let mut input = LineEnds::default();
        assert_eq!(input.text("a".into()), "a\r");
        assert_eq!(input.binary("".into()), "");
        assert_eq!(input.text("\n".into()), "\r");
    }
}
