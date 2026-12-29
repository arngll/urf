// SPDX-License-Identifier: ISC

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
    async fn flush(&mut self, done: oneshot::Sender<()>) {
        let _ = done.send(());
    }
    async fn set_mode(&mut self, mode: Mode) {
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
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"hello"))));

    // Character echo: "hello" + CRLF (configured line ending).
    assert_eq!(all_writes(&writes), b"hello\r\n");
}

#[tokio::test]
async fn cooked_backspace() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"hellp\x08o\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"hello"))));
}

#[tokio::test]
async fn cooked_ctrl_u() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"junk\x15nodes\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"nodes"))));
}

#[tokio::test]
async fn cooked_multi_chunk_line() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    // Line split across two chunks (e.g., two radio packets).
    feed_tx.send(Bytes::from_static(b"hel")).await.unwrap();
    feed_tx.send(Bytes::from_static(b"lo\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"hello"))));
}

#[tokio::test]
async fn raw_read() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Raw,
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"\x01\x02\x03")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Raw(Bytes::from_static(b"\x01\x02\x03"))));
}

#[tokio::test]
async fn raw_read_max_size() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Raw,
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"abcdefgh")).await.unwrap();
    // Read only 3 bytes.
    assert_eq!(reader.read(3).await, Ok(Read::Raw(Bytes::from_static(b"abc"))));

    // The remaining 5 bytes wait for the next read.
    assert_eq!(reader.read(10).await, Ok(Read::Raw(Bytes::from_static(b"defgh"))));
}

#[tokio::test]
async fn line_echo_mode() {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: Some(EchoPolicy::Line),
            line_ending: LineEnding::Cr,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"nodes\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"nodes"))));

    // Line echo: "nodes" + CR (transport convention).
    assert_eq!(all_writes(&writes), b"nodes\r");
}

#[tokio::test]
async fn no_echo_mode() {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"secret\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"secret"))));

    // No echo.
    let w = writes.lock().unwrap();
    assert!(w.is_empty());
}

#[tokio::test]
async fn write_str_converts_line_endings() {
    let (net, writes, _mode) = MockNetwork::new();
    let (_reader, writer, _feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    writer.write_str("hello\nworld\n").await.unwrap();
    // Let the task process.
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    assert_eq!(all_writes(&writes), b"hello\r\nworld\r\n");
}

#[tokio::test]
async fn cooked_to_raw_drains_line_buf() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Raw,
            charset: Charset::Ascii,
        },
        net,
    );

    // In raw mode, data comes from channel directly.
    feed_tx.send(Bytes::from_static(b"partial")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Raw(Bytes::from_static(b"partial"))));
}

#[tokio::test]
async fn nul_stripped() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"a\x00b\x00c\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"abc"))));
}

#[tokio::test]
async fn a_line_longer_than_the_read_comes_in_parts_and_none_of_it_is_lost() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"this line is ")).await.unwrap();
    feed_tx.send(Bytes::from_static(b"way too long\rnext\r")).await.unwrap();
    assert_eq!(reader.read(10).await, Ok(Read::Part(Bytes::from_static(b"this line "))));
    assert_eq!(reader.read(10).await, Ok(Read::Part(Bytes::from_static(b"is way too"))));
    assert_eq!(reader.read(10).await, Ok(Read::Line(Bytes::from_static(b" long"))));
    assert_eq!(reader.read(10).await, Ok(Read::Line(Bytes::from_static(b"next"))));
}

#[tokio::test]
async fn a_line_as_long_as_the_limit_is_taken_and_one_byte_more_is_not() {
    let (mut tty, feed_tx, _writes) = session(None);
    let longest = Bytes::from(vec![b'x'; 4096]);
    feed_tx.send([&longest[..], b"\r"].concat().into()).await.unwrap();
    assert_eq!(within(tty.read_line()).await, Ok(Typed::Line(longest.clone())));

    feed_tx.send([&longest[..], b"x\r"].concat().into()).await.unwrap();
    assert_eq!(within(tty.read_line()).await, Ok(Typed::TooLong));
}

#[tokio::test]
async fn a_session_that_allows_a_longer_line_is_given_it_whole_up_to_the_length_it_allows() {
    let (mut tty, feed_tx, _writes) = session(None);
    let longest = Bytes::from(vec![b'x'; 10_000]);
    feed_tx.send([&longest[..], b"\r"].concat().into()).await.unwrap();
    assert_eq!(within(tty.read_line_within(10_000)).await, Ok(Typed::Line(longest.clone())));

    feed_tx.send([&longest[..], b"x\rnext\r"].concat().into()).await.unwrap();
    assert_eq!(within(tty.read_line_within(10_000)).await, Ok(Typed::TooLong));
    assert_eq!(within(tty.read_line_within(10_000)).await, Ok(typed("next")));
}

async fn a_session_that_gave_up_a_long_line_after(typed: Vec<u8>) -> (Tty, mpsc::Sender<Bytes>) {
    let (mut tty, feed_tx, _writes) = session(None);
    feed_tx.send(typed.into()).await.unwrap();
    let given_up =
        tokio::time::timeout(std::time::Duration::from_secs(1), tty.read_line_within(10_000));
    assert!(given_up.await.is_err());
    (tty, feed_tx)
}

#[tokio::test(start_paused = true)]
async fn a_long_line_whose_read_was_given_up_is_taken_whole_by_the_next() {
    let begun = vec![b'x'; 5000];
    let (mut tty, feed_tx) = a_session_that_gave_up_a_long_line_after(begun.clone()).await;
    feed_tx.send(Bytes::from_static(b"yz\r")).await.unwrap();
    let whole = Bytes::from([&begun[..], b"yz"].concat());
    assert_eq!(within(tty.read_line_within(10_000)).await, Ok(Typed::Line(whole)));
}

#[tokio::test(start_paused = true)]
async fn a_long_line_whose_read_was_given_up_is_taken_from_its_start_by_a_raw_read() {
    let begun: Vec<u8> = (b'a'..=b'y').cycle().take(5000).collect();
    let (mut tty, _feed_tx) = a_session_that_gave_up_a_long_line_after(begun.clone()).await;
    let mut taken = Vec::new();
    while taken.len() < begun.len() {
        let mut buf = [0; 64];
        let n = within(tty.read_raw_bytes(&mut buf)).await.unwrap();
        taken.extend_from_slice(&buf[..n]);
    }
    assert_eq!(taken, begun);
}

