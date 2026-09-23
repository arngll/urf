// SPDX-License-Identifier: MIT

use super::*;

use std::sync::{Arc, Mutex};

/// Test network handle that records all writes.
struct MockNetwork {
    writes: Arc<Mutex<Vec<Vec<u8>>>>,
    mode: Arc<Mutex<Mode>>,
}

type MockWrites = Arc<Mutex<Vec<Vec<u8>>>>;

impl MockNetwork {
    fn new() -> (Self, MockWrites, Arc<Mutex<Mode>>) {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let mode = Arc::new(Mutex::new(Mode::Cooked));
        (Self { writes: Arc::clone(&writes), mode: Arc::clone(&mode) }, writes, mode)
    }
}

impl NetworkHandle for MockNetwork {
    async fn write(&mut self, data: &[u8]) {
        self.writes.lock().unwrap().push(data.to_vec());
    }
    async fn flush(&mut self) {}
    fn set_mode(&mut self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }
}

/// Collect all written bytes into a single Vec.
fn all_writes(writes: &Arc<Mutex<Vec<Vec<u8>>>>) -> Vec<u8> {
    writes.lock().unwrap().iter().flatten().copied().collect()
}

#[tokio::test]
async fn cooked_simple_line() {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();

    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"hello"),
        Read::Raw(_) => panic!("expected Line"),
    }

    // Character echo: "hello" + CRLF (configured line ending).
    assert_eq!(all_writes(&writes), b"hello\r\n");
}

#[tokio::test]
async fn cooked_backspace() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    feed_tx.send(Bytes::from_static(b"hellp\x08o\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();

    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"hello"),
        Read::Raw(_) => panic!("expected Line"),
    }
}

#[tokio::test]
async fn cooked_ctrl_u() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    feed_tx.send(Bytes::from_static(b"junk\x15nodes\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();

    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"nodes"),
        Read::Raw(_) => panic!("expected Line"),
    }
}

#[tokio::test]
async fn cooked_multi_chunk_line() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    // Line split across two chunks (e.g., two radio packets).
    feed_tx.send(Bytes::from_static(b"hel")).await.unwrap();
    feed_tx.send(Bytes::from_static(b"lo\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();

    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"hello"),
        Read::Raw(_) => panic!("expected Line"),
    }
}

#[tokio::test]
async fn raw_read() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Raw }, net);

    feed_tx.send(Bytes::from_static(b"\x01\x02\x03")).await.unwrap();
    let result = reader.read(4096).await.unwrap();

    match result {
        Read::Raw(bytes) => assert_eq!(&bytes[..], b"\x01\x02\x03"),
        Read::Line(_) => panic!("expected Raw"),
    }
}

#[tokio::test]
async fn raw_read_max_size() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Raw }, net);

    feed_tx.send(Bytes::from_static(b"abcdefgh")).await.unwrap();
    // Read only 3 bytes.
    let result = reader.read(3).await.unwrap();
    match result {
        Read::Raw(bytes) => assert_eq!(&bytes[..], b"abc"),
        Read::Line(_) => panic!("expected Raw"),
    }

    // The remaining 5 bytes are in raw_pending.
    let result = reader.read(10).await.unwrap();
    match result {
        Read::Raw(bytes) => assert_eq!(&bytes[..], b"defgh"),
        Read::Line(_) => panic!("expected Raw"),
    }
}

#[tokio::test]
async fn line_echo_mode() {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config { echo: Some(EchoPolicy::Line), line_ending: LineEnding::Cr, mode: Mode::Cooked },
        net,
    );

    feed_tx.send(Bytes::from_static(b"nodes\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();

    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"nodes"),
        Read::Raw(_) => panic!("expected Line"),
    }

    // Line echo: "nodes" + CR (transport convention).
    assert_eq!(all_writes(&writes), b"nodes\r");
}

#[tokio::test]
async fn no_echo_mode() {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    feed_tx.send(Bytes::from_static(b"secret\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();

    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"secret"),
        Read::Raw(_) => panic!("expected Line"),
    }

    // No echo.
    let w = writes.lock().unwrap();
    assert!(w.is_empty());
}

