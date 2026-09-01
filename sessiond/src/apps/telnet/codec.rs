// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Telnet stream wrapper using the `nectar` crate for RFC 854 IAC handling.
//!
//! [`TelnetStream`] wraps an `AsyncRead + AsyncWrite` stream, splitting it
//! into independent read/write halves framed with `nectar::TelnetCodec`.
//! The codec operates in character mode, producing [`TelnetEvent::Character`]
//! for each byte.  Line assembly, echo, and backspace are handled locally.
//!
//! Fields are `pub` to allow disjoint borrowing in `tokio::select!` blocks.

use futures_util::StreamExt;
use futures_util::sink::SinkExt;
use nectar::event::TelnetEvent;
use nectar::option::TelnetOption;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::codec::{FramedRead, FramedWrite};

use crate::apps::tty;

/// Maximum line length accepted from a telnet client.
const MAX_LINE_LENGTH: usize = 4096;

/// Telnet stream wrapper — manages IAC negotiation, echo, and line input.
///
/// Splits the underlying stream into independent read/write halves for
/// use in concurrent `select!` loops.
pub struct TelnetStream<S: AsyncRead + AsyncWrite + Unpin> {
    /// Framed reader decoding telnet events from the client.
    pub reader: FramedRead<tokio::io::ReadHalf<S>, nectar::TelnetCodec>,
    /// Framed writer encoding telnet events to the client.
    pub writer: FramedWrite<tokio::io::WriteHalf<S>, nectar::TelnetCodec>,
    /// Whether the server is responsible for echoing input back.
    pub echo: bool,
    /// Accumulates characters until a CR completes the line.
    pub line_buf: Vec<u8>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> TelnetStream<S> {
    /// Wrap a stream, splitting it into independent read/write halves.
    ///
    /// Both halves use `nectar::TelnetCodec` in character mode
    /// (`message_mode = false`) so that each byte arrives as a separate
    /// [`TelnetEvent::Character`].
    pub fn new(stream: S) -> Self {
        let (read_half, write_half) = tokio::io::split(stream);

        let mut read_codec = nectar::TelnetCodec::new(MAX_LINE_LENGTH);
        read_codec.message_mode = false;

        let mut write_codec = nectar::TelnetCodec::new(MAX_LINE_LENGTH);
        write_codec.message_mode = false;

        Self {
            reader: FramedRead::new(read_half, read_codec),
            writer: FramedWrite::new(write_half, write_codec),
            echo: true,
            line_buf: Vec::with_capacity(256),
        }
    }

    /// Send initial telnet negotiation: WILL ECHO + WILL SGA.
    pub async fn negotiate(&mut self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.writer.send(TelnetEvent::Will(TelnetOption::Echo)).await?;
        self.writer.send(TelnetEvent::Will(TelnetOption::SuppressGoAhead)).await?;
        Ok(())
    }

    /// Handle a telnet negotiation event.
    ///
    /// Accepts `DO ECHO` and `DO SGA` (options the server offered via
    /// `WILL` during [`negotiate`](Self::negotiate)), updates echo state
    /// on `DONT ECHO`, and rejects any unsolicited option requests.
    pub async fn handle_negotiation(
        &mut self,
        event: &TelnetEvent,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        match event {
            TelnetEvent::Do(TelnetOption::Echo) => self.echo = true,
            TelnetEvent::Dont(TelnetOption::Echo) => self.echo = false,
            TelnetEvent::Do(TelnetOption::SuppressGoAhead) => {}
            TelnetEvent::Do(opt) => {
                self.writer.send(TelnetEvent::Wont(*opt)).await?;
            }
            TelnetEvent::Will(opt) => {
                self.writer.send(TelnetEvent::Dont(*opt)).await?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Read a single line from the telnet client (CR-terminated).
    ///
    /// Characters are echoed back to the client when echo is active.
    /// Backspace (0x08, 0x7F) erases the last character.
    pub async fn read_line(&mut self) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        self.line_buf.clear();
        loop {
            let event = self.reader.next().await.ok_or("connection closed")??;

            match event {
                TelnetEvent::Character(ch) => {
                    if let Some(line) =
                        process_telnet_char(ch, &mut self.line_buf, self.echo, &mut self.writer)
                            .await?
                    {
                        return Ok(line);
                    }
                }
                other => self.handle_negotiation(&other).await?,
            }
        }
    }

    /// Read a password (no echo). Only sends CR+LF when the line completes.
    pub async fn read_password(
        &mut self,
    ) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        self.line_buf.clear();
        loop {
            let event = self.reader.next().await.ok_or("connection closed")??;

            match event {
                TelnetEvent::Character(ch) => {
                    if let Some(line) =
                        process_telnet_char(ch, &mut self.line_buf, false, &mut self.writer).await?
                    {
                        // Send CR+LF so the cursor advances after Enter.
                        self.writer.send(TelnetEvent::RawMessage("\r\n".into())).await?;
                        return Ok(line);
                    }
                }
                other => self.handle_negotiation(&other).await?,
            }
        }
    }

    /// Write raw bytes to the client without CR/LF conversion.
    pub async fn write_raw(
        &mut self,
        data: &[u8],
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let msg = String::from_utf8_lossy(data).into_owned();
        self.writer.send(TelnetEvent::RawMessage(msg)).await?;
        Ok(())
    }
}

/// Process a single telnet character: accumulate, echo, handle editing.
///
/// Delegates line editing to [`tty::process_byte`] and sends echo bytes
/// via the telnet writer.  Returns `Some(line)` when CR is received,
/// completing the line.
pub async fn process_telnet_char<W>(
    ch: u8,
    line_buf: &mut Vec<u8>,
    echo: bool,
    writer: &mut W,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>>
where
    W: futures_util::Sink<TelnetEvent, Error = nectar::error::TelnetError> + Unpin,
{
    // Enforce max line length — silently ignore appends beyond the
    // limit, but still allow editing commands (backspace, ^U, ^W).
    if line_buf.len() >= MAX_LINE_LENGTH
        && !matches!(ch, 0x08 | 0x7F | 0x15 | 0x17 | 0x0D | 0x0A | 0x00)
    {
        return Ok(None);
    }

    let mut echo_buf = Vec::new();
    tty::process_byte(line_buf, ch, &mut echo_buf, tty::LineEnding::CrLf);

    if echo && !echo_buf.is_empty() {
        writer
            .send(TelnetEvent::RawMessage(String::from_utf8_lossy(&echo_buf).into_owned()))
            .await?;
    }

    // process_byte appends \n as a line-complete sentinel on CR.
    if line_buf.last() == Some(&b'\n') {
        let line_len = line_buf.len() - 1;
        let line = String::from_utf8_lossy(&line_buf[..line_len]).to_string();
        line_buf.clear();
        Ok(Some(line))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_line_basic() {
        let (client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server);

        // Write some characters + CR from the "client" side.
        let (mut client_read, mut client_write) = tokio::io::split(client);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            // Send raw bytes (no IAC framing needed for plain chars).
            client_write.write_all(b"hello\r").await.unwrap();
        });

        let line = ts.read_line().await.unwrap();
        assert_eq!(line, "hello");

        // Check echo was sent back.
        let mut echo_buf = vec![0u8; 256];
        use tokio::io::AsyncReadExt;
        let n = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            client_read.read(&mut echo_buf),
        )
        .await
        .unwrap()
        .unwrap();
        let echo = String::from_utf8_lossy(&echo_buf[..n]);
        assert!(echo.contains("hello"));
        assert!(echo.contains("\r\n"));
    }

    #[tokio::test]
    async fn read_password_no_echo() {
        let (client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server);

        let (mut client_read, mut client_write) = tokio::io::split(client);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            client_write.write_all(b"secret\r").await.unwrap();
        });