#[tokio::test(start_paused = true)]
async fn a_line_put_back_comes_before_a_long_line_whose_read_was_given_up() {
    let begun = vec![b'x'; 5000];
    let (mut tty, feed_tx) = a_session_that_gave_up_a_long_line_after(begun.clone()).await;
    tty.unread(b"first\r");
    feed_tx.send(Bytes::from_static(b"\r")).await.unwrap();
    assert_eq!(within(tty.read_line_within(10_000)).await, Ok(typed("first")));
    assert_eq!(within(tty.read_line_within(10_000)).await, Ok(Typed::Line(begun.into())));
}

#[tokio::test]
async fn a_long_line_is_echoed_as_it_is_typed_and_only_the_part_being_typed_can_be_edited() {
    let (net, writes, _mode) = MockNetwork::new();
    let config = Config {
        echo: Some(EchoPolicy::Character),
        line_ending: LineEnding::CrLf,
        mode: Mode::Cooked,
        charset: Charset::Ascii,
    };
    let (mut reader, _writer, feed_tx) = spawn(config, net);
    feed_tx.send(Bytes::from_static(b"abcdef\x08\x17\r")).await.unwrap();
    assert_eq!(read_within(&mut reader, 3).await, Ok(Read::Part(Bytes::from_static(b"abc"))));
    assert_eq!(read_within(&mut reader, 3).await, Ok(Read::Line(Bytes::new())));
    assert_eq!(all_writes(&writes), b"abcdef\x08 \x08\x08 \x08\x08 \x08\r\n");

    writes.lock().unwrap().clear();
    feed_tx.send(Bytes::from_static(b"abcdef\x15hi\r")).await.unwrap();
    assert_eq!(read_within(&mut reader, 3).await, Ok(Read::Part(Bytes::from_static(b"abc"))));
    assert_eq!(read_within(&mut reader, 3).await, Ok(Read::Line(Bytes::from_static(b"hi"))));
    assert_eq!(all_writes(&writes), b"abcdef\x08 \x08\x08 \x08\x08 \x08hi\r\n");
}

#[tokio::test]
async fn escape_sequences_pass_through() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    // Escape sequences (arrow keys) are just bytes — they
    // pass through and accumulate.  ^U clears them all.
    feed_tx.send(Bytes::from_static(b"info\x1b[A\x15nodes\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"nodes"))));
}

#[tokio::test]
async fn inline_write_during_read() {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    // Start a read in a background task.
    let read_handle = tokio::spawn(async move { reader.read(4096).await });

    // Yield to let the read start.
    tokio::task::yield_now().await;

    // The writer is independent, so it can send while a read is pending.
    writer.write_str("prompt> ").await.unwrap();

    // Now complete the read by feeding data.
    feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();

    assert_eq!(read_handle.await.unwrap(), Ok(Read::Line(Bytes::from_static(b"hello"))));

    // The prompt was written to the network.
    assert_eq!(all_writes(&writes), b"prompt> ");
}

#[tokio::test]
async fn inline_write_during_raw_read() {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Raw,
            charset: Charset::Ascii,
        },
        net,
    );

    // Start a raw read in a background task.
    let read_handle = tokio::spawn(async move { reader.read(4096).await });

    // Yield to let the read start.
    tokio::task::yield_now().await;

    // Write while the raw read is pending.
    writer.write(Bytes::from_static(b"\x06")).await.unwrap();

    // Complete the read.
    feed_tx.send(Bytes::from_static(b"\x01\x02")).await.unwrap();

    assert_eq!(read_handle.await.unwrap(), Ok(Read::Raw(Bytes::from_static(b"\x01\x02"))));

    // The inline write reached the network.
    let w = all_writes(&writes);
    assert_eq!(&w, b"\x06");
}

#[tokio::test]
async fn mode_switch_notifies_network() {
    let (net, _writes, mode_seen) = MockNetwork::new();
    let (_reader, writer, _feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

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
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"ok\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"ok"))));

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
async fn a_raw_read_leaves_what_it_does_not_take() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Raw,
            charset: Charset::Ascii,
        },
        net,
    );

    // Send 8 bytes, read only 3.
    feed_tx.send(Bytes::from_static(b"abcdefgh")).await.unwrap();
    assert_eq!(reader.read(3).await, Ok(Read::Raw(Bytes::from_static(b"abc"))));

    // The rest waits for the next read.
    assert_eq!(reader.read(10).await, Ok(Read::Raw(Bytes::from_static(b"defgh"))));

    // Now switch to cooked and verify clean state.
    writer.set_mode(Mode::Cooked).await.unwrap();
    tokio::task::yield_now().await;

    feed_tx.send(Bytes::from_static(b"test\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"test"))));
}

#[test]
fn visual_width_plain() {
    assert_eq!(visual_width(b"hello", Charset::Ascii), 5);
}

#[test]
fn visual_width_tab_at_zero() {
    assert_eq!(visual_width(b"\t", Charset::Ascii), 8);
}

#[test]
fn visual_width_tab_after_text() {
    assert_eq!(visual_width(b"ab\t", Charset::Ascii), 8);
}

#[test]
fn visual_width_tab_at_boundary() {
    assert_eq!(visual_width(b"12345678\t", Charset::Ascii), 16);
}

#[test]
fn visual_width_multibyte_utf8() {
    // U+00E9 "e with accent" is 2 bytes in UTF-8 but 1 column wide.
    assert_eq!(visual_width("caf\u{00E9}".as_bytes(), Charset::Utf8), 4);
}

#[test]
fn visual_width_cjk_wide() {
    // U+4E16 "world" (CJK) is 3 bytes in UTF-8 but 2 columns wide.
    assert_eq!(visual_width("\u{4E16}".as_bytes(), Charset::Utf8), 2);
}

#[test]
fn visual_width_mixed_ascii_and_utf8() {
    // "hi" (2 cols) + U+4E16 (2 cols) + tab from col 4 -> 8 = 8.
    assert_eq!(visual_width("hi\u{4E16}\t".as_bytes(), Charset::Utf8), 8);
}

#[test]
fn visual_width_invalid_utf8_fallback() {
    // Invalid UTF-8: each byte counts as 1 column.
    assert_eq!(visual_width(&[0xFF, 0xFE, 0x61], Charset::Ascii), 3);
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
    process_byte(&mut buf, 0x08, &mut echo, LineEnding::CrLf, Charset::Ascii);
    assert_eq!(&buf, b"a");
    assert_eq!(&echo, b"\x08 \x08");
}

#[test]
fn a_backspace_erases_the_whole_character_of_a_line_in_utf_8() {
    let mut buf = "a\u{8a9e}".as_bytes().to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x08, &mut echo, LineEnding::CrLf, Charset::Utf8);
    assert_eq!(&buf, b"a");
    assert_eq!(&echo, b"\x08 \x08\x08 \x08");
}