#[tokio::test]
async fn write_str_converts_line_endings() {
    let (net, writes, _mode) = MockNetwork::new();
    let (_reader, writer, _feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    writer.write_str("hello\nworld\n").await.unwrap();
    // Let the task process.
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    assert_eq!(all_writes(&writes), b"hello\r\nworld\r\n");
}

#[tokio::test]
async fn cooked_to_raw_drains_line_buf() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Raw }, net);

    // In raw mode, data comes from channel directly.
    feed_tx.send(Bytes::from_static(b"partial")).await.unwrap();
    let result = reader.read(4096).await.unwrap();
    match result {
        Read::Raw(bytes) => assert_eq!(&bytes[..], b"partial"),
        Read::Line(_) => panic!("expected Raw"),
    }
}

#[tokio::test]
async fn nul_and_lf_stripped() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    feed_tx.send(Bytes::from_static(b"a\x00b\nc\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();

    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"abc"),
        Read::Raw(_) => panic!("expected Line"),
    }
}

#[tokio::test]
async fn line_too_long() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    // Send 24 bytes, read with max_size 10.
    feed_tx.send(Bytes::from_static(b"this line is way too long")).await.unwrap();
    let result = reader.read(10).await;

    assert!(matches!(result, Err(Error::LineTooLong)));
}

#[tokio::test]
async fn escape_sequences_pass_through() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    // Escape sequences (arrow keys) are just bytes — they
    // pass through and accumulate.  ^U clears them all.
    feed_tx.send(Bytes::from_static(b"info\x1b[A\x15nodes\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();

    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"nodes"),
        Read::Raw(_) => panic!("expected Line"),
    }
}

#[tokio::test]
async fn inline_write_during_read() {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    // Start a read in a background task.
    let read_handle = tokio::spawn(async move { reader.read(4096).await });

    // Yield to let the read start.
    tokio::task::yield_now().await;

    // Writer is independent — can send while read is pending.
    writer.write_str("prompt> ").await.unwrap();

    // Now complete the read by feeding data.
    feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();

    let result = read_handle.await.unwrap().unwrap();
    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"hello"),
        Read::Raw(_) => panic!("expected Line"),
    }

    // The prompt was written to the network.
    let w = all_writes(&writes);
    assert!(w.starts_with(b"prompt> "));
}

#[tokio::test]
async fn inline_write_during_raw_read() {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Raw }, net);

    // Start a raw read in a background task.
    let read_handle = tokio::spawn(async move { reader.read(4096).await });

    // Yield to let the read start.
    tokio::task::yield_now().await;

    // Write during raw read — should work now.
    writer.write(Bytes::from_static(b"\x06")).await.unwrap();

    // Complete the read.
    feed_tx.send(Bytes::from_static(b"\x01\x02")).await.unwrap();

    let result = read_handle.await.unwrap().unwrap();
    match result {
        Read::Raw(bytes) => assert_eq!(&bytes[..], b"\x01\x02"),
        Read::Line(_) => panic!("expected Raw"),
    }

    // The inline write reached the network.
    let w = all_writes(&writes);
    assert_eq!(&w, b"\x06");
}

#[tokio::test]
async fn mode_switch_notifies_network() {
    let (net, _writes, mode_seen) = MockNetwork::new();
    let (_reader, writer, _feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    assert_eq!(*mode_seen.lock().unwrap(), Mode::Cooked);
    writer.set_mode(Mode::Raw).await.unwrap();
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    assert_eq!(*mode_seen.lock().unwrap(), Mode::Raw);
}

#[tokio::test]
async fn cr_echo_uses_configured_line_ending() {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::Cr,
            mode: Mode::Cooked,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"ok\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();
    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"ok"),
        Read::Raw(_) => panic!("expected Line"),
    }

    // CR echo should be bare CR (radio convention), not CRLF.
    assert_eq!(all_writes(&writes), b"ok\r");
}

#[tokio::test]
async fn extract_line_preserves_trailing_whitespace() {
    let mut buf = b"hello \t\nmore".to_vec();
    let line = extract_line(&mut buf).unwrap();
    // Trailing whitespace is content, not trimmed.
    assert_eq!(&line, b"hello \t");
    assert_eq!(&buf, b"more");
}