        let line = ts.read_password().await.unwrap();
        assert_eq!(line, "secret");

        // Only CR+LF should be echoed, not the password characters.
        let mut echo_buf = vec![0u8; 256];
        use tokio::io::AsyncReadExt;
        let n = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            client_read.read(&mut echo_buf),
        )
        .await
        .unwrap()
        .unwrap();
        let echo = String::from_utf8_lossy(&echo_buf[..n]);
        assert!(!echo.contains("secret"));
        assert!(echo.contains("\r\n"));
    }

    #[tokio::test]
    async fn backspace_handling() {
        let (client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server);

        let (_client_read, mut client_write) = tokio::io::split(client);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            // Type "hellp", backspace, "o", CR → "hello"
            client_write.write_all(b"hellp\x08o\r").await.unwrap();
        });

        let line = ts.read_line().await.unwrap();
        assert_eq!(line, "hello");
    }

    #[tokio::test]
    async fn negotiate_sends_will_echo_sga() {
        let (client, server) = tokio::io::duplex(1024);
        let mut ts = TelnetStream::new(server);

        ts.negotiate().await.unwrap();
        drop(ts);

        use tokio::io::AsyncReadExt;
        let mut buf = vec![0u8; 64];
        let (mut client_read, _) = tokio::io::split(client);
        let n =
            tokio::time::timeout(std::time::Duration::from_millis(100), client_read.read(&mut buf))
                .await
                .unwrap()
                .unwrap();

        // Should contain IAC WILL ECHO and IAC WILL SGA.
        let data = &buf[..n];
        assert!(data.windows(3).any(|w| w == [255, 251, 1])); // IAC WILL ECHO
        assert!(data.windows(3).any(|w| w == [255, 251, 3])); // IAC WILL SGA
    }
}