#[test]
fn a_backspace_erases_the_last_byte_of_a_line_in_ascii() {
    let mut buf = "a\u{8a9e}".as_bytes().to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x08, &mut echo, LineEnding::CrLf, Charset::Ascii);
    assert_eq!(&buf, b"a\xe8\xaa");
    assert_eq!(&echo, b"\x08 \x08");
}

#[test]
fn a_tty_reads_ascii_unless_its_session_says_utf_8() {
    assert_eq!(Charset::default(), Charset::Ascii);
}

#[test]
fn a_backspace_erases_the_last_byte_of_a_line_not_in_utf_8() {
    let mut buf = b"\xff\xe1\xaf\xbf".to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x7F, &mut echo, LineEnding::CrLf, Charset::Utf8);
    assert_eq!(&buf, b"\xff\xe1\xaf");
    assert_eq!(&echo, b"\x08 \x08");
}

#[tokio::test]
async fn a_backspace_after_a_multi_byte_character_leaves_the_tty_reading() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    let typed: &[u8] = b"\x02\x5f\xe1\xaf\xbf\x08\x2a\x03\x00\x00\x00\x09\xff\x03\x02\x5f\xe1\xaf\xbf\x00\x2a\x43\x00\x00\x00\x09\xe7\x08\x00\x2a\x10\x35\xef\xff\x15\xfb\x00\xff\x1c\x1c\x1c\xff\r";
    feed_tx.send(Bytes::from_static(typed)).await.unwrap();
    assert_eq!(
        read_within(&mut reader, 4096).await,
        Ok(Read::Line(Bytes::from_static(b"\xfb\xff\x1c\x1c\x1c\xff")))
    );
}

#[test]
fn process_byte_ctrl_u() {
    let mut buf = b"hello".to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x15, &mut echo, LineEnding::CrLf, Charset::Ascii);
    assert!(buf.is_empty());
    assert_eq!(&echo, b"\x08 \x08\x08 \x08\x08 \x08\x08 \x08\x08 \x08");
}

#[test]
fn process_byte_cr_appends_newline() {
    let mut buf = b"line".to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x0D, &mut echo, LineEnding::CrLf, Charset::Ascii);
    assert_eq!(&buf, b"line\n");
    assert_eq!(&echo, b"\r\n");
}

#[test]
fn process_byte_cr_echo_bare_cr() {
    let mut buf = b"line".to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x0D, &mut echo, LineEnding::Cr, Charset::Ascii);
    assert_eq!(&buf, b"line\n");
    assert_eq!(&echo, b"\r");
}

#[test]
fn process_byte_lf_ends_the_line_as_cr_does() {
    let mut buf = b"line".to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x0A, &mut echo, LineEnding::CrLf, Charset::Ascii);
    assert_eq!(&buf, b"line\n");
    assert_eq!(&echo, b"\r\n");
}

#[test]
fn process_byte_tab_echo() {
    let mut buf = b"ab".to_vec();
    let mut echo = Vec::new();
    process_byte(&mut buf, 0x09, &mut echo, LineEnding::CrLf, Charset::Ascii);
    assert_eq!(&buf, b"ab\t");
    // "ab" is column 2, next tab stop is 8 → 6 spaces.
    assert_eq!(&echo, b"      ");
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
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    // Read a line, decide to unread it, then read again.
    feed_tx.send(Bytes::from_static(b"first\rsecond\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"first"))));

    // Unread: push "first" back, as it arrived.
    reader.unread(Bytes::from_static(b"first\r")).await.unwrap();

    // Next read should return the unread data.
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"first"))));

    // Then the remaining "second" from the original feed.
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"second"))));
}

#[tokio::test]
async fn inline_mode_switch_cooked_to_raw() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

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
    assert_eq!(read_handle.await.unwrap(), Ok(Read::Raw(Bytes::from_static(b"partial"))));
}

fn typed(line: &'static str) -> Typed {
    Typed::Line(Bytes::from_static(line.as_bytes()))
}

/// A read that does not complete in time is a failure, not a hang.
async fn within<T>(read: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(5), read).await.expect("the read completes")
}

async fn read_within(reader: &mut TtyReader, max_size: usize) -> Result<Read, Error> {
    within(reader.read(max_size)).await
}