#[tokio::test]
async fn raw_overflow_separate_from_line_buf() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Raw }, net);

    // Send 8 bytes, read only 3 — rest goes to raw_pending.
    feed_tx.send(Bytes::from_static(b"abcdefgh")).await.unwrap();
    let result = reader.read(3).await.unwrap();
    match result {
        Read::Raw(bytes) => assert_eq!(&bytes[..], b"abc"),
        Read::Line(_) => panic!("expected Raw"),
    }

    // Switch to cooked. The 5 raw_pending bytes should be
    // drained as raw before the mode takes effect for reads.
    // But actually — raw_pending is only drained in raw reads.
    // After switching to cooked, the next read is cooked, and
    // raw_pending is not consulted.  This is correct: the mode
    // switch means the session is done with raw data.  Any
    // leftover raw_pending is stale.
    //
    // For this test, read the remaining raw bytes first.
    let result = reader.read(10).await.unwrap();
    match result {
        Read::Raw(bytes) => assert_eq!(&bytes[..], b"defgh"),
        Read::Line(_) => panic!("expected Raw"),
    }

    // Now switch to cooked and verify clean state.
    writer.set_mode(Mode::Cooked).await.unwrap();
    tokio::task::yield_now().await;

    feed_tx.send(Bytes::from_static(b"test\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();
    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"test"),
        Read::Raw(_) => panic!("expected Line"),
    }
}

#[test]
fn visual_width_plain() {
    assert_eq!(visual_width(b"hello"), 5);
}

#[test]
fn visual_width_tab_at_zero() {
    assert_eq!(visual_width(b"\t"), 8);
}

#[test]
fn visual_width_tab_after_text() {
    assert_eq!(visual_width(b"ab\t"), 8);
}

#[test]
fn visual_width_tab_at_boundary() {
    assert_eq!(visual_width(b"12345678\t"), 16);
}

#[test]
fn visual_width_multibyte_utf8() {
    // U+00E9 "e with accent" is 2 bytes in UTF-8 but 1 column wide.
    assert_eq!(visual_width("caf\u{00E9}".as_bytes()), 4);
}

#[test]
fn visual_width_cjk_wide() {
    // U+4E16 "world" (CJK) is 3 bytes in UTF-8 but 2 columns wide.
    assert_eq!(visual_width("\u{4E16}".as_bytes()), 2);
}

#[test]
fn visual_width_mixed_ascii_and_utf8() {
    // "hi" (2 cols) + U+4E16 (2 cols) + tab from col 4 -> 8 = 8.
    assert_eq!(visual_width("hi\u{4E16}\t".as_bytes()), 8);
}

#[test]
fn visual_width_invalid_utf8_fallback() {
    // Invalid UTF-8: each byte counts as 1 column.
    assert_eq!(visual_width(&[0xFF, 0xFE, 0x61]), 3);
}

#[test]
fn extract_line_basic() {
    let mut buf = b"hello\nworld".to_vec();
    let line = extract_line(&mut buf).unwrap();
    assert_eq!(&line, b"hello");
    assert_eq!(&buf, b"world");
}

#[test]
fn extract_line_none_when_incomplete() {
    let mut buf = b"partial".to_vec();
    assert!(extract_line(&mut buf).is_none());
}

#[test]
fn process_byte_backspace() {
    let mut buf = b"ab".to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x08, &mut echo, LineEnding::CrLf);
    assert_eq!(&buf, b"a");
    assert_eq!(&echo, b"\x08 \x08");
}

#[test]
fn process_byte_ctrl_u() {
    let mut buf = b"hello".to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x15, &mut echo, LineEnding::CrLf);
    assert!(buf.is_empty());
    assert_eq!(echo.len(), 15); // 5 chars × 3 bytes each
}

#[test]
fn process_byte_cr_appends_newline() {
    let mut buf = b"line".to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x0D, &mut echo, LineEnding::CrLf);
    assert_eq!(&buf, b"line\n");
    assert_eq!(&echo, b"\r\n");
}

#[test]
fn process_byte_cr_echo_bare_cr() {
    let mut buf = b"line".to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x0D, &mut echo, LineEnding::Cr);
    assert_eq!(&buf, b"line\n");
    assert_eq!(&echo, b"\r");
}

#[test]
fn process_byte_tab_echo() {
    let mut buf = b"ab".to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x09, &mut echo, LineEnding::CrLf);
    assert_eq!(&buf, b"ab\t");
    // "ab" is column 2, next tab stop is 8 → 6 spaces.
    assert_eq!(echo.len(), 6);
    assert!(echo.iter().all(|&b| b == b' '));
}

#[test]
fn convert_line_endings_crlf() {
    let out = convert_line_endings(b"a\nb\n", Mode::Cooked, LineEnding::CrLf);
    assert_eq!(&*out, b"a\r\nb\r\n");
}

#[test]
fn convert_line_endings_cr() {
    let out = convert_line_endings(b"a\nb\n", Mode::Cooked, LineEnding::Cr);
    assert_eq!(&*out, b"a\rb\r");
}

#[test]
fn convert_line_endings_lf_borrows() {
    let data = b"a\nb\n";
    let out = convert_line_endings(data, Mode::Cooked, LineEnding::Lf);
    assert!(matches!(out, Cow::Borrowed(_)));
    assert_eq!(&*out, b"a\nb\n");
}

#[test]
fn convert_line_endings_raw_mode_borrows() {
    let data = b"a\nb\n";
    let out = convert_line_endings(data, Mode::Raw, LineEnding::CrLf);
    assert!(matches!(out, Cow::Borrowed(_)));
    assert_eq!(&*out, b"a\nb\n");
}

#[test]
fn convert_line_endings_no_lf_borrows() {
    let data = b"no newlines here";
    let out = convert_line_endings(data, Mode::Cooked, LineEnding::CrLf);
    assert!(matches!(out, Cow::Borrowed(_)));
}

/// Bare CR from a remote node must be normalized to CRLF for telnet.
#[test]
fn convert_bare_cr_to_crlf() {
    let out = convert_line_endings(b"a\rb\r", Mode::Cooked, LineEnding::CrLf);
    assert_eq!(&*out, b"a\r\nb\r\n");
}

/// CRLF input should pass through as-is in CrLf mode (no doubling).
#[test]
fn convert_crlf_passthrough() {
    let out = convert_line_endings(b"a\r\nb\r\n", Mode::Cooked, LineEnding::CrLf);
    assert_eq!(&*out, b"a\r\nb\r\n");
}

/// Mixed line endings in a single buffer (from different sources).
#[test]
fn convert_mixed_line_endings_to_crlf() {
    // bare CR, bare LF, CRLF — all should become CRLF.
    let out = convert_line_endings(b"a\rb\nc\r\nd\r", Mode::Cooked, LineEnding::CrLf);
    assert_eq!(&*out, b"a\r\nb\r\nc\r\nd\r\n");
}

/// Bare CR normalized to bare CR in Cr mode (no change needed).
#[test]
fn convert_bare_cr_to_cr() {
    let out = convert_line_endings(b"a\rb\r", Mode::Cooked, LineEnding::Cr);
    assert_eq!(&*out, b"a\rb\r");
}

/// CRLF normalized to bare CR in Cr mode.
#[test]
fn convert_crlf_to_cr() {
    let out = convert_line_endings(b"a\r\nb\r\n", Mode::Cooked, LineEnding::Cr);
    assert_eq!(&*out, b"a\rb\r");
}

/// Bare CR normalized to LF in Lf mode.
#[test]
fn convert_bare_cr_to_lf() {
    let out = convert_line_endings(b"a\rb\r", Mode::Cooked, LineEnding::Lf);
    assert_eq!(&*out, b"a\nb\n");
}

#[tokio::test]
async fn unread_prepends_to_next_read() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    // Read a line, decide to unread it, then read again.
    feed_tx.send(Bytes::from_static(b"first\rsecond\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();
    match &result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"first"),
        Read::Raw(_) => panic!("expected Line"),
    }

    // Unread: push "first" back.
    reader.unread(Bytes::from_static(b"first\n")).await.unwrap();

    // Next read should return the unread data.
    let result = reader.read(4096).await.unwrap();
    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"first"),
        Read::Raw(_) => panic!("expected Line"),
    }

    // Then the remaining "second" from the original feed.
    let result = reader.read(4096).await.unwrap();
    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"second"),
        Read::Raw(_) => panic!("expected Line"),
    }
}