async fn lines_and_echo(
    echo: EchoPolicy,
    line_ending: LineEnding,
    chunks: &[&'static [u8]],
) -> (Vec<Bytes>, Vec<u8>) {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config { echo: Some(echo), line_ending, mode: Mode::Cooked, charset: Charset::Ascii },
        net,
    );
    for chunk in chunks {
        feed_tx.send(Bytes::from_static(chunk)).await.unwrap();
    }
    drop(feed_tx);

    let mut lines = Vec::new();
    loop {
        match read_within(&mut reader, 4096).await {
            Ok(Read::Line(line)) => lines.push(line),
            Err(Error::Disconnected) => return (lines, all_writes(&writes)),
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn an_lf_alone_ends_a_line() {
    let (lines, echo) = lines_and_echo(EchoPolicy::Character, LineEnding::CrLf, &[b"a\nb\n"]).await;
    assert_eq!(lines, ["a", "b"]);
    assert_eq!(echo, b"a\r\nb\r\n");
}

#[tokio::test]
async fn an_lf_alone_ends_a_line_in_line_echo() {
    let (lines, echo) = lines_and_echo(EchoPolicy::Line, LineEnding::Cr, &[b"a\nb\n"]).await;
    assert_eq!(lines, ["a", "b"]);
    assert_eq!(echo, b"a\rb\r");
}

#[tokio::test]
async fn a_cr_alone_ends_a_line() {
    let (lines, echo) = lines_and_echo(EchoPolicy::Character, LineEnding::CrLf, &[b"a\rb\r"]).await;
    assert_eq!(lines, ["a", "b"]);
    assert_eq!(echo, b"a\r\nb\r\n");
}

#[tokio::test]
async fn a_cr_alone_ends_a_line_in_line_echo() {
    let (lines, echo) = lines_and_echo(EchoPolicy::Line, LineEnding::Cr, &[b"a\rb\r"]).await;
    assert_eq!(lines, ["a", "b"]);
    assert_eq!(echo, b"a\rb\r");
}

#[tokio::test]
async fn a_cr_lf_pair_ends_one_line() {
    let (lines, echo) =
        lines_and_echo(EchoPolicy::Character, LineEnding::CrLf, &[b"a\r\nb\r\n"]).await;
    assert_eq!(lines, ["a", "b"]);
    assert_eq!(echo, b"a\r\nb\r\n");
}

#[tokio::test]
async fn a_cr_lf_pair_ends_one_line_in_line_echo() {
    let (lines, echo) = lines_and_echo(EchoPolicy::Line, LineEnding::Cr, &[b"a\r\nb\r\n"]).await;
    assert_eq!(lines, ["a", "b"]);
    assert_eq!(echo, b"a\rb\r");
}

#[tokio::test]
async fn a_cr_lf_pair_split_across_chunks_ends_one_line() {
    let (lines, echo) =
        lines_and_echo(EchoPolicy::Character, LineEnding::CrLf, &[b"a\r", b"\nb\r", b"\n"]).await;
    assert_eq!(lines, ["a", "b"]);
    assert_eq!(echo, b"a\r\nb\r\n");
}

#[tokio::test]
async fn a_cr_lf_pair_split_across_chunks_ends_one_line_in_line_echo() {
    let (lines, echo) =
        lines_and_echo(EchoPolicy::Line, LineEnding::Cr, &[b"a\r", b"\nb\r", b"\n"]).await;
    assert_eq!(lines, ["a", "b"]);
    assert_eq!(echo, b"a\rb\r");
}

#[tokio::test]
async fn a_second_lf_ends_an_empty_line() {
    let (lines, echo) = lines_and_echo(EchoPolicy::Character, LineEnding::CrLf, &[b"a\n\n"]).await;
    assert_eq!(lines, ["a", ""]);
    assert_eq!(echo, b"a\r\n\r\n");
}

#[tokio::test]
async fn a_second_lf_ends_an_empty_line_in_line_echo() {
    let (lines, echo) = lines_and_echo(EchoPolicy::Line, LineEnding::Cr, &[b"a\n\n"]).await;
    assert_eq!(lines, ["a", ""]);
    assert_eq!(echo, b"a\r\r");
}

#[tokio::test]
async fn an_lf_after_a_cr_lf_pair_ends_an_empty_line() {
    let (lines, echo) =
        lines_and_echo(EchoPolicy::Character, LineEnding::CrLf, &[b"a\r\n\n"]).await;
    assert_eq!(lines, ["a", ""]);
    assert_eq!(echo, b"a\r\n\r\n");
}

#[tokio::test]
async fn an_lf_that_does_not_come_straight_after_the_cr_ends_a_line() {
    let (lines, echo) =
        lines_and_echo(EchoPolicy::Character, LineEnding::CrLf, &[b"a\r\0\n"]).await;
    assert_eq!(lines, ["a", ""]);
    assert_eq!(echo, b"a\r\n\r\n");
}

#[tokio::test]
async fn an_lf_after_what_a_raw_read_took_ends_a_line() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"a\r\n\nb\r")).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b"a"))));
    writer.set_mode(Mode::Raw).await.unwrap();
    assert_eq!(read_within(&mut reader, 1).await, Ok(Read::Raw(Bytes::from_static(b"\n"))));
    writer.set_mode(Mode::Cooked).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b""))));
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b"b"))));
}

#[tokio::test]
async fn an_unread_line_and_an_lf_that_arrives_after_it_are_one_line() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"a\r")).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b"a"))));
    reader.unread(Bytes::from_static(b"a\r")).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b"a"))));
    feed_tx.send(Bytes::from_static(b"\nb\r")).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b"b"))));
}

#[tokio::test]
async fn the_lf_of_a_pair_that_a_raw_read_took_and_put_back_ends_no_line() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::from_static(b"a\r\nb\r")).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b"a"))));
    writer.set_mode(Mode::Raw).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Raw(Bytes::from_static(b"\nb\r"))));
    writer.set_mode(Mode::Cooked).await.unwrap();
    reader.unread(Bytes::from_static(b"\nb\r")).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b"b"))));
}

#[tokio::test]
async fn input_a_raw_read_left_is_kept_for_the_cooked_read_after_it() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Raw,
            charset: Charset::Ascii,
        },
        net,
    );

    // Eight bytes arrive and a raw read takes three.
    feed_tx.send(Bytes::from_static(b"abcdefgh")).await.unwrap();
    assert_eq!(read_within(&mut reader, 3).await, Ok(Read::Raw(Bytes::from_static(b"abc"))));

    // A mode switch discards nothing: the five bytes the raw read left
    // are the start of the next cooked line.
    writer.set_mode(Mode::Cooked).await.unwrap();
    feed_tx.send(Bytes::from_static(b"test\r")).await.unwrap();
    assert_eq!(
        read_within(&mut reader, 4096).await,
        Ok(Read::Line(Bytes::from_static(b"defghtest")))
    );
}

#[tokio::test]
async fn bytes_behind_a_line_are_not_processed_until_a_read_wants_them() {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) = spawn(
        Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    // A command and the binary it starts arrive in one chunk.  The
    // binary holds every byte cooked mode would act on.
    let binary: &[u8] = b"\x01\x08\x7f\x0a\x00\x0d\x09\x15\x17\xff";
    let chunk = [&b"BIN\r"[..], binary].concat();
    feed_tx.send(Bytes::from(chunk)).await.unwrap();

    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b"BIN"))));
    writer.set_mode(Mode::Raw).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Raw(Bytes::copy_from_slice(binary))));

    // Only the line the cooked read consumed was echoed.
    assert_eq!(writes.lock().unwrap().concat(), b"BIN\r\n");
}