#[tokio::test]
async fn inline_mode_switch_cooked_to_raw() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    // Feed a partial line (no CR) — it will be pulled into
    // line_buf by the cooked read.
    feed_tx.send(Bytes::from_static(b"partial")).await.unwrap();

    // Start a cooked read in a background task.
    let read_handle = tokio::spawn(async move { reader.read(4096).await });

    // Yield to let the read start and pull data from channel.
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    // Switch to raw via writer while read is pending.
    writer.set_mode(Mode::Raw).await.unwrap();

    // The read should re-dispatch as raw and drain line_buf.
    let result = read_handle.await.unwrap().unwrap();
    match result {
        Read::Raw(bytes) => assert_eq!(&bytes[..], b"partial"),
        Read::Line(_) => panic!("expected Raw after mode switch"),
    }
}

#[tokio::test]
async fn raw_pending_cleared_on_mode_switch() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Raw }, net);

    // Send 8 bytes, read only 3 — 5 go to raw_pending.
    feed_tx.send(Bytes::from_static(b"abcdefgh")).await.unwrap();
    let result = reader.read(3).await.unwrap();
    match result {
        Read::Raw(bytes) => assert_eq!(&bytes[..], b"abc"),
        Read::Line(_) => panic!("expected Raw"),
    }

    // Switch to cooked — raw_pending should be cleared.
    writer.set_mode(Mode::Cooked).await.unwrap();
    tokio::task::yield_now().await;

    // Feed a cooked line.
    feed_tx.send(Bytes::from_static(b"test\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();
    match result {
        Read::Line(bytes) => {
            // Should be "test", not "defgh" or "defghtest".
            assert_eq!(&bytes[..], b"test");
        }
        Read::Raw(_) => panic!("expected Line"),
    }
}

// ── Tty adapter tests ─────────────────────────────────────

#[tokio::test]
async fn tty_io_read_line() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (reader, writer, feed_tx) = spawn(
        Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
        },
        net,
    );

    let mut io = Tty::new(reader, writer, Some(EchoPolicy::Character));

    feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();
    let line = io.read_line().await.unwrap();
    assert_eq!(&line[..], b"hello");
}