#[tokio::test]
async fn a_line_kill_behind_a_line_does_not_kill_the_line() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    // ^U belongs to the second line, which is empty when it is read.
    feed_tx.send(Bytes::from_static(b"first\r\x15second\r")).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b"first"))));
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b"second"))));
}

#[tokio::test]
async fn a_raw_read_returns_a_whole_line_left_behind_unedited() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    // Two lines in one chunk; the second is binary that looks like
    // editing.  The first cooked read takes the first line only.
    feed_tx.send(Bytes::from_static(b"one\rtw\x08o\r")).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b"one"))));
    writer.set_mode(Mode::Raw).await.unwrap();
    assert_eq!(
        read_within(&mut reader, 4096).await,
        Ok(Read::Raw(Bytes::from_static(b"tw\x08o\r")))
    );
}

#[tokio::test]
async fn unread_bytes_are_edited_only_by_the_cooked_read_that_takes_them() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, writer, _feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    reader.unread(Bytes::from_static(b"ab\x08c\r")).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Line(Bytes::from_static(b"ac"))));

    writer.set_mode(Mode::Raw).await.unwrap();
    reader.unread(Bytes::from_static(b"ab\x08c\r")).await.unwrap();
    assert_eq!(
        read_within(&mut reader, 4096).await,
        Ok(Read::Raw(Bytes::from_static(b"ab\x08c\r")))
    );
}

#[tokio::test]
async fn a_session_reads_binary_straight_after_the_line_that_starts_it() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::Cr,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );
    let mut tty = Tty::new(reader, writer);

    let binary: &[u8] = b"\x15\x17\x08\x0d\x0a\x00";
    feed_tx.send(Bytes::from([&b"SEND\r"[..], binary].concat())).await.unwrap();

    assert_eq!(within(tty.read_line()).await, Ok(typed("SEND")));
    let mut buf = [0u8; 64];
    let n = within(tty.read_raw_bytes(&mut buf)).await.unwrap();
    assert_eq!(&buf[..n], binary);
}

// ── Tty adapter tests ─────────────────────────────────────

#[tokio::test]
async fn an_echo_the_transport_changes_while_raw_holds_when_lines_resume() {
    let (net, writes, _mode) = MockNetwork::new();
    let (reader, writer, feed_tx) = spawn(
        Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );
    let transport = writer.clone();
    let mut tty = Tty::new(reader, writer);

    tty.set_mode(Mode::Raw);
    feed_tx.send(Bytes::from_static(b"bin")).await.unwrap();
    let mut buf = [0u8; 8];
    within(tty.read_raw_bytes(&mut buf)).await.unwrap();
    transport.set_echo(None).await.unwrap();

    feed_tx.send(Bytes::from_static(b"hi\r")).await.unwrap();
    assert_eq!(within(tty.read_line()).await, Ok(typed("hi")));
    assert_eq!(all_writes(&writes), b"");
}

#[tokio::test]
async fn tty_io_read_line() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (reader, writer, feed_tx) = spawn(
        Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    let mut io = Tty::new(reader, writer);

    feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();
    assert_eq!(io.read_line().await, Ok(typed("hello")));
}

#[tokio::test]
async fn tty_io_send_converts_line_endings() {
    let (net, writes, _mode) = MockNetwork::new();
    let (reader, writer, _feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    let mut io = Tty::new(reader, writer);

    io.send("hello\nworld\n").await.unwrap();
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    assert_eq!(all_writes(&writes), b"hello\r\nworld\r\n");
}

#[tokio::test]
async fn tty_io_send_raw_no_conversion() {
    let (net, writes, _mode) = MockNetwork::new();
    let (reader, writer, _feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    let mut io = Tty::new(reader, writer);

    io.send_raw(b"\x01\x02\n\x03").await.unwrap();
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    assert_eq!(all_writes(&writes), b"\x01\x02\n\x03");
}

#[tokio::test]
async fn tty_io_read_raw_bytes() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    let mut io = Tty::new(reader, writer);

    feed_tx.send(Bytes::from_static(b"\x01\x02\x03")).await.unwrap();
    let mut buf = [0u8; 10];
    let n = io.read_raw_bytes(&mut buf).await.unwrap();
    assert_eq!(&buf[..n], b"\x01\x02\x03");
}

#[tokio::test]
async fn tty_io_unread_raw() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    let mut io = Tty::new(reader, writer);

    // Read raw bytes.
    feed_tx.send(Bytes::from_static(b"\x01\x02")).await.unwrap();
    let mut buf = [0u8; 10];
    let n = io.read_raw_bytes(&mut buf).await.unwrap();
    assert_eq!(&buf[..n], b"\x01\x02");

    // Unread some bytes; the next raw read should return them.
    io.unread(b"\x03\x04");
    let n = io.read_raw_bytes(&mut buf).await.unwrap();
    assert_eq!(&buf[..n], b"\x03\x04");
}

#[tokio::test]
async fn tty_io_unread_cooked() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    let mut io = Tty::new(reader, writer);

    // Read a line.
    feed_tx.send(Bytes::from_static(b"first\rsecond\r")).await.unwrap();
    assert_eq!(io.read_line().await, Ok(typed("first")));

    // Unread a complete line, terminated as input is.
    io.unread(b"pushed\r");
    assert_eq!(io.read_line().await, Ok(typed("pushed")));

    // The original second line should still be available.
    assert_eq!(io.read_line().await, Ok(typed("second")));
}