#[tokio::test]
async fn tty_io_send_converts_line_endings() {
    let (net, writes, _mode) = MockNetwork::new();
    let (reader, writer, _feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    let mut io = Tty::new(reader, writer, None);

    io.send("hello\nworld\n").await.unwrap();
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    assert_eq!(all_writes(&writes), b"hello\r\nworld\r\n");
}

#[tokio::test]
async fn tty_io_send_raw_no_conversion() {
    let (net, writes, _mode) = MockNetwork::new();
    let (reader, writer, _feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    let mut io = Tty::new(reader, writer, None);

    io.send_raw(b"\x01\x02\n\x03").await.unwrap();
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    assert_eq!(all_writes(&writes), b"\x01\x02\n\x03");
}

#[tokio::test]
async fn tty_io_read_raw_bytes() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (reader, writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    let mut io = Tty::new(reader, writer, None);

    feed_tx.send(Bytes::from_static(b"\x01\x02\x03")).await.unwrap();
    let mut buf = [0u8; 10];
    let n = io.read_raw_bytes(&mut buf).await.unwrap();
    assert_eq!(&buf[..n], b"\x01\x02\x03");
}

#[tokio::test]
async fn tty_io_unread_raw() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (reader, writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    let mut io = Tty::new(reader, writer, None);

    // Read raw bytes.
    feed_tx.send(Bytes::from_static(b"\x01\x02")).await.unwrap();
    let mut buf = [0u8; 10];
    let n = io.read_raw_bytes(&mut buf).await.unwrap();
    assert_eq!(&buf[..n], b"\x01\x02");

    // Unread some bytes — they should come back on next raw read.
    io.unread(b"\x03\x04");
    let n = io.read_raw_bytes(&mut buf).await.unwrap();
    assert_eq!(&buf[..n], b"\x03\x04");
}

#[tokio::test]
async fn tty_io_unread_cooked() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (reader, writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    let mut io = Tty::new(reader, writer, None);

    // Read a line.
    feed_tx.send(Bytes::from_static(b"first\rsecond\r")).await.unwrap();
    let line = io.read_line().await.unwrap();
    assert_eq!(line, "first");

    // Unread a complete line (with \n terminator for the TTY).
    io.unread(b"pushed\n");
    let line = io.read_line().await.unwrap();
    assert_eq!(line, "pushed");

    // The original second line should still be available.
    let line = io.read_line().await.unwrap();
    assert_eq!(line, "second");
}

#[tokio::test]
async fn tty_io_echo_save_restore() {
    let (net, writes, _mode) = MockNetwork::new();
    let (reader, writer, feed_tx) = spawn(
        Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
        },
        net,
    );

    let mut io = Tty::new(reader, writer, Some(EchoPolicy::Character));

    // Switch to raw — echo should be suppressed.
    io.set_mode(Mode::Raw);
    feed_tx.send(Bytes::from_static(b"raw")).await.unwrap();
    let mut buf = [0u8; 10];
    let n = io.read_raw_bytes(&mut buf).await.unwrap();
    assert_eq!(&buf[..n], b"raw");

    // No echo in raw mode.
    assert!(writes.lock().unwrap().is_empty());

    // Switch back to cooked — echo should be restored.
    io.set_mode(Mode::Cooked);
    feed_tx.send(Bytes::from_static(b"cooked\r")).await.unwrap();
    let line = io.read_line().await.unwrap();
    assert_eq!(line, "cooked");

    // Character echo active again: "cooked" + CRLF.
    assert_eq!(all_writes(&writes), b"cooked\r\n");
}

#[tokio::test]
async fn tty_io_sends_in_the_mode_the_session_asked_for() {
    let (net, writes, mode_seen) = MockNetwork::new();
    let (reader, writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);
    let mut io = Tty::new(reader, writer, None);

    io.set_mode(Mode::Raw);
    feed_tx.send(Bytes::from_static(b"\x01")).await.unwrap();
    let mut buf = [0u8; 10];
    let _ = io.read_raw_bytes(&mut buf).await.unwrap();
    assert_eq!(*mode_seen.lock().unwrap(), Mode::Raw);
    writes.lock().unwrap().clear();

    // Back to cooked, then written to with no read in between: the
    // line ending is converted, which it is not in raw mode.
    io.set_mode(Mode::Cooked);
    io.send("canceled\n").await.unwrap();
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    assert_eq!(all_writes(&writes), b"canceled\r\n");
    assert_eq!(*mode_seen.lock().unwrap(), Mode::Cooked);
}

#[tokio::test]
async fn tty_io_set_mode_deferred() {
    let (net, _writes, mode_seen) = MockNetwork::new();
    let (reader, writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    let mut io = Tty::new(reader, writer, None);

    // set_mode is sync and deferred — the network handle isn't
    // notified until the next read or write.
    io.set_mode(Mode::Raw);
    assert_eq!(*mode_seen.lock().unwrap(), Mode::Cooked);

    // The read triggers the mode switch.
    feed_tx.send(Bytes::from_static(b"\x01")).await.unwrap();
    let mut buf = [0u8; 10];
    let _ = io.read_raw_bytes(&mut buf).await.unwrap();
    assert_eq!(*mode_seen.lock().unwrap(), Mode::Raw);
}

// ── Cancel-safety tests ────────────────────────────────────

#[tokio::test]
async fn canceled_read_does_not_poison_tty() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    // Simulate tokio::select! canceling a read — exactly what
    // happens in GatewayMode::setup when a Connected event wins
    // the select race against io.read_line().
    tokio::select! {
        biased;
        _ = reader.read(4096) => unreachable!("no data fed"),
        () = tokio::task::yield_now() => {}
    }

    // The TTY task still holds the canceled Cmd::Read.  A
    // subsequent read must succeed, not return Disconnected.
    feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();
    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"hello"),
        Read::Raw(_) => panic!("expected Line"),
    }
}

#[tokio::test]
async fn canceled_read_preserves_partial_input() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) =
        spawn(Config { echo: None, line_ending: LineEnding::CrLf, mode: Mode::Cooked }, net);

    // Feed partial input (no CR) before the read starts.
    feed_tx.send(Bytes::from_static(b"hel")).await.unwrap();

    // Start a read, let it consume the partial data, then cancel.
    tokio::select! {
        biased;
        _ = reader.read(4096) => unreachable!("no CR to complete line"),
        () = tokio::task::yield_now() => {}
    }
    // Yield again to ensure the TTY task processes the data.
    tokio::task::yield_now().await;

    // Complete the line on the next read.
    feed_tx.send(Bytes::from_static(b"lo\r")).await.unwrap();
    let result = reader.read(4096).await.unwrap();
    match result {
        Read::Line(bytes) => assert_eq!(&bytes[..], b"hello"),
        Read::Raw(_) => panic!("expected Line"),
    }
}