#[tokio::test]
async fn tty_io_echo_save_restore() {
    let (net, writes, _mode) = MockNetwork::new();
    let (reader, writer, feed_tx) = spawn(
        Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    let mut io = Tty::new(reader, writer);

    // Switch to raw; echo should be suppressed.
    io.set_mode(Mode::Raw);
    feed_tx.send(Bytes::from_static(b"raw")).await.unwrap();
    let mut buf = [0u8; 10];
    let n = io.read_raw_bytes(&mut buf).await.unwrap();
    assert_eq!(&buf[..n], b"raw");

    // No echo in raw mode.
    assert!(writes.lock().unwrap().is_empty());

    // Switch back to cooked; echo should be restored.
    io.set_mode(Mode::Cooked);
    feed_tx.send(Bytes::from_static(b"cooked\r")).await.unwrap();
    assert_eq!(io.read_line().await, Ok(typed("cooked")));

    // Character echo active again: "cooked" + CRLF.
    assert_eq!(all_writes(&writes), b"cooked\r\n");
}

#[tokio::test]
async fn tty_io_sends_in_the_mode_the_session_asked_for() {
    let (net, writes, mode_seen) = MockNetwork::new();
    let (reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );
    let mut io = Tty::new(reader, writer);

    io.set_mode(Mode::Raw);
    feed_tx.send(Bytes::from_static(b"\x01")).await.unwrap();
    let mut buf = [0u8; 10];
    let _ = io.read_raw_bytes(&mut buf).await.unwrap();
    assert_eq!(*mode_seen.lock().unwrap(), Mode::Raw);
    writes.lock().unwrap().clear();

    // Switch back to cooked and write with no read in between.  The line
    // ending is converted, which it is not in raw mode.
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
    let (reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    let mut io = Tty::new(reader, writer);

    // set_mode is synchronous and deferred: the network handle isn't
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
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    // Cancel a read the way tokio::select! does when another branch wins.
    tokio::select! {
        biased;
        _ = reader.read(4096) => unreachable!("no data fed"),
        () = tokio::task::yield_now() => {}
    }

    // The TTY task still holds the canceled Cmd::Read.  A
    // subsequent read must succeed, not return Disconnected.
    feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"hello"))));
}

#[tokio::test]
async fn canceled_read_preserves_partial_input() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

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
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"hello"))));
}

#[tokio::test]
async fn a_line_that_completes_after_its_read_was_canceled_goes_to_the_next_read() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );

    tokio::select! {
        biased;
        _ = reader.read(4096) => unreachable!("no data fed"),
        () = tokio::task::yield_now() => {}
    }
    feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    feed_tx.send(Bytes::from_static(b"second\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"hello"))));
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"second"))));
}

#[tokio::test]
async fn an_empty_chunk_does_not_end_a_raw_read() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, _writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Raw,
            charset: Charset::Ascii,
        },
        net,
    );

    feed_tx.send(Bytes::new()).await.unwrap();
    feed_tx.send(Bytes::from_static(b"data")).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Raw(Bytes::from_static(b"data"))));
}

#[tokio::test]
async fn bytes_unread_while_a_raw_read_waits_are_what_it_returns() {
    let (net, _writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Raw,
            charset: Charset::Ascii,
        },
        net,
    );

    tokio::select! {
        biased;
        _ = reader.read(4096) => unreachable!("no data fed"),
        () = tokio::task::yield_now() => {}
    }
    reader.unread(Bytes::from_static(b"first")).await.unwrap();
    writer.flush().await.unwrap();
    feed_tx.send(Bytes::from_static(b"second")).await.unwrap();
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Raw(Bytes::from_static(b"first"))));
    assert_eq!(read_within(&mut reader, 4096).await, Ok(Read::Raw(Bytes::from_static(b"second"))));
}

struct Stalled(Vec<oneshot::Sender<()>>);

impl NetworkHandle for Stalled {
    async fn write(&mut self, _: &[u8]) {}
    async fn flush(&mut self, done: oneshot::Sender<()>) {
        self.0.push(done);
    }
    async fn set_mode(&mut self, _: Mode) {}
}

#[tokio::test(start_paused = true)]
async fn a_line_is_read_while_a_flush_waits_for_the_network() {
    let (mut reader, writer, feed_tx) = spawn(
        Config {
            echo: None,
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        Stalled(Vec::new()),
    );
    let flushing = writer.flush();
    tokio::pin!(flushing);
    assert!(tokio::time::timeout(std::time::Duration::from_secs(1), &mut flushing).await.is_err());
    feed_tx.send(Bytes::from_static(b"hello\r")).await.unwrap();
    assert_eq!(read_within(&mut reader, 80).await, Ok(Read::Line(Bytes::from_static(b"hello"))));
}

#[tokio::test]
async fn a_change_answers_what_was_read_before_it_and_a_held_line_goes_raw() {
    let (net, writes, _mode) = MockNetwork::new();
    let (mut reader, writer, feed_tx) = spawn(
        Config {
            echo: Some(EchoPolicy::Character),
            line_ending: LineEnding::CrLf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        },
        net,
    );
    feed_tx.send(Bytes::from_static(b"hi\rab")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Line(Bytes::from_static(b"hi"))));
    let applied = writer.apply(Change::Mode(Mode::Raw)).await;
    assert_eq!(applied, Ok(Applied { read: 3, partial_line: 0 }));
    assert_eq!(reader.read(4096).await, Ok(Read::Raw(Bytes::from_static(b"ab"))));
    feed_tx.send(Bytes::from_static(b"x\x15y\r")).await.unwrap();
    assert_eq!(reader.read(4096).await, Ok(Read::Raw(Bytes::from_static(b"x\x15y\r"))));
    let applied = writer.apply(Change::Echo(None)).await;
    assert_eq!(applied, Ok(Applied { read: 9, partial_line: 0 }));
    assert_eq!(
        writer.settings().await,
        Ok(Settings {
            mode: Mode::Raw,
            echo: None,
            line_ending: LineEnding::CrLf,
            charset: Charset::Ascii,
            read: 9,
        })
    );
    assert_eq!(all_writes(&writes), b"hi\r\n");
}

fn session(echo: Option<EchoPolicy>) -> (Tty, mpsc::Sender<Bytes>, MockWrites) {
    let (net, writes, _mode) = MockNetwork::new();
    let config =
        Config { echo, line_ending: LineEnding::CrLf, mode: Mode::Cooked, charset: Charset::Ascii };
    let (reader, writer, feed_tx) = spawn(config, net);
    (Tty::new(reader, writer), feed_tx, writes)
}

async fn give_up_a_raw_read(tty: &mut Tty) {
    let mut buf = [0; 64];
    tokio::select! {
        biased;
        read = tty.read_raw_bytes(&mut buf) => panic!("{read:?}"),
        () = tokio::task::yield_now() => {}
    }
}

async fn give_up_a_line(tty: &mut Tty) {
    tokio::select! {
        biased;
        line = tty.read_line() => panic!("{line:?}"),
        () = tokio::task::yield_now() => {}
    }
}

async fn feed(feed_tx: &mpsc::Sender<Bytes>, typed: &'static [u8]) {
    feed_tx.send(Bytes::from_static(typed)).await.unwrap();
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
}

#[tokio::test]
async fn what_a_raw_read_that_was_given_up_took_follows_what_is_put_back() {
    let (mut tty, feed_tx, writes) = session(Some(EchoPolicy::Character));
    let mut buf = [0; 64];
    feed(&feed_tx, b"a").await;
    assert_eq!(within(tty.read_raw_bytes(&mut buf)).await, Ok(1));
    give_up_a_raw_read(&mut tty).await;
    feed(&feed_tx, b"b\r").await;

    tty.unread(b"a");
    assert_eq!(within(tty.read_line()).await, Ok(typed("ab")));
    assert_eq!(all_writes(&writes), b"ab\r\n");
}

#[tokio::test]
async fn what_arrives_once_the_session_is_cooked_again_follows_what_is_put_back() {
    let (mut tty, feed_tx, writes) = session(Some(EchoPolicy::Character));
    let mut buf = [0; 64];
    feed(&feed_tx, b"a").await;
    assert_eq!(within(tty.read_raw_bytes(&mut buf)).await, Ok(1));
    give_up_a_raw_read(&mut tty).await;

    tty.set_mode(Mode::Cooked);
    tty.unread(b"a");
    tty.send("Connected\n").await.unwrap();
    feed(&feed_tx, b"b\r").await;
    assert_eq!(within(tty.read_line()).await, Ok(typed("ab")));
    assert_eq!(all_writes(&writes), b"Connected\r\nab\r\n");
}

#[tokio::test]
async fn a_line_put_back_comes_before_the_part_of_the_next_line_that_was_edited() {
    let (mut tty, feed_tx, _writes) = session(None);
    feed(&feed_tx, b"first\r").await;
    assert_eq!(within(tty.read_line()).await, Ok(typed("first")));
    feed(&feed_tx, b"se").await;
    give_up_a_line(&mut tty).await;

    tty.unread(b"first\r");
    feed_tx.send(Bytes::from_static(b"cond\r")).await.unwrap();
    assert_eq!(within(tty.read_line()).await, Ok(typed("first")));
    assert_eq!(within(tty.read_line()).await, Ok(typed("second")));
}

#[tokio::test]
async fn a_line_put_back_comes_before_the_line_of_a_read_that_was_given_up() {
    let (mut tty, feed_tx, _writes) = session(None);
    feed(&feed_tx, b"first\r").await;
    assert_eq!(within(tty.read_line()).await, Ok(typed("first")));
    give_up_a_line(&mut tty).await;
    feed(&feed_tx, b"second\r").await;

    tty.unread(b"first\r");
    assert_eq!(within(tty.read_line()).await, Ok(typed("first")));
    assert_eq!(within(tty.read_line()).await, Ok(typed("second")));
}

#[tokio::test]
async fn a_change_answers_how_much_of_the_line_being_edited_goes_raw() {
    let (mut tty, feed_tx, writes) = session(Some(EchoPolicy::Character));
    feed(&feed_tx, b"hi\r").await;
    assert_eq!(within(tty.read_line()).await, Ok(typed("hi")));
    give_up_a_line(&mut tty).await;
    feed(&feed_tx, b"helx\x08").await;

    let applied = tty.writer().apply(Change::Mode(Mode::Raw)).await;
    assert_eq!(applied, Ok(Applied { read: 3, partial_line: 3 }));
    let mut buf = [0; 64];
    assert_eq!(within(tty.read_raw_bytes(&mut buf)).await, Ok(3));
    assert_eq!(&buf[..3], b"hel");
    assert_eq!(all_writes(&writes), b"hi\r\nhelx\x08 \x08");
}

fn typed_then(typed: &'static str, key: u8) -> LineOrKey {
    LineOrKey::Key { typed: Bytes::from_static(typed.as_bytes()), key }
}

async fn echo_of_a_key_after(line: &'static str, key: u8, echo: Option<EchoPolicy>) -> Vec<u8> {
    let (mut tty, feed_tx, writes) = session(echo);
    feed_tx.send([line.as_bytes(), &[key]].concat().into()).await.unwrap();
    assert_eq!(within(tty.read_line_or_key()).await, Ok(typed_then(line, key)));
    all_writes(&writes)
}

async fn a_read_ends_at_once_with(key: u8) {
    assert_eq!(echo_of_a_key_after("ls", key, Some(EchoPolicy::Character)).await, b"ls");
    assert_eq!(echo_of_a_key_after("ls", key, Some(EchoPolicy::Line)).await, b"ls");
    assert_eq!(echo_of_a_key_after("ls", key, None).await, b"");
    assert_eq!(echo_of_a_key_after("", key, Some(EchoPolicy::Character)).await, b"");
    assert_eq!(echo_of_a_key_after("", key, Some(EchoPolicy::Line)).await, b"");
    assert_eq!(echo_of_a_key_after("", key, None).await, b"");
}

#[tokio::test]
async fn ctrl_c_ends_a_read_at_once_and_is_not_echoed() {
    a_read_ends_at_once_with(0x03).await;
}

#[tokio::test]
async fn ctrl_d_ends_a_read_at_once_and_is_not_echoed() {
    a_read_ends_at_once_with(0x04).await;
}

#[tokio::test]
async fn ctrl_z_ends_a_read_at_once_and_is_not_echoed() {
    a_read_ends_at_once_with(0x1A).await;
}

#[tokio::test]
async fn ctrl_backslash_ends_a_read_at_once_and_is_not_echoed() {
    a_read_ends_at_once_with(0x1C).await;
}

#[tokio::test]
async fn other_control_characters_stay_in_the_line_when_a_key_can_end_the_read() {
    let (mut tty, feed_tx, writes) = session(Some(EchoPolicy::Character));
    feed_tx.send(Bytes::from_static(b"a\x01\x1b[A\x1d\r")).await.unwrap();
    let line = Bytes::from_static(b"a\x01\x1b[A\x1d");
    assert_eq!(within(tty.read_line_or_key()).await, Ok(LineOrKey::Line(line)));
    assert_eq!(all_writes(&writes), b"a\x01\x1b[A\x1d\r\n");
}

#[tokio::test]
async fn the_line_is_empty_after_a_key_so_a_backspace_erases_nothing() {
    let (mut tty, feed_tx, writes) = session(Some(EchoPolicy::Character));
    feed_tx.send(Bytes::from_static(b"ls\x03\x08pwd\r")).await.unwrap();
    assert_eq!(within(tty.read_line_or_key()).await, Ok(typed_then("ls", 0x03)));
    let line = Bytes::from_static(b"pwd");
    assert_eq!(within(tty.read_line_or_key()).await, Ok(LineOrKey::Line(line)));
    assert_eq!(all_writes(&writes), b"lspwd\r\n");
}

#[tokio::test]
async fn a_key_between_the_cr_and_the_lf_makes_the_lf_end_a_line_of_its_own() {
    let (mut tty, feed_tx, _writes) = session(None);
    feed_tx.send(Bytes::from_static(b"a\r\x03\n")).await.unwrap();
    let line = |line| Ok(LineOrKey::Line(Bytes::from_static(line)));
    assert_eq!(within(tty.read_line_or_key()).await, line(b"a"));
    assert_eq!(within(tty.read_line_or_key()).await, Ok(typed_then("", 0x03)));
    assert_eq!(within(tty.read_line_or_key()).await, line(b""));
}

#[tokio::test]
async fn a_key_after_a_cr_lf_pair_has_nothing_typed_before_it() {
    let (mut tty, feed_tx, _writes) = session(None);
    feed_tx.send(Bytes::from_static(b"a\r\n\x03")).await.unwrap();
    let line = Bytes::from_static(b"a");
    assert_eq!(within(tty.read_line_or_key()).await, Ok(LineOrKey::Line(line)));
    assert_eq!(within(tty.read_line_or_key()).await, Ok(typed_then("", 0x03)));
}

#[tokio::test]
async fn a_key_after_a_line_as_long_as_the_limit_is_taken_and_after_one_byte_more_is_not() {
    let (mut tty, feed_tx, _writes) = session(None);
    let longest = Bytes::from(vec![b'x'; 4096]);
    feed_tx.send([&longest[..], b"\x03"].concat().into()).await.unwrap();
    let taken = LineOrKey::Key { typed: longest.clone(), key: 0x03 };
    assert_eq!(within(tty.read_line_or_key()).await, Ok(taken));

    feed_tx.send([&longest[..], b"x\x03\x03"].concat().into()).await.unwrap();
    assert_eq!(within(tty.read_line_or_key()).await, Ok(LineOrKey::TooLong));
    assert_eq!(within(tty.read_line_or_key()).await, Ok(typed_then("", 0x03)));
}

#[tokio::test]
async fn a_key_when_the_read_is_full_ends_it_as_a_cr_does_and_is_counted_as_read() {
    let (net, _writes, _mode) = MockNetwork::new();
    let config = Config {
        echo: None,
        line_ending: LineEnding::CrLf,
        mode: Mode::Cooked,
        charset: Charset::Ascii,
    };
    let (mut reader, writer, feed_tx) = spawn(config, net);
    writer.set_keys(Keys::Unix).await.unwrap();
    feed_tx.send(Bytes::from_static(b"abc\x03abcd\x03")).await.unwrap();
    let key = |typed| Ok(Read::Key { typed: Bytes::from_static(typed), key: 0x03 });
    assert_eq!(read_within(&mut reader, 3).await, key(b"abc"));
    assert_eq!(read_within(&mut reader, 3).await, Ok(Read::Part(Bytes::from_static(b"abc"))));
    assert_eq!(read_within(&mut reader, 3).await, key(b"d"));
    let applied = writer.apply(Change::Keys(Keys::None)).await;
    assert_eq!(applied, Ok(Applied { read: 9, partial_line: 0 }));
}

#[tokio::test]
async fn a_key_stays_in_the_line_of_a_session_that_reads_lines() {
    let (mut tty, feed_tx, writes) = session(Some(EchoPolicy::Character));
    feed_tx.send(Bytes::from_static(b"\x03ls\x04\x1a\x1c\r")).await.unwrap();
    assert_eq!(within(tty.read_line()).await, Ok(typed("\x03ls\x04\x1a\x1c")));
    assert_eq!(all_writes(&writes), b"\x03ls\x04\x1a\x1c\r\n");
}

#[tokio::test]
async fn a_key_ends_no_read_once_the_session_reads_lines_again() {
    let (mut tty, feed_tx, _writes) = session(None);
    feed_tx.send(Bytes::from_static(b"ls\x03ps\x03\r")).await.unwrap();
    assert_eq!(within(tty.read_line_or_key()).await, Ok(typed_then("ls", 0x03)));
    assert_eq!(within(tty.read_line()).await, Ok(typed("ps\x03")));
}

async fn a_session_that_gave_up_a_read_a_key_then_ended() -> (Tty, mpsc::Sender<Bytes>) {
    let (mut tty, feed_tx, _writes) = session(None);
    tokio::select! {
        biased;
        read = tty.read_line_or_key() => panic!("{read:?}"),
        () = tokio::task::yield_now() => {}
    }
    feed(&feed_tx, b"ls\x03").await;
    (tty, feed_tx)
}

#[tokio::test]
async fn a_key_that_ended_a_read_that_was_given_up_is_in_the_next_line() {
    let (mut tty, feed_tx) = a_session_that_gave_up_a_read_a_key_then_ended().await;
    feed(&feed_tx, b" -l\r").await;
    assert_eq!(within(tty.read_line()).await, Ok(typed("ls\x03 -l")));
}

#[tokio::test]
async fn a_key_that_ended_a_read_that_was_given_up_is_read_raw_after_what_was_typed() {
    let (mut tty, _feed_tx) = a_session_that_gave_up_a_read_a_key_then_ended().await;
    let mut buf = [0; 64];
    assert_eq!(within(tty.read_raw_bytes(&mut buf)).await, Ok(3));
    assert_eq!(&buf[..3], b"ls\x03");
}
